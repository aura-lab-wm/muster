//! The shared half of every driver: a protocol state machine ([`Proto`]) driven by one actor
//! that owns the child.

use crate::host::{Host, In, Status};
use crate::timing;
use crate::{Command, Driver, ExitInfo, LaunchSpec, Policy, SessionInfo};
use anyhow::{anyhow, bail, Result};
use muster_core::event::{Body, ErrorKind, Event};
use muster_core::rpc::Frame;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// How a model switch ended when it did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitchError {
    /// The agent said no (or the request was refused before it was sent), and it stays on the
    /// model it had: the session carries on.
    Refused(String),
    /// Nobody can say which model the agent runs now (no answer in time, an answer that does not
    /// confirm the model, a late answer): the session is ended, never left accepting prompts.
    Uncertain(String),
}

impl SwitchError {
    pub fn message(&self) -> &str {
        match self {
            SwitchError::Refused(m) | SwitchError::Uncertain(m) => m,
        }
    }
}

/// What a state machine writes into while it handles one frame or command.
pub struct Ctx {
    session: String,
    started: Instant,
    pub raw: bool,
    pub policy: Policy,
    pub(crate) writes: Vec<String>,
    pub(crate) events: Vec<Event>,
    pub(crate) sigint: bool,
    pub(crate) close_stdin: bool,
    /// The agent's answer to a model switch asked for with [`Driver::switch_model`]: on success,
    /// the model the agent confirmed, as it named it (when its answer names one).
    pub(crate) switch: Option<std::result::Result<Option<String>, SwitchError>>,
    /// The agent's answer to a control request asked for with [`Driver::control`].
    pub(crate) control: Option<std::result::Result<Value, String>>,
    pub unmapped: BTreeMap<String, u64>,
}

impl Ctx {
    pub fn new(spec: &LaunchSpec) -> Ctx {
        Ctx {
            session: spec.session.clone(),
            started: spec.clock.unwrap_or_else(Instant::now),
            raw: spec.raw,
            policy: spec.policy,
            writes: Vec::new(),
            events: Vec::new(),
            sigint: false,
            close_stdin: false,
            switch: None,
            control: None,
            unmapped: BTreeMap::new(),
        }
    }

    /// The model switch asked for is over: confirmed by the agent (`Ok`, with the model it named
    /// when it named one), refused (`Refused`, the agent stays on its model) or left uncertain
    /// (`Uncertain`, the session is ended).
    pub fn switch_done(&mut self, r: std::result::Result<Option<String>, SwitchError>) {
        self.switch = Some(r);
    }

    /// The control request asked for with [`Driver::control`] is answered: the agent's response
    /// object, or its refusal (plain text).
    pub fn control_done(&mut self, r: std::result::Result<Value, String>) {
        self.control = Some(r);
    }

    pub fn emit(&mut self, body: Body) {
        let t = self.started.elapsed().as_millis() as u64;
        self.events.push(Event::new(&self.session, t, body));
    }

    pub fn write(&mut self, line: String) {
        self.writes.push(line);
    }

    pub fn sigint(&mut self) {
        self.sigint = true;
    }

    pub fn close_stdin(&mut self) {
        self.close_stdin = true;
    }

    /// A payload with no mapping: counted under `name`, and emitted as `Raw` under `--raw`.
    pub fn unmapped(&mut self, name: &str, payload: &Value) {
        *self
            .unmapped
            .entry(muster_core::sanitize::clean_trunc(name, 80))
            .or_insert(0) += 1;
        if self.raw {
            self.emit(Body::Raw {
                payload: payload.clone(),
            });
        }
    }

    pub fn error(&mut self, kind: ErrorKind, message: &str, retryable: bool) {
        self.emit(Body::Error {
            kind,
            message: message.to_string(),
            retryable,
        });
    }
}

/// One protocol. Pure: it never touches the child; it reads frames and fills a [`Ctx`].
pub trait Proto: Send + 'static {
    fn create(spec: &LaunchSpec) -> Self;
    /// First writes of the handshake.
    fn begin(&mut self, cx: &mut Ctx);
    fn frame(&mut self, f: Frame, cx: &mut Ctx);
    /// Everything except `Close`.
    fn command(&mut self, c: Command, cx: &mut Ctx);
    /// Switch the running session to `model` (already checked against the session's route by the
    /// caller) and report the agent's answer through [`Ctx::switch_done`], now or when the agent
    /// replies. The default applies the model as `Command::SetModel` does and reports it done:
    /// for a protocol whose model is named by each request (Codex), applying is the whole switch.
    /// `expect` is what the route promises when it differs from the value sent (a route
    /// `haiku-5.5` is sent as `haiku`); a driver that checks the model it reports holds to it.
    fn switch_model(&mut self, model: String, expect: Option<String>, cx: &mut Ctx) {
        let _ = expect;
        self.command(Command::SetModel { model }, cx);
        cx.switch_done(Ok(None));
    }
    /// The caller stopped waiting for a switch: a late answer must not apply it.
    fn abandon_switch(&mut self) {}
    /// Send the agent one control request of muster's context edits (Claude's `mcp_toggle`) and
    /// report its answer through [`Ctx::control_done`], now or when the agent replies. The default
    /// refuses: the protocol has no such request.
    fn control(&mut self, req: Value, cx: &mut Ctx) {
        let _ = req;
        cx.control_done(Err("this agent takes no control requests".into()));
    }
    /// The caller stopped waiting for a control request: a late answer must resolve nothing.
    fn abandon_control(&mut self) {}
    /// The handshake is done and `info()` is complete.
    fn ready(&self) -> bool;
    fn in_turn(&self) -> bool;
    /// The handshake failed for a reason the protocol itself reported (already emitted as an
    /// `Error` event).
    fn failed(&self) -> Option<String> {
        None
    }
    /// After ready: the protocol saw something that ends the session (already emitted as an
    /// `Error` event); the host kills the agent.
    fn fatal(&self) -> Option<String> {
        None
    }
    fn info(&self) -> SessionInfo;
    /// `Close` was requested: ask the agent to finish (default: close its stdin).
    fn on_close(&mut self, cx: &mut Ctx) {
        cx.close_stdin();
    }
    /// The child is gone; flush anything half-open (a message run, a pending tool).
    fn on_exit(&mut self, _cx: &mut Ctx) {}
    /// When the protocol next needs to run [`Proto::on_deadline`] (a wait it gave up on).
    fn deadline(&self) -> Option<Instant> {
        None
    }
    /// The instant [`Proto::deadline`] named has come.
    fn on_deadline(&mut self, _cx: &mut Ctx) {}
}

/// The text of a JSON-RPC error. Some agents (qwen) answer every upstream failure with the generic
/// "Internal error" and put the real reason in `error.data.details` (or `data` as a string, or
/// `data.message`); show that reason, never the generic word alone. Masking happens when the event
/// is emitted, and the text is masked here too (before any truncation downstream), so the
/// secrets a gateway echoes back never reach output or records.
pub fn rpc_error_text(e: &Value, fallback: &str) -> String {
    muster_core::sanitize::mask_secrets(&rpc_error_raw(e, fallback))
}

fn rpc_error_raw(e: &Value, fallback: &str) -> String {
    let msg = e
        .get("message")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .unwrap_or(fallback);
    let data = e.get("data");
    let detail = data
        .and_then(|d| {
            d.as_str()
                .or_else(|| d.get("details").and_then(Value::as_str))
                .or_else(|| d.get("message").and_then(Value::as_str))
                .or_else(|| d.get("error").and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|d| !d.is_empty());
    match detail {
        None => msg.to_string(),
        Some(d) if d.contains(msg) => d.to_string(),
        Some(d)
            if matches!(
                msg.to_lowercase().as_str(),
                "internal error" | "error" | "server error"
            ) =>
        {
            d.to_string()
        }
        Some(d) => format!("{msg}: {d}"),
    }
}

/// Map an error message to the event vocabulary.
pub fn classify_error(code: Option<i64>, message: &str) -> (ErrorKind, bool) {
    let m = message.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| m.contains(n));
    if has(&[
        "rate limit",
        "rate_limit",
        "429",
        "too many requests",
        "overloaded",
    ]) {
        (ErrorKind::RateLimit, true)
    } else if has(&[
        "spend cap",
        "budget",
        "quota",
        "cap reached",
        "cap exceeded",
        "credit",
        "spend guard",
        "no confirmed price",
    ]) {
        (ErrorKind::Cap, false)
    } else if has(&[
        "auth",
        "login",
        "log in",
        "unauthorized",
        "401",
        "403",
        "api key",
        "sign in",
    ]) || code == Some(-32000)
    {
        (ErrorKind::Auth, false)
    } else if has(&[
        "econnrefused",
        "connection refused",
        "offline",
        "network",
        "timed out",
        "dns",
        "unreachable",
        "connect error",
    ]) {
        (ErrorKind::Offline, true)
    } else if code.is_some_and(|c| (-32700..=-32600).contains(&c)) {
        (ErrorKind::Protocol, false)
    } else {
        (ErrorKind::Agent, false)
    }
}

/// The child could not be started at all (no executable, bad cwd). Unlike a failed handshake,
/// it produces no event of its own.
#[derive(Debug)]
pub struct SpawnError(pub String);

impl std::fmt::Display for SpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SpawnError {}

/// The child started but the handshake failed (it crashed, timed out, or refused). The process
/// did run, so it is recorded; `exit` says how it ended.
#[derive(Debug)]
pub struct HandshakeError {
    pub message: String,
    pub pid: u32,
    pub exit: ExitInfo,
}

impl std::fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HandshakeError {}

/// What the driver sends its actor.
enum Req {
    Cmd(Command),
    Switch(
        String,
        Option<String>,
        oneshot::Sender<std::result::Result<Option<String>, SwitchError>>,
    ),
    AbandonSwitch,
    Control(Value, oneshot::Sender<std::result::Result<Value, String>>),
    AbandonControl,
    /// End the agent at once: its process group is killed (no grace) and reaped.
    Kill,
}

/// How long a control request waits for the agent's answer.
const CONTROL_WAIT: Duration = Duration::from_secs(20);

/// How long a control request waits; `MUSTER_CONTROL_WAIT_MS` shortens it for tests with fixture
/// agents.
fn control_wait() -> Duration {
    muster_core::env::var("MUSTER_CONTROL_WAIT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(CONTROL_WAIT)
}

/// A control request whose outcome is not known: it was sent and not answered in time (the agent
/// may still apply it). The caller must look at what is really active before anything else.
#[derive(Debug)]
pub struct ControlUncertain(pub String);

impl std::fmt::Display for ControlUncertain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ControlUncertain {}

/// How long a model switch may wait for the agent's confirmation.
const SWITCH_WAIT: Duration = Duration::from_secs(20);

/// How long a switch waits for the agent's confirmation. `MUSTER_SWITCH_WAIT_MS` shortens it for
/// tests with fixture agents.
fn switch_wait() -> Duration {
    muster_core::env::var("MUSTER_SWITCH_WAIT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(SWITCH_WAIT)
}

/// Test hook: how long a caller that stopped waiting holds its abandonment back (0 normally), so
/// a test can make the agent's late confirmation arrive first.
fn abandon_delay() -> Duration {
    muster_core::env::var("MUSTER_SWITCH_ABANDON_DELAY_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::ZERO)
}

/// The end of one concrete process generation, independent of callers waiting on the driver.
#[derive(Clone)]
pub(crate) struct Termination {
    #[cfg(unix)]
    pid: u32,
    observed: tokio::sync::watch::Receiver<Option<bool>>,
}

impl Termination {
    async fn wait(mut self) {
        let confirmed = self
            .observed
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|r| *r)
            .unwrap_or(false);
        #[cfg(unix)]
        if !confirmed {
            while !muster_core::snapshot::process_group_gone(self.pid) {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            }
        }
        #[cfg(windows)]
        let _ = confirmed; // The actor's owned Job Object terminates the group on drop.
    }

    pub(crate) fn hold_until_confirmed(self, lease: std::sync::Arc<muster_core::turnlog::Lease>) {
        tokio::spawn(async move {
            self.wait().await;
            drop(lease);
        });
    }

    #[cfg(unix)]
    pub(crate) async fn persist(self, cwd: std::path::PathBuf) -> Result<()> {
        let pid = self.pid;
        let marker = tokio::task::spawn_blocking(move || {
            muster_core::snapshot::mark_unconfirmed_group(&cwd, pid)
        })
        .await??;
        tokio::spawn(async move {
            self.wait().await;
            // A later CLI or server can also collect this marker after the group is gone.
            let _ = std::fs::remove_file(marker);
        });
        Ok(())
    }
}

pub struct ProtoDriver<P: Proto> {
    tx: mpsc::Sender<Event>,
    cmd_tx: Option<mpsc::Sender<Req>>,
    /// The agent's task. Kept until its end is observed, also across a kill whose wait was cut
    /// short (it is awaited by reference, never dropped: a dropped handle would lose the agent).
    join: Option<JoinHandle<ExitInfo>>,
    /// A process was started (so there is something whose end must be observed).
    spawned: bool,
    /// The agent's end, once observed.
    ended: Option<ExitInfo>,
    pub(crate) termination: Option<Termination>,
    _p: std::marker::PhantomData<fn() -> P>,
}

impl<P: Proto> ProtoDriver<P> {
    pub fn new(tx: mpsc::Sender<Event>) -> Self {
        ProtoDriver {
            tx,
            cmd_tx: None,
            join: None,
            spawned: false,
            ended: None,
            termination: None,
            _p: std::marker::PhantomData,
        }
    }
}

impl<P: Proto> ProtoDriver<P> {
    /// Wait for the agent's task to end, by reference (a cut-short wait keeps the handle).
    async fn observe_end(&mut self) -> Result<ExitInfo> {
        if let Some(j) = self.join.as_mut() {
            let r = j.await;
            self.join = None;
            let info = r.map_err(|e| anyhow!("session task failed: {e}"))?;
            self.ended = Some(info.clone());
            return Ok(info);
        }
        match (&self.ended, self.spawned) {
            (Some(i), _) => Ok(i.clone()),
            (None, false) => Ok(ExitInfo::default()),
            (None, true) => bail!("the agent's end was never observed"),
        }
    }
}

impl<P: Proto> Driver for ProtoDriver<P> {
    async fn start(&mut self, spec: &LaunchSpec) -> Result<SessionInfo> {
        if self.join.is_some() {
            bail!("session already started");
        }
        timing::mark(&spec.session, "spawn.begin");
        let host = Host::spawn(&spec.argv, &spec.cwd, &spec.env).map_err(|e| {
            anyhow::Error::new(SpawnError(format!(
                "cannot start {}: {}",
                muster_core::sanitize::clean_trunc(
                    spec.argv.first().map(String::as_str).unwrap_or(""),
                    120
                ),
                e
            )))
        })?;
        timing::mark(&spec.session, "spawn.done");
        self.spawned = true;
        self.ended = None;
        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let (ready_tx, ready_rx) = oneshot::channel();
        let proto = P::create(spec);
        let cx = Ctx::new(spec);
        let (finished, observed) = tokio::sync::watch::channel(None);
        self.termination = Some(Termination {
            #[cfg(unix)]
            pid: host.pid,
            observed,
        });
        let actor = actor(
            proto,
            host,
            cx,
            self.tx.clone(),
            cmd_rx,
            ready_tx,
            spec.handshake_timeout,
            spec.grace,
        );
        let join = tokio::spawn(async move {
            let end = actor.await;
            finished.send_replace(Some(!end.group_unconfirmed));
            end
        });
        self.cmd_tx = Some(cmd_tx);
        self.join = Some(join);
        match ready_rx.await {
            Ok(Ok(info)) => Ok(info),
            Ok(Err((message, pid))) => {
                // The actor already shut the child down; reap its task.
                let exit = match self.join.take() {
                    Some(j) => j.await.unwrap_or_default(),
                    None => ExitInfo::default(),
                };
                self.ended = Some(exit.clone());
                self.cmd_tx = None;
                Err(anyhow::Error::new(HandshakeError { message, pid, exit }))
            }
            Err(_) => bail!("the session task ended during the handshake"),
        }
    }

    async fn send(&mut self, cmd: Command) -> Result<()> {
        let tx = self
            .cmd_tx
            .as_ref()
            .ok_or_else(|| anyhow!("session not started"))?;
        tx.send(Req::Cmd(cmd))
            .await
            .map_err(|_| anyhow!("the session has ended"))
    }

    async fn switch_model(
        &mut self,
        model: String,
        expect: Option<String>,
    ) -> Result<Option<String>> {
        let tx = self
            .cmd_tx
            .as_ref()
            .ok_or_else(|| anyhow!("session not started"))?;
        let (rtx, rrx) = oneshot::channel();
        tx.send(Req::Switch(model, expect, rtx))
            .await
            .map_err(|_| anyhow!("the session has ended"))?;
        match tokio::time::timeout(switch_wait(), rrx).await {
            Ok(Ok(r)) => r.map_err(|e| anyhow!(e.message().to_string())),
            Ok(Err(_)) => bail!("the session has ended"),
            Err(_) => {
                // The agent may already run the new model: the session ends, it is not left
                // accepting prompts on a model nothing records.
                let delay = abandon_delay();
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                let _ = tx.send(Req::AbandonSwitch).await;
                bail!(UNCERTAIN_TIMEOUT)
            }
        }
    }

    async fn control(&mut self, req: Value) -> Result<Value> {
        let tx = self
            .cmd_tx
            .as_ref()
            .ok_or_else(|| anyhow!("session not started"))?;
        let (rtx, rrx) = oneshot::channel();
        tx.send(Req::Control(req, rtx))
            .await
            .map_err(|_| anyhow!("the session has ended"))?;
        match tokio::time::timeout(control_wait(), rrx).await {
            Ok(Ok(r)) => r.map_err(|e| anyhow!(e)),
            Ok(Err(_)) => bail!("the session has ended"),
            Err(_) => {
                // the slot is freed and a late answer resolves nothing; the request may still
                // have taken effect, so the outcome is uncertain
                let _ = tx.send(Req::AbandonControl).await;
                Err(anyhow::Error::new(ControlUncertain(
                    "the agent did not answer in time: the outcome is uncertain".into(),
                )))
            }
        }
    }

    /// Idempotent, and cancel-safe: a kill whose wait is cut short keeps the agent's task, and
    /// the next kill waits for that same end. Ok only once the end is observed (or no process was
    /// ever started); never "nothing to wait for" while an agent may still run.
    async fn kill(&mut self) -> Result<ExitInfo> {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(Req::Kill).await;
        }
        self.observe_end().await
    }

    async fn close(&mut self) -> Result<ExitInfo> {
        if let Some(tx) = self.cmd_tx.take() {
            let _ = tx.send(Req::Cmd(Command::Close)).await;
        }
        if !self.spawned {
            bail!("session not started");
        }
        self.observe_end().await
    }
}

const UNCERTAIN_TIMEOUT: &str =
    "the agent did not confirm the model in time, so the session was ended; start a new session";

async fn flush(cx: &mut Ctx, host: &Host, tx: &mpsc::Sender<Event>) {
    for e in cx.events.drain(..) {
        let _ = tx.send(e).await;
    }
    for w in cx.writes.drain(..) {
        if timing::enabled() {
            timing::mark(&cx.session, &format!("write:{}", timing::write_kind(&w)));
        }
        host.write(w);
    }
    if std::mem::take(&mut cx.sigint) {
        host.sigint();
    }
    if std::mem::take(&mut cx.close_stdin) {
        host.close_stdin();
    }
}

#[allow(clippy::too_many_arguments)]
async fn actor<P: Proto>(
    mut p: P,
    mut host: Host,
    mut cx: Ctx,
    tx: mpsc::Sender<Event>,
    mut cmd_rx: mpsc::Receiver<Req>,
    ready_tx: oneshot::Sender<std::result::Result<SessionInfo, (String, u32)>>,
    handshake_timeout: Duration,
    grace: Duration,
) -> ExitInfo {
    let mut ready_tx = Some(ready_tx);
    let mut status: Option<Status> = None;
    let mut closing: Option<Instant> = None;
    let mut killed = false;
    let mut cmds_open = true;
    let handshake_deadline = Instant::now() + handshake_timeout;
    let mut handshake_failed: Option<String> = None;
    let mut fatal = false;
    let mut switch_reply: Option<
        oneshot::Sender<std::result::Result<Option<String>, SwitchError>>,
    > = None;
    let mut control_reply: Option<oneshot::Sender<std::result::Result<Value, String>>> = None;
    // frame kinds already marked (timing only marks the first of each)
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    p.begin(&mut cx);
    flush(&mut cx, &host, &tx).await;

    // The agent may run a model nothing records: the session ends with a plain error.
    macro_rules! end_uncertain {
        ($m:expr) => {
            if !fatal {
                cx.error(ErrorKind::Agent, &$m, false);
                flush(&mut cx, &host, &tx).await;
                fatal = true;
            }
        };
    }

    macro_rules! after_step {
        () => {
            flush(&mut cx, &host, &tx).await;
            if let Some(r) = cx.control.take() {
                if let Some(reply) = control_reply.take() {
                    let _ = reply.send(r);
                }
            }
            if let Some(r) = cx.switch.take() {
                let mut uncertain = match &r {
                    Err(SwitchError::Uncertain(m)) => Some(m.clone()),
                    // an answer nobody is waiting for any more: the agent may run the model
                    Ok(_) if switch_reply.is_none() => Some(UNCERTAIN_TIMEOUT.to_string()),
                    _ => None,
                };
                if let Some(reply) = switch_reply.take() {
                    let applied = r.is_ok();
                    // the caller stopped waiting just before this answer: a success it never
                    // receives leaves the agent on a model nothing records
                    if reply.send(r).is_err() && applied {
                        uncertain.get_or_insert_with(|| UNCERTAIN_TIMEOUT.to_string());
                    }
                }
                if let Some(m) = uncertain {
                    end_uncertain!(m);
                }
            }
            if ready_tx.is_some() {
                if let Some(msg) = p.failed() {
                    handshake_failed = Some(msg.clone());
                    let _ = ready_tx.take().expect("some").send(Err((msg, host.pid)));
                } else if p.ready() {
                    let mut info = p.info();
                    info.pid = Some(host.pid);
                    timing::mark(&cx.session, "handshake.ready");
                    let _ = ready_tx.take().expect("some").send(Ok(info));
                }
            } else if p.fatal().is_some() {
                fatal = true;
            }
        };
    }
    after_step!();

    let mut stdout_open = true;
    loop {
        if handshake_failed.is_some() || fatal {
            host.kill_group();
            killed = true;
            break;
        }
        let deadline = match (closing, ready_tx.is_some()) {
            (Some(d), _) => Some(d),
            (None, true) => Some(handshake_deadline),
            _ => None,
        };
        let sleep = async {
            match deadline {
                Some(d) => tokio::time::sleep_until(d.into()).await,
                None => std::future::pending::<()>().await,
            }
        };
        let tick_at = p.deadline();
        let tick = async {
            match tick_at {
                Some(d) => tokio::time::sleep_until(d.into()).await,
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            _ = tick => {
                p.on_deadline(&mut cx);
                after_step!();
            },
            m = host.rx.recv(), if stdout_open => match m {
                Some(In::Frame(f)) => {
                    // bounded: an agent that invents a new kind per frame cannot grow it
                    if timing::enabled() && seen.len() < timing::MAX_KINDS {
                        let k = timing::frame_kind(&f);
                        if seen.insert(k.clone()) {
                            timing::mark(&cx.session, &format!("frame:{k}"));
                        }
                    }
                    p.frame(f, &mut cx);
                    after_step!();
                }
                Some(In::Stray(s)) => { cx.unmapped("stray_stdout_line", &Value::String(s)); after_step!(); }
                Some(In::Eof) | None => {
                    // stdout closed: the agent is done talking. Give it the grace period to
                    // exit by itself, then kill the group.
                    stdout_open = false;
                    if closing.is_none() {
                        closing = Some(Instant::now() + grace);
                    }
                }
            },
            c = cmd_rx.recv(), if cmds_open && closing.is_none() => match c {
                Some(Req::Cmd(Command::Close)) | None => {
                    cmds_open = false;
                    p.on_close(&mut cx);
                    closing = Some(Instant::now() + grace);
                    after_step!();
                }
                Some(Req::Kill) => {
                    // nothing more from this agent: its whole group dies now, then it is reaped
                    cmds_open = false;
                    crate::hooks::delay(crate::hooks::Hook::KillDelay).await;
                    host.kill_group();
                    killed = true;
                    if status.is_none() {
                        let st = (&mut host.exit).await;
                        status = Some(st.unwrap_or(Status::default()));
                    }
                }
                Some(Req::Cmd(c)) => { p.command(c, &mut cx); after_step!(); }
                Some(Req::Switch(model, expect, reply)) => {
                    switch_reply = Some(reply);
                    p.switch_model(model, expect, &mut cx);
                    after_step!();
                }
                Some(Req::Control(req, reply)) => {
                    if control_reply.is_some() {
                        let _ = reply.send(Err("a control request is already waiting".into()));
                    } else {
                        control_reply = Some(reply);
                        p.control(req, &mut cx);
                        after_step!();
                    }
                }
                Some(Req::AbandonControl) => {
                    if control_reply.take().is_some() {
                        p.abandon_control();
                    }
                }
                Some(Req::AbandonSwitch) => {
                    // The caller stopped waiting and told the user the switch is uncertain: the
                    // session ends whatever was processed in between (an answer that arrived
                    // after the caller gave up was never recorded either).
                    if switch_reply.take().is_some() {
                        p.abandon_switch();
                    }
                    end_uncertain!(UNCERTAIN_TIMEOUT);
                }
            },
            st = &mut host.exit, if status.is_none() => {
                status = Some(st.unwrap_or(Status::default()));
            },
            _ = sleep => {
                if closing.is_some() {
                    host.kill_group();
                    killed = true;
                    closing = None; // the exit arrives next
                    if status.is_none() {
                        let st = (&mut host.exit).await;
                        status = Some(st.unwrap_or(Status::default()));
                    }
                } else {
                    handshake_failed = Some("handshake timed out".into());
                    host.kill_group();
                    killed = true;
                    if status.is_none() {
                        let st = (&mut host.exit).await;
                        status = Some(st.unwrap_or(Status::default()));
                    }
                }
            },
        }
        if status.is_some() || handshake_failed.is_some() {
            break;
        }
    }

    // The child has exited (or is being killed). While it is not reaped, stragglers that
    // inherited the pipes die with its group; once it is reaped its pid (the group's id) may be
    // reused, so nothing is signalled by number again (the Windows job, an owned handle, ends the
    // stragglers in `mark_reaped`). Whatever is still buffered on stdout is read for a moment.
    if status.is_none() {
        host.kill_group();
        status = (&mut host.exit).await.ok();
    }
    host.mark_reaped();
    let drain_until = Instant::now() + Duration::from_millis(300);
    while stdout_open {
        match tokio::time::timeout_at(drain_until.into(), host.rx.recv()).await {
            Ok(Some(In::Frame(f))) => {
                p.frame(f, &mut cx);
                flush(&mut cx, &host, &tx).await;
            }
            Ok(Some(In::Stray(_))) => {}
            Ok(Some(In::Eof)) | Ok(None) | Err(_) => stdout_open = false,
        }
    }
    host.mark_reaped();
    let st = status.unwrap_or_default();
    let was_closing = !cmds_open;
    p.on_exit(&mut cx);
    if let Some(ready) = ready_tx.take() {
        let why = handshake_failed.unwrap_or_else(|| {
            format!(
                "the agent exited during the handshake ({})",
                exit_how(st.code, st.signal)
            )
        });
        let tail = host.stderr_tail();
        let msg = if tail.is_empty() {
            why
        } else {
            format!("{why}; stderr: {tail}")
        };
        cx.error(error_kind_for_handshake(&msg), &msg, false);
        let _ = ready.send(Err((msg, host.pid)));
    } else if handshake_failed.is_none()
        && !fatal
        && (p.in_turn() || (!was_closing && st.code != Some(0)))
    {
        let tail = host.stderr_tail();
        let mut msg = format!(
            "the agent exited{} ({})",
            if p.in_turn() { " during a turn" } else { "" },
            exit_how(st.code, st.signal)
        );
        if !tail.is_empty() {
            msg.push_str(&format!("; stderr: {tail}"));
        }
        cx.error(ErrorKind::Agent, &msg, false);
    }
    cx.emit(Body::Exited {
        code: st.code,
        signal: st.signal,
    });
    flush(&mut cx, &host, &tx).await;
    ExitInfo {
        code: st.code,
        signal: st.signal,
        killed,
        group_unconfirmed: st.group_unconfirmed,
        unmapped: std::mem::take(&mut cx.unmapped),
    }
}

/// How a process ended, for people: "exit code 1", "stopped by signal 9", never Rust's `Some(0)`.
fn exit_how(code: Option<i32>, signal: Option<i32>) -> String {
    match (code, signal) {
        (Some(c), _) => format!("exit code {c}"),
        (None, Some(s)) => format!("stopped by signal {s}"),
        (None, None) => "no exit status".into(),
    }
}

fn error_kind_for_handshake(msg: &str) -> ErrorKind {
    classify_error(None, msg).0
}

#[cfg(test)]
mod exit_text_tests {
    #[test]
    fn an_exit_reads_as_words_not_debug_output() {
        assert_eq!(super::exit_how(Some(0), None), "exit code 0");
        assert_eq!(super::exit_how(Some(2), None), "exit code 2");
        assert_eq!(super::exit_how(None, Some(9)), "stopped by signal 9");
        assert_eq!(super::exit_how(None, None), "no exit status");
    }
}
