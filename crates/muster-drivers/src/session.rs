//! A running session: the driver plus everything muster records around it (the launch rows, the
//! `muster.turn.v1` row per turn, the work tree snapshot at each prompt and at each turn end).

use crate::launch::{model_matches, Planned};

/// An ACP agent runs the route's model when it reports exactly the route's id, or that id under
/// the gateway's `rocco/` provider prefix. Never a substring, and never a banned model.
fn acp_route_is(want: &str, got: &str) -> bool {
    let canon = |s: &str| {
        s.trim()
            .strip_prefix("rocco/")
            .unwrap_or(s.trim())
            .to_string()
    };
    !want.trim().is_empty() && !muster_core::denylist::is_banned(got) && canon(want) == canon(got)
}
use crate::{timing, AnyDriver, Command, Driver, ExitInfo, SessionInfo};
use anyhow::{bail, Context, Result};
use muster_core::event::{Body, ErrorKind, Event, EventMasker};
use muster_core::record::{self, Launch, TurnRecorder};
use muster_core::snapshot;
use muster_core::transcript::Transcript;
use muster_core::turnlog;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub struct SessionOpts {
    /// muster's state directory (`launches.jsonl`, `turns.jsonl`).
    pub home: PathBuf,
    /// Snapshot the work tree at each prompt and turn end (only inside a git work tree).
    pub snapshots: bool,
}

/// The session's one ordered event stream. Every event of the session passes through here, from
/// the agent or from muster (a notice, the "You" line of a prompt): it is masked ([`EventMasker`]),
/// numbered (1, 2, ...) and then, with that number, written to the transcript and delivered on
/// the output channel. The live log, the WebSocket, the REST replay and `events.jsonl` therefore
/// all see the same events under the same numbers.
#[derive(Clone)]
pub struct Stream(Arc<tokio::sync::Mutex<Hub>>);

struct Hub {
    seq: u64,
    masker: EventMasker,
    transcript: Option<Transcript>,
    out: Option<mpsc::Sender<Event>>,
    recording_issues: std::collections::BTreeMap<String, Option<u32>>,
    opened: Instant,
}

impl Hub {
    async fn deliver(&mut self, evs: Vec<Event>) -> bool {
        let mut open = true;
        for mut e in evs {
            self.seq += 1;
            e.seq = self.seq;
            if let Some(t) = &self.transcript {
                t.append(&e);
            }
            if let Some(out) = &self.out {
                open &= out.send(e).await.is_ok();
            } else {
                return false;
            }
        }
        open
    }
}

impl Stream {
    fn new(out: mpsc::Sender<Event>, transcript: Option<Transcript>) -> Stream {
        Stream(Arc::new(tokio::sync::Mutex::new(Hub {
            seq: 0,
            masker: EventMasker::new(),
            transcript,
            out: Some(out),
            recording_issues: Default::default(),
            opened: Instant::now(),
        })))
    }

    /// Keep a bounded warning per store, including the first affected turn when known.
    async fn recording_issue(&self, session: &str, store: &str, turn: Option<u32>, message: &str) {
        let mut h = self.0.lock().await;
        if h.recording_issues.contains_key(store) {
            return;
        }
        h.recording_issues.insert(store.into(), turn);
        let t = h.opened.elapsed().as_millis() as u64;
        let event = Event::new(
            session,
            t,
            Body::RecordingIssue {
                store: store.into(),
                turn,
                message: message.into(),
            },
        );
        let rows = h.masker.push(event);
        h.deliver(rows).await;
    }

    async fn check_transcript(&self, session: &str) {
        let reason = self
            .0
            .lock()
            .await
            .transcript
            .as_ref()
            .and_then(Transcript::failure);
        if let Some(reason) = reason {
            self.recording_issue(session, "transcript", None, reason)
                .await;
        }
    }

    /// Mask, number, record and deliver one event. `false` = nobody receives events any more.
    pub async fn emit(&self, e: Event) -> bool {
        self.check_transcript(&e.session).await;
        let mut h = self.0.lock().await;
        let evs = h.masker.push(e);
        h.deliver(evs).await
    }

    /// Release a fragment still held back (the end of the stream).
    pub async fn flush(&self) -> bool {
        let mut h = self.0.lock().await;
        let evs: Vec<Event> = h.masker.flush().into_iter().collect();
        h.deliver(evs).await
    }

    /// Whether a fragment of text is held back.
    async fn is_holding(&self) -> bool {
        self.0.lock().await.masker.is_holding()
    }

    /// The agent went quiet: release a held fragment that is a plain word.
    async fn release_idle(&self) {
        let mut h = self.0.lock().await;
        let evs: Vec<Event> = h.masker.flush_idle().into_iter().collect();
        h.deliver(evs).await;
    }

    /// A banner of muster's own (a warning, a refused prompt).
    pub async fn notice(&self, session: &str, level: &str, message: String) {
        let t = self.0.lock().await.opened.elapsed().as_millis() as u64;
        let e = Event::new(
            session,
            t,
            Body::Notice {
                level: level.into(),
                message,
            },
        );
        self.emit(e).await;
    }

    /// An event of muster's own (a context version), in order with the agent's events.
    pub async fn muster_event(&self, session: &str, body: Body) -> bool {
        let t = self.0.lock().await.opened.elapsed().as_millis() as u64;
        self.emit(Event::new(session, t, body)).await
    }

    /// The instant the session's clock counts from.
    pub async fn opened(&self) -> Instant {
        self.0.lock().await.opened
    }

    /// The session's clock now (ms).
    pub async fn elapsed_ms(&self) -> u64 {
        self.0.lock().await.opened.elapsed().as_millis() as u64
    }

    /// The "You" line of a prompt, in order with the agent's events. `queued`: it waited for the
    /// running turn to end.
    pub async fn user_prompt(&self, session: &str, text: &str, steer: bool, queued: bool) {
        let t = self.0.lock().await.opened.elapsed().as_millis() as u64;
        let e = Event::new(
            session,
            t,
            Body::UserPrompt {
                text: text.to_string(),
                steer,
                queued,
            },
        );
        self.emit(e).await;
    }
}

/// One agent process of the session (the first, or one a restart started): its generation.
/// Its events reach the session only while it is the session's agent: once `retired` (muster
/// stopped or killed it), everything it still sends, its buffered breakdowns and notices
/// included, is dropped. A restarted one is on `probation` until the restart is confirmed: its
/// exit is held back (then dropped if it is retired, or let through when it is confirmed), while
/// [`AgentState`] says at once that it ended.
struct Gen {
    id: u64,
    retired: bool,
    probation: bool,
    parked: Option<Event>,
}

type GenRef = Arc<Mutex<Gen>>;

/// What the session's current agent process is doing, delivered apart from its (possibly held
/// back) public exit: which generation, and whether it ended (and why, when it stopped itself on
/// an error).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentState {
    pub gen: u64,
    pub ended: bool,
    pub why: Option<String>,
    /// Turns handed to the agent so far (a prompt or a steer that started a turn), counted when
    /// the agent has it, not when it was admitted.
    pub delivered: u64,
}

/// The stop reason of the turn end muster adds when it kills the agent under a running turn.
const CANCELLED_BY_MUSTER: &str = "cancelled";

/// Forward one agent process's events into the session, as [`Gen`] says.
fn relay(
    mut rx: mpsc::Receiver<Event>,
    tx: mpsc::Sender<Event>,
    g: GenRef,
    state: Arc<tokio::sync::watch::Sender<AgentState>>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(e) = rx.recv().await {
            let (id, retired) = {
                let s = g.lock().unwrap_or_else(|x| x.into_inner());
                (s.id, s.retired)
            };
            if retired {
                continue;
            }
            if matches!(
                e.body,
                Body::Error {
                    retryable: false,
                    ..
                }
            ) {
                crate::hooks::delay(crate::hooks::Hook::RelayErrorPause).await;
            }
            match &e.body {
                Body::Error {
                    message,
                    retryable: false,
                    ..
                } => state.send_if_modified(|a| {
                    if a.gen == id && a.why.is_none() {
                        a.why = Some(message.clone());
                        return true;
                    }
                    false
                }),
                Body::Exited { .. } => state.send_if_modified(|a| {
                    if a.gen == id && !a.ended {
                        a.ended = true;
                        return true;
                    }
                    false
                }),
                _ => false,
            };
            if matches!(e.body, Body::Exited { .. }) {
                let mut s = g.lock().unwrap_or_else(|x| x.into_inner());
                if s.probation {
                    s.parked = Some(e);
                    continue;
                }
            }
            if tx.send(e).await.is_err() {
                break;
            }
        }
    })
}

/// A driver whose events go through its own [`relay`], as generation `id`.
fn driver_gen(
    kind: muster_core::manifest::Driver,
    out: &mpsc::Sender<Event>,
    probation: bool,
    id: u64,
    state: &Arc<tokio::sync::watch::Sender<AgentState>>,
) -> (AnyDriver, GenRef, JoinHandle<()>) {
    let (tx, rx) = mpsc::channel::<Event>(1024);
    let g: GenRef = Arc::new(Mutex::new(Gen {
        id,
        retired: false,
        probation,
        parked: None,
    }));
    state.send_modify(|a| {
        a.gen = id;
        a.ended = false;
        a.why = None;
    });
    let r = relay(rx, out.clone(), g.clone(), state.clone());
    (AnyDriver::new(kind, tx), g, r)
}

enum SCmd {
    Prompt(String, oneshot::Sender<Result<Option<u32>>>),
    Steer(String, oneshot::Sender<Result<Option<u32>>>),
    Other(Command, oneshot::Sender<Result<()>>),
    /// Switch the model and wait for the agent's confirmation (the model it named, if any).
    /// The model value sent to the agent, and what the route promises (when it differs).
    Switch(
        String,
        Option<String>,
        oneshot::Sender<Result<Option<String>>>,
    ),
    Close(oneshot::Sender<Result<ExitInfo>>),
    /// One control request (a context edit), waited for.
    Control(
        serde_json::Value,
        oneshot::Sender<Result<serde_json::Value>>,
    ),
    /// Stop the agent gracefully and start it again with this spec (`--resume` and a context
    /// version's flags), between turns only. The same session, stream and transcript go on. The
    /// new agent is on probation until [`SCmd::ConfirmRestart`].
    ///
    /// (See also [`SCmd::HoldExit`]: the running agent put on probation for a change.)
    Restart(
        Box<crate::LaunchSpec>,
        bool,
        oneshot::Sender<Result<SessionInfo>>,
    ),
    /// The restarted agent is the session's: its exit, held back so far, is the session's end.
    ConfirmRestart(oneshot::Sender<()>),
    /// Kill and reap the agent now (its generation retired: nothing it still sends arrives),
    /// cancel the running turn and every queued prompt with a visible reason. The number of
    /// prompts cancelled (the running one included), or why the kill was not confirmed.
    KillAgent(String, oneshot::Sender<Result<usize, String>>),
    /// The running agent goes on probation (a change waits on it): an exit it makes meanwhile is
    /// held back, for the change to recover from, until [`SCmd::ConfirmRestart`] or a kill.
    HoldExit(oneshot::Sender<()>),
}

/// How long a kill (and the turn record before it) may take before it is reported as not
/// confirmed; `MUSTER_KILL_WAIT_MS` shortens it for tests.
fn kill_wait() -> Duration {
    muster_core::env::var("MUSTER_KILL_WAIT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(10))
}

/// What the forwarder tells the session task about the agent's turns.
enum Note {
    TurnEnd,
    Exited,
}

pub struct Session {
    cmd_tx: mpsc::Sender<SCmd>,
    pub info: SessionInfo,
    pub session: String,
    home: PathBuf,
    launch: Launch,
    /// Writes the start launch row; its result is the agent's version.
    start_row: Option<JoinHandle<Option<String>>>,
    agent_sid: Arc<Mutex<Option<String>>>,
    /// The model the route asked for, which the reported model is compared with; follows a switch.
    expected: Arc<Mutex<Option<String>>>,
    /// Builds each turn's row; a confirmed switch tells it the model later turns run.
    rec: Arc<Mutex<TurnRecorder>>,
    transcript: Option<Transcript>,
    stream: Stream,
    fwd: JoinHandle<()>,
    task: JoinHandle<()>,
    /// The spec the session started with, the base of a restart.
    base: crate::LaunchSpec,
    /// The model value a confirmed switch sent (Claude's `--model` on a restart).
    model_arg: Option<String>,
    agent_state: Arc<tokio::sync::watch::Sender<AgentState>>,
    /// The session's live lock (see `transcript::hold_live`), let go when the session is.
    _live: Option<std::fs::File>,
}

/// What a confirmed model switch makes the session's record: the route it now runs, how that is
/// billed and the model its reports are compared with.
#[derive(Debug, Clone)]
pub struct SwitchTo {
    pub route: String,
    pub billing: String,
    pub expected_model: Option<String>,
}

/// Owns the driver. A prompt is sent (after its snapshot and its turn number) only when no turn
/// is running; anything sent meanwhile waits in `queue`, so each turn is numbered, snapshotted
/// and metered from the moment it really starts.
///
/// What a prompt waits for before the agent gets it is only what must come first: the work tree
/// read into its tree object (the agent may change files as soon as it has the prompt). Whether
/// the folder is a git work tree is known before the prompt (asked when the session starts and
/// again after each turn, while nobody waits), and the snapshot's commit and ref are written
/// after the prompt has gone out, under [`SnapLock`], which the turn-end snapshot also takes.
struct Runner {
    driver: AnyDriver,
    /// The driver kind and the sender a restarted driver writes its events to.
    kind: muster_core::manifest::Driver,
    drv_tx: mpsc::Sender<Event>,
    /// The running agent's process, for its exit (see [`Gen`]).
    gen: GenRef,
    /// The running generation's relay, and the relays of replaced generations that have not
    /// finished yet: a new agent starts only once every older relay has ended (nothing an old
    /// generation still holds can land after the new one's first event).
    relay: Option<JoinHandle<()>>,
    old_relays: Vec<JoinHandle<()>>,
    next_gen: u64,
    agent_state: Arc<tokio::sync::watch::Sender<AgentState>>,
    native_steer: bool,
    rec: Arc<Mutex<TurnRecorder>>,
    snapshots: bool,
    cwd: PathBuf,
    session: String,
    /// The agent's name, for the work tree's turn log.
    agent: String,
    stream: Stream,
    active: bool,
    queue: VecDeque<(String, bool)>,
    /// Whether `cwd` is a git work tree: the answer, or the check still running.
    git: GitCheck,
    snap_lock: SnapLock,
    /// Held from prompt admission until the final tree has been captured.
    turn_lease: Arc<Mutex<Option<Arc<turnlog::Lease>>>>,
    /// An accepted next turn keeps the same lock through the prior turn's end snapshot.
    queued_lease: Option<Arc<turnlog::Lease>>,
    /// The current generation already has a lease held until its group ends.
    termination_guarded: bool,
    #[cfg(unix)]
    uncertainty_recorded: bool,
    /// The last turn's snapshot still being recorded (its commit and ref).
    recording: Option<JoinHandle<()>>,
}

/// Orders the snapshot writes of one session: a turn's start snapshot is recorded (after its
/// prompt went out) before that turn's end snapshot, or the next turn's, is taken.
type SnapLock = Arc<tokio::sync::Mutex<()>>;

/// Whether the session's folder is a git work tree, asked off the prompt's path.
enum GitCheck {
    Known(bool),
    Running(JoinHandle<bool>),
}

impl GitCheck {
    fn start(cwd: &std::path::Path) -> GitCheck {
        let c = cwd.to_path_buf();
        GitCheck::Running(tokio::task::spawn_blocking(move || {
            snapshot::in_work_tree(&c)
        }))
    }

    async fn get(&mut self) -> bool {
        if let GitCheck::Running(h) = self {
            let yes = h.await.unwrap_or(false);
            *self = GitCheck::Known(yes);
        }
        matches!(self, GitCheck::Known(true))
    }
}

impl Runner {
    async fn notice(&self, level: &str, message: String) {
        self.stream.notice(&self.session, level, message).await;
    }

    /// The "You" line (in the one ordered stream, so live viewers and the transcript agree).
    async fn note_prompt(&self, text: &str, steer: bool, queued: bool) {
        self.stream
            .user_prompt(&self.session, text, steer, queued)
            .await;
    }

    async fn lease(&mut self) -> Result<Option<Arc<turnlog::Lease>>> {
        let current = self
            .turn_lease
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(lease) = self.queued_lease.clone().or(current) {
            return Ok(Some(lease));
        }
        if !self.git.get().await {
            return Ok(None);
        }
        let (cwd, session, agent) = (self.cwd.clone(), self.session.clone(), self.agent.clone());
        let lease =
            tokio::task::spawn_blocking(move || turnlog::Lease::acquire(&cwd, &session, &agent))
                .await??;
        Ok(Some(Arc::new(lease)))
    }

    async fn enqueue(&mut self, text: String, steer: bool) -> Result<Option<u32>> {
        self.queued_lease = self.lease().await?;
        self.queue.push_back((text, steer));
        Ok(None)
    }

    /// Cancellation can announce a turn end before a slow kill is confirmed. Keep a separate
    /// reference through the actual process generation's end, even if the session closes.
    async fn guard_termination(&mut self) {
        if self.termination_guarded {
            return;
        }
        if let (Some(end), Ok(Some(lease))) = (self.driver.termination(), self.lease().await) {
            end.hold_until_confirmed(lease);
            self.termination_guarded = true;
        }
    }

    async fn record_uncertain_group(&mut self) {
        #[cfg(unix)]
        if !self.uncertainty_recorded && self.git.get().await {
            if let Some(end) = self.driver.termination() {
                match end.persist(self.cwd.clone()).await {
                    Ok(()) => self.uncertainty_recorded = true,
                    Err(e) => self.notice("error", format!("could not save the worktree guard for the unconfirmed process group: {e:#}")).await,
                }
            }
        }
    }

    /// Start a turn with `text`; `queued`: it waited for the turn before it to end.
    async fn start_turn(&mut self, text: &str, steer: bool, queued: bool) -> Result<u32> {
        timing::mark(&self.session, "turn.begin");
        let lease = self.lease().await?;
        let in_tree = lease.is_some();
        *self.turn_lease.lock().unwrap_or_else(|e| e.into_inner()) = lease.clone();
        let turn = self
            .rec
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .begin_turn();
        // Into the work tree's turn log before anything of the turn happens there, snapshots or
        // not: an undo of another session names this turn when it ran beside or after its snapshot.
        if lease.is_some_and(|l| l.begin(turn).is_err()) {
            self.stream.recording_issue(&self.session, "turnlog", Some(turn),
                "Could not write the work tree’s turn log, so an undo cannot tell whether this turn ran beside another session’s. Check the .git folder’s permissions and free space.").await;
        }
        // The work tree as the turn finds it, read before the agent has the prompt; the snapshot
        // lock is held from here until that tree is recorded.
        let mut captured = None;
        if self.snapshots && in_tree {
            let guard = self.snap_lock.clone().lock_owned().await;
            let c = self.cwd.clone();
            match tokio::task::spawn_blocking(move || snapshot::capture(&c)).await {
                Ok(Ok(tree)) => captured = Some((guard, tree)),
                _ => self.stream.recording_issue(&self.session, "snapshots", Some(turn),
                    "Could not capture the turn’s start snapshot. Check the worktree and free space.").await,
            }
            timing::mark(&self.session, "turn.snapshot");
        }
        crate::hooks::delay(crate::hooks::Hook::TurnPrep).await;
        self.active = true;
        self.note_prompt(text, steer, queued).await;
        let sent = self
            .driver
            .send(Command::Prompt {
                text: text.to_string(),
            })
            .await;
        timing::mark(&self.session, "turn.sent");
        if sent.is_ok() {
            self.agent_state.send_modify(|a| a.delivered += 1);
        }
        // Its commit and ref are written while the agent already works on the prompt.
        if let Some((guard, tree)) = captured {
            self.record(turn, tree, guard).await;
        }
        if let Err(e) = sent {
            self.turn_lease
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            self.active = false;
            return Err(e);
        }
        Ok(turn)
    }

    /// Record turn `turn`'s captured tree as its snapshot ref, in the background; the lock is
    /// released when the ref is written (or the write failed, which is said in a notice).
    async fn record(&mut self, turn: u32, tree: String, guard: tokio::sync::OwnedMutexGuard<()>) {
        if let Some(prev) = self.recording.take() {
            let _ = prev.await;
        }
        let (c, s, stream) = (self.cwd.clone(), self.session.clone(), self.stream.clone());
        self.recording = Some(tokio::spawn(async move {
            let (c2, s2) = (c.clone(), s.clone());
            let r = tokio::task::spawn_blocking(move || {
                snapshot::record(&c2, &s2, &turn.to_string(), &tree)
            })
            .await;
            drop(guard);
            if !matches!(r, Ok(Ok(_))) {
                stream.recording_issue(&s, "snapshots", Some(turn),
                    "Could not save the turn’s start snapshot. Check the worktree and free space.").await;
            }
            timing::mark(&s, "turn.recorded");
        }));
    }

    /// Wait for a snapshot still being recorded (before the session closes).
    async fn recorded(&mut self) {
        if let Some(h) = self.recording.take() {
            let _ = h.await;
        }
    }

    async fn next_queued(&mut self) {
        if let Some((t, steer)) = self.queue.pop_front() {
            if let Err(e) = self.start_turn(&t, steer, true).await {
                self.notice("error", format!("could not start the queued prompt: {e:#}"))
                    .await;
            }
        }
        if self.queue.is_empty() {
            self.queued_lease = None;
        }
    }

    /// Graceful stop of the running agent (its stdin closed, then the group after the grace
    /// period), then the same agent started again with `spec`. Its exit is not the session's.
    async fn restart(&mut self, spec: &crate::LaunchSpec, hard: bool) -> Result<SessionInfo> {
        self.guard_termination().await;
        self.recorded().await;
        self.gen.lock().unwrap_or_else(|x| x.into_inner()).retired = true;
        // hard: the agent may still be applying something nobody confirmed; it is killed and
        // reaped before anything else, so nothing it does can land afterwards
        let ended = if hard {
            self.driver.kill().await
        } else {
            self.driver.close().await
        };
        // nothing new starts next to an agent (or what it left running) not confirmed ended: the
        // old driver stays, and the caller's recovery reports the end as unconfirmed
        if !ended.as_ref().is_ok_and(|info| !info.group_unconfirmed) {
            self.record_uncertain_group().await;
        }
        match ended {
            Ok(info) if info.group_unconfirmed => bail!(
                "the agent's end could not be confirmed (its exit could not be observed safely, so \
                 what it left running may still run)"
            ),
            Err(e) => bail!("the agent's end could not be confirmed: {e:#}"),
            Ok(_) => {}
        }
        self.next_gen += 1;
        let (d, g, r) = driver_gen(
            self.kind,
            &self.drv_tx,
            true,
            self.next_gen,
            &self.agent_state,
        );
        // the old driver (and with it the last sender to its relay) goes; its relay is drained
        // before the new agent starts
        drop(std::mem::replace(&mut self.driver, d));
        self.gen = g;
        self.termination_guarded = false;
        #[cfg(unix)]
        {
            self.uncertainty_recorded = false;
        }
        self.old_relays.extend(self.relay.replace(r));
        self.drain_old_relays().await?;
        self.driver.start(spec).await
    }

    /// Wait (bounded) until every replaced generation's relay has ended. Not ended in time: the
    /// ones left stay owned (waited for again next time) and nothing is started.
    async fn drain_old_relays(&mut self) -> Result<()> {
        let deadline = tokio::time::Instant::now() + kill_wait();
        while let Some(mut h) = self.old_relays.pop() {
            if tokio::time::timeout_at(deadline, &mut h).await.is_err() {
                self.old_relays.push(h);
                bail!("the replaced agent's events did not finish arriving; nothing was started");
            }
        }
        Ok(())
    }

    /// See [`SCmd::KillAgent`].
    async fn kill_agent(&mut self, why: &str) -> Result<usize, String> {
        self.guard_termination().await;
        let _ = tokio::time::timeout(kill_wait(), self.recorded()).await;
        self.gen.lock().unwrap_or_else(|x| x.into_inner()).retired = true;
        // bounded: a kill that is not confirmed in time is reported, never waited on for good
        let killed = match tokio::time::timeout(kill_wait(), self.driver.kill()).await {
            Ok(Ok(info)) if info.group_unconfirmed => Err(
                "its exit could not be observed safely, so what it left running is not confirmed ended"
                    .to_string(),
            ),
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => Err(format!("{e:#}")),
            Err(_) => Err(format!(
                "it did not exit within {} ms of the kill",
                kill_wait().as_millis()
            )),
        };
        if killed.is_err() {
            self.record_uncertain_group().await;
        }
        self.agent_state.send_modify(|a| a.ended = true);
        self.queued_lease = None;
        let queued = std::mem::take(&mut self.queue).len();
        let running = std::mem::replace(&mut self.active, false);
        let n = queued + usize::from(running);
        if running {
            // the turn ends here (through the forwarder, so its row and the session's state
            // follow), cancelled
            let _ = self
                .drv_tx
                .send(Event::new(
                    &self.session,
                    self.stream.elapsed_ms().await,
                    Body::TurnEnd {
                        stop_reason: CANCELLED_BY_MUSTER.into(),
                        duration_ms: 0,
                    },
                ))
                .await;
        }
        if n > 0 {
            let what = match (running, queued) {
                (true, 0) => "the running turn".to_string(),
                (true, q) => format!(
                    "the running turn and {q} queued prompt{}",
                    if q == 1 { "" } else { "s" }
                ),
                (false, q) => format!("{q} queued prompt{}", if q == 1 { "" } else { "s" }),
            };
            self.notice("error", format!("{what} cancelled: {why}"))
                .await;
        } else {
            self.notice("warn", format!("the agent was stopped: {why}"))
                .await;
        }
        if let Err(e) = &killed {
            self.notice(
                "error",
                format!("the agent could not be confirmed stopped: {e}"),
            )
            .await;
        }
        killed.map(|()| n)
    }

    /// The restarted agent is the session's own from here: an exit it held back goes out.
    async fn confirm(&mut self) {
        let parked = {
            let mut g = self.gen.lock().unwrap_or_else(|x| x.into_inner());
            g.probation = false;
            g.parked.take()
        };
        if let Some(e) = parked {
            let _ = self.drv_tx.send(e).await;
        }
    }

    async fn close_driver(&mut self) -> Result<ExitInfo> {
        self.guard_termination().await;
        self.confirm().await;
        self.recorded().await;
        let r = self.driver.close().await;
        if !r.as_ref().is_ok_and(|info| !info.group_unconfirmed) {
            self.record_uncertain_group().await;
        }
        r
    }

    async fn run(
        mut self,
        mut cmd_rx: mpsc::Receiver<SCmd>,
        mut note_rx: mpsc::UnboundedReceiver<Note>,
    ) {
        loop {
            tokio::select! {
                cmd = cmd_rx.recv() => match cmd {
                    Some(SCmd::Prompt(t, reply)) => {
                        let r = if self.active { self.enqueue(t, false).await }
                                else { self.start_turn(&t, false, false).await.map(Some) };
                        let _ = reply.send(r);
                    }
                    Some(SCmd::Steer(t, reply)) => {
                        // an agent that cannot be steered mid-turn gets it as the next turn
                        let r = if !self.active { self.start_turn(&t, true, false).await.map(Some) }
                                else if self.native_steer {
                                    self.note_prompt(&t, true, false).await;
                                    self.driver.send(Command::Steer { text: t }).await.map(|_| None)
                                } else { self.enqueue(t, true).await };
                        let _ = reply.send(r);
                    }
                    Some(SCmd::Other(c, reply)) => {
                        if matches!(c, Command::Cancel) { self.queue.clear(); self.queued_lease = None; }
                        let _ = reply.send(self.driver.send(c).await);
                    }
                    Some(SCmd::Switch(model, expect, reply)) => {
                        let _ = reply.send(self.driver.switch_model(model, expect).await);
                    }
                    Some(SCmd::Control(req, reply)) => {
                        let _ = reply.send(self.driver.control(req).await);
                    }
                    Some(SCmd::KillAgent(why, reply)) => {
                        let n = self.kill_agent(&why).await;
                        let _ = reply.send(n);
                    }
                    Some(SCmd::ConfirmRestart(reply)) => {
                        self.confirm().await;
                        let _ = reply.send(());
                    }
                    Some(SCmd::HoldExit(reply)) => {
                        self.gen.lock().unwrap_or_else(|x| x.into_inner()).probation = true;
                        let _ = reply.send(());
                    }
                    Some(SCmd::Restart(spec, hard, reply)) => {
                        let r = if self.active || !self.queue.is_empty() {
                            Err(anyhow::anyhow!("a turn is running; changes apply between turns"))
                        } else {
                            self.restart(&spec, hard).await
                        };
                        let _ = reply.send(r);
                    }
                    Some(SCmd::Close(reply)) => {
                        // a closing session's agent exits as the session's, on probation or not
                        let r = self.close_driver().await;
                        let _ = reply.send(r);
                        return;
                    }
                    None => { let _ = self.close_driver().await; return; }
                },
                note = note_rx.recv() => match note {
                    Some(Note::TurnEnd) => {
                        self.active = false;
                        // asked again for the next prompt (the folder may have become a work tree)
                        self.git = GitCheck::start(&self.cwd);
                        self.next_queued().await;
                    }
                    Some(Note::Exited) => {
                        self.guard_termination().await;
                        self.turn_lease.lock().unwrap_or_else(|e| e.into_inner()).take();
                        self.active = false;
                        self.queue.clear();
                        self.queued_lease = None;
                    }
                    None => {}
                },
            }
        }
    }
}

impl Session {
    /// Spawn the agent and complete its handshake. Every event (including the handshake's, and
    /// the `Error` of a failed start) arrives on `out_tx`'s receiver, which the caller keeps.
    pub async fn open(p: Planned, o: SessionOpts, out_tx: mpsc::Sender<Event>) -> Result<Session> {
        timing::mark(&p.spec.session, "open.begin");
        let (agent, home) = (p.manifest.name.clone(), o.home.clone());
        // the credential the start runs with (the plan login, the gateway key or the hub, as the
        // plan resolved it), its account and login files, captured before it begins
        let scope = muster_core::accounts::current_scope_planned(
            &p.manifest,
            Some(&p.spec.build),
            p.auth,
            &muster_core::paths::home(),
            &muster_core::accounts::Env::from_process(),
            None,
        );
        timing::mark(&p.spec.session, "open.scope");
        let (manifest, auth) = (p.manifest.clone(), p.auth);
        let r = Self::open_inner(p, o, out_tx, scope.clone()).await;
        // an auth or licence failure of a real start is remembered for that agent, build and
        // account (plain reason only)
        let msg = r.as_ref().err().map(|e| e.to_string());
        muster_core::accounts::note_start(
            &home,
            &agent,
            &scope,
            msg.as_deref().map_or(Ok(()), Err),
        );
        // and the error says what to run (`Kimi Code is not signed in: run \`kimi login\``)
        r.map_err(|e| {
            match muster_core::accounts::start_error_fix(&manifest, auth, &format!("{e:#}")) {
                Some(fix) => anyhow::anyhow!("{e:#}. {fix}"),
                None => e,
            }
        })
    }

    async fn open_inner(
        p: Planned,
        o: SessionOpts,
        out_tx: mpsc::Sender<Event>,
        scope: String,
    ) -> Result<Session> {
        let mut spec = p.spec.clone();
        let (drv_tx, mut drv_rx) = mpsc::channel::<Event>(1024);
        let (note_tx, note_rx) = mpsc::unbounded_channel::<Note>();
        let rec = Arc::new(Mutex::new(TurnRecorder::default()));
        let agent_sid = Arc::new(Mutex::new(None));
        // An ACP session whose model does not match is stopped by its driver, not just warned about;
        // so is a Claude session, by its driver, at the first turn's init (it checks every turn's
        // init against the same expected model, `LaunchSpec::expect_model`). The warning below
        // covers the driver that does not stop for it (Codex).
        let acp = p.manifest.driver == muster_core::manifest::Driver::Acp;
        let expected = Arc::new(Mutex::new(p.expected_model.clone().filter(|_| !acp)));
        // Every session's events are kept (see `muster_core::transcript`), whoever started it.
        let transcript = Transcript::open(&o.home, &spec.session);
        // Held while the session runs: `muster snapshots prune` never deletes a held session's refs.
        let live = muster_core::transcript::hold_live(&o.home, &spec.session).ok();
        let stream = Stream::new(out_tx, transcript.clone());
        if transcript.is_none() {
            stream
                .recording_issue(
                    &spec.session,
                    "transcript",
                    None,
                    "Could not start the transcript writer. Check available system resources.",
                )
                .await;
        }
        // the agent's events and muster's own run on one clock, across restarts too
        spec.clock = Some(stream.opened().await);
        // Whether the folder is a git work tree is asked now, next to the agent's start, so the
        // first prompt does not wait for it; the snapshot lock orders the session's snapshots.
        let git = GitCheck::start(&spec.cwd);
        let turn_lease: Arc<Mutex<Option<Arc<turnlog::Lease>>>> = Arc::new(Mutex::new(None));
        let snap_lock: SnapLock = Arc::new(tokio::sync::Mutex::new(()));

        let fwd = {
            let (rec, sid_slot) = (rec.clone(), agent_sid.clone());
            let stream = stream.clone();
            let (home, cwd, session) = (o.home.clone(), spec.cwd.clone(), spec.session.clone());
            let snaps = o.snapshots;
            let snap_lock = snap_lock.clone();
            let turn_lease = turn_lease.clone();
            let expected = expected.clone();
            let (manifest, auth) = (p.manifest.clone(), p.auth);
            let mut started = false;
            // timing only: whether this turn's first chunk has been marked
            let mut chunked = false;
            // the turn (as numbered when it began) whose end came through last
            let mut end_seen = 0u32;
            tokio::spawn(async move {
                let write_rows = async |rows: Vec<serde_json::Value>| {
                    for r in rows {
                        if record::append_jsonl(&record::turns_path(&home), &r).is_err() {
                            let turn = r["turn"].as_u64().and_then(|v| u32::try_from(v).ok());
                            stream.recording_issue(&session, "turns", turn,
                                "Could not save turn usage and costs. Check the state directory’s permissions and free space.").await;
                        }
                    }
                };
                loop {
                    // A held turn row waits briefly for usage that trails the turn end.
                    let held = rec.lock().unwrap_or_else(|x| x.into_inner()).has_held();
                    let text_held = stream.is_holding().await;
                    let e = if held || text_held {
                        match tokio::time::timeout(Duration::from_millis(250), drv_rx.recv()).await
                        {
                            Ok(e) => e,
                            Err(_) => {
                                if held {
                                    let row = rec.lock().unwrap_or_else(|x| x.into_inner()).flush();
                                    write_rows(row.into_iter().collect()).await;
                                }
                                if text_held {
                                    stream.release_idle().await;
                                }
                                continue;
                            }
                        }
                    } else {
                        drv_rx.recv().await
                    };
                    let Some(e) = e else { break };
                    // A turn ends once: the cancellation muster adds when it kills an agent is
                    // dropped if the turn's own end already came through here (it was on its way
                    // when the generation was retired).
                    if let Body::TurnEnd { stop_reason, .. } = &e.body {
                        let turn = rec.lock().unwrap_or_else(|x| x.into_inner()).turn();
                        if stop_reason == CANCELLED_BY_MUSTER && end_seen >= turn {
                            continue;
                        }
                        end_seen = turn;
                    }
                    if timing::enabled() {
                        match &e.body {
                            Body::Chunk { .. } if !chunked => {
                                chunked = true;
                                timing::mark(&session, "first.chunk");
                            }
                            Body::TurnEnd { .. } => {
                                chunked = false;
                                timing::mark(&session, "turn.end");
                            }
                            _ => {}
                        }
                    }
                    let mut extra: Vec<Event> = Vec::new();
                    // A credential refused after the start (an API key is only checked when the
                    // first prompt reaches the provider) is remembered like a refused start, and
                    // the transcript says what to do. A refused start is handled where it fails.
                    match &e.body {
                        Body::SessionStarted { .. } => started = true,
                        Body::Error {
                            kind: ErrorKind::Auth,
                            message,
                            ..
                        } if started => {
                            muster_core::accounts::note_start(
                                &home,
                                &manifest.name,
                                &scope,
                                Err(message),
                            );
                            if let Some(fix) =
                                muster_core::accounts::start_error_fix(&manifest, auth, message)
                            {
                                extra.push(Event::new(
                                    &e.session,
                                    e.t,
                                    Body::Notice {
                                        level: "error".into(),
                                        message: fix,
                                    },
                                ));
                            }
                        }
                        _ => {}
                    }
                    if let Body::SessionStarted {
                        model_reported,
                        agent_session_id,
                        ..
                    } = &e.body
                    {
                        *sid_slot.lock().unwrap_or_else(|x| x.into_inner()) =
                            agent_session_id.clone();
                        let want = expected.lock().unwrap_or_else(|x| x.into_inner()).clone();
                        if let Some(want) = &want {
                            let msg = match model_reported {
                                Some(got) if model_matches(want, got) => None,
                                Some(got) => Some(format!(
                                    "model mismatch: the route asked for {want}, the agent reports {got}"
                                )),
                                None => Some(format!(
                                    "the route asked for {want}, but the agent reports no model"
                                )),
                            };
                            if let Some(message) = msg {
                                extra.push(Event::new(
                                    &e.session,
                                    e.t,
                                    Body::Notice {
                                        level: "warn".into(),
                                        message,
                                    },
                                ));
                            }
                        }
                    }
                    let rows = rec.lock().unwrap_or_else(|x| x.into_inner()).feed(&e);
                    write_rows(rows).await;
                    // The turn's end goes into the work tree's turn log before its end snapshot.
                    if e.is_turn_end() {
                        let held = turn_lease.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        let turn = rec.lock().unwrap_or_else(|x| x.into_inner()).ended();
                        if held.is_some_and(|l| l.end(turn).is_err()) {
                            stream.recording_issue(&session, "turnlog", Some(turn),
                                "Could not write the work tree’s turn log, so an undo cannot tell whether this turn ran beside another session’s. Check the .git folder’s permissions and free space.").await;
                        }
                    }
                    // The turn-end snapshot comes first, so a viewer that reads the changes when
                    // it sees the turn end finds them.
                    if e.is_turn_end() && snaps {
                        // after the turn's start snapshot has been recorded
                        let _order = snap_lock.lock().await;
                        let turn = rec.lock().unwrap_or_else(|x| x.into_inner()).ended();
                        let (c, s) = (cwd.clone(), session.clone());
                        let saved = tokio::task::spawn_blocking(move || {
                            if snapshot::in_work_tree(&c) {
                                snapshot::snapshot(&c, &s, &format!("{turn}-end"))?;
                            }
                            Ok::<_, anyhow::Error>(())
                        })
                        .await;
                        if !matches!(saved, Ok(Ok(()))) {
                            stream.recording_issue(&session, "snapshots", Some(turn),
                                "Could not save the turn’s end snapshot. Undo is unavailable for this turn. Check the worktree and free space.").await;
                        }
                    }
                    let (turn_end, exited) =
                        (e.is_turn_end(), matches!(e.body, Body::Exited { .. }));
                    if turn_end {
                        turn_lease.lock().unwrap_or_else(|e| e.into_inner()).take();
                    }
                    let mut open = stream.emit(e).await;
                    for x in extra {
                        open &= stream.emit(x).await;
                    }
                    // After the turn end is in the stream, so a queued prompt's "You" line follows it.
                    if turn_end {
                        let _ = note_tx.send(Note::TurnEnd);
                    } else if exited {
                        let _ = note_tx.send(Note::Exited);
                    }
                    if !open {
                        break;
                    }
                }
                stream.flush().await;
                let row = rec.lock().unwrap_or_else(|x| x.into_inner()).flush();
                write_rows(row.into_iter().collect()).await;
            })
        };

        let agent_state = Arc::new(tokio::sync::watch::channel(AgentState::default()).0);
        let (mut driver, gen, relay) =
            driver_gen(p.manifest.driver, &drv_tx, false, 0, &agent_state);
        let started = record::now();
        // The agent's `--version` runs next to its start, for the launch rows, instead of before it.
        let version = tokio::task::spawn_blocking(p.version_reader());
        let info = match driver.start(&spec).await {
            Ok(i) => i,
            Err(e) => {
                let msg = muster_core::sanitize::clean_trunc(&format!("{e:#}"), 400);
                if e.downcast_ref::<crate::proto::SpawnError>().is_some() {
                    // No process ran and no event was produced: give the consumer one.
                    stream
                        .emit(Event::new(
                            &spec.session,
                            0,
                            Body::Error {
                                kind: ErrorKind::Agent,
                                message: msg.clone(),
                                retryable: false,
                            },
                        ))
                        .await;
                } else if let Some(h) = e.downcast_ref::<crate::proto::HandshakeError>() {
                    // A process did run (and died or was refused): it still leaves a launch row.
                    let l = Launch {
                        session: spec.session.clone(),
                        agent: spec.agent.clone(),
                        build: spec.build.clone(),
                        version: version.await.ok().flatten(),
                        route: spec.route.clone(),
                        billing: p.billing.clone(),
                        cwd: spec.cwd.to_string_lossy().into_owned(),
                        pid: Some(h.pid),
                        start: started,
                        end: Some(record::now()),
                        exit: Some(serde_json::json!({
                            "code": h.exit.code, "signal": h.exit.signal, "killed": h.exit.killed,
                            "error": muster_core::sanitize::mask_secrets(&msg),
                        })),
                        agent_session_id: None,
                    };
                    if record::append_jsonl(&record::launches_path(&o.home), &l.row("end")).is_err()
                    {
                        stream.recording_issue(&spec.session, "launches", None,
                            "Could not save the failed start. Check the state directory’s permissions and free space.").await;
                    }
                }
                drop(driver);
                drop(drv_tx);
                let _ = fwd.await;
                // after the agent's own error: what to run, in the session's events (the web
                // transcript shows them; the HTTP start has already answered)
                if let Some(fix) = muster_core::accounts::start_error_fix(&p.manifest, p.auth, &msg)
                {
                    stream.notice(&spec.session, "error", fix).await;
                }
                if let Some(t) = transcript {
                    let _ = tokio::task::spawn_blocking(move || t.finish()).await;
                }
                return Err(e);
            }
        };

        // A mismatch between the route and the model the ACP agent reports ends the session: it
        // must not go on running a model nobody chose.
        if let (true, Some(want)) = (
            p.manifest.driver == muster_core::manifest::Driver::Acp,
            p.expected_model.as_deref(),
        ) {
            let why = match info.model_reported.as_deref() {
                Some(got) if acp_route_is(want, got) => None,
                Some(got) => Some(format!(
                    "model mismatch: the route asked for {want}, the agent reports {got}"
                )),
                None => Some(format!(
                    "the route asked for {want}, but the agent reports no model"
                )),
            };
            if let Some(why) = why {
                let msg = format!("{}; the session was stopped, nothing was sent", why);
                stream
                    .emit(Event::new(
                        &spec.session,
                        0,
                        Body::Error {
                            kind: ErrorKind::Agent,
                            message: muster_core::sanitize::clean_trunc(&msg, 400),
                            retryable: false,
                        },
                    ))
                    .await;
                drop(driver); // ends the agent's process group
                drop(drv_tx);
                let _ = fwd.await;
                if let Some(t) = transcript {
                    let _ = tokio::task::spawn_blocking(move || t.finish()).await;
                }
                bail!("{msg}");
            }
        }

        let launch = Launch {
            session: spec.session.clone(),
            agent: spec.agent.clone(),
            build: spec.build.clone(),
            version: None,
            route: spec.route.clone(),
            billing: p.billing.clone(),
            cwd: spec.cwd.to_string_lossy().into_owned(),
            pid: info.pid,
            start: started,
            end: None,
            exit: None,
            agent_session_id: info.agent_session_id.clone(),
        };
        // The start row is written once the version is read (it ran next to the spawn): the
        // session is ready now, not after it. `close` waits for it before the end row.
        let start_row = {
            let (mut l, home, stream) = (launch.clone(), o.home.clone(), stream.clone());
            tokio::spawn(async move {
                l.version = version.await.ok().flatten();
                if record::append_jsonl(&record::launches_path(&home), &l.row("start")).is_err() {
                    stream.recording_issue(&l.session, "launches", None,
                        "Could not save the session start. Check the state directory’s permissions and free space.").await;
                }
                l.version
            })
        };
        timing::mark(&spec.session, "open.ready");

        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let runner = Runner {
            driver,
            kind: p.manifest.driver,
            drv_tx,
            gen,
            relay: Some(relay),
            old_relays: Vec::new(),
            next_gen: 0,
            agent_state: agent_state.clone(),
            native_steer: p.manifest.driver.native_steer(),
            rec: rec.clone(),
            snapshots: o.snapshots,
            cwd: spec.cwd.clone(),
            session: spec.session.clone(),
            agent: p.manifest.name.clone(),
            stream: stream.clone(),
            active: false,
            queue: VecDeque::new(),
            git,
            snap_lock,
            turn_lease,
            queued_lease: None,
            termination_guarded: false,
            #[cfg(unix)]
            uncertainty_recorded: false,
            recording: None,
        };
        let task = tokio::spawn(runner.run(cmd_rx, note_rx));
        Ok(Session {
            cmd_tx,
            info,
            session: spec.session.clone(),
            home: o.home,
            launch,
            start_row: Some(start_row),
            agent_sid,
            expected,
            rec,
            transcript,
            stream,
            fwd,
            task,
            base: spec,
            model_arg: None,
            agent_state,
            _live: live,
        })
    }

    /// The session's ordered event stream, for events muster itself adds (a refused prompt).
    pub fn stream(&self) -> Stream {
        self.stream.clone()
    }

    /// Send a prompt. `Some(n)` = turn `n` started now; `None` = a turn is running, so it waits
    /// its turn (and is snapshotted and numbered when it starts).
    pub async fn prompt(&mut self, text: &str) -> Result<Option<u32>> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SCmd::Prompt(text.to_string(), tx))
            .await
            .map_err(|_| anyhow::anyhow!("the session has ended"))?;
        rx.await
            .map_err(|_| anyhow::anyhow!("the session has ended"))?
    }

    pub async fn send(&mut self, cmd: Command) -> Result<()> {
        let (r, rx_r);
        match cmd {
            Command::Prompt { text } => return self.prompt(&text).await.map(|_| ()),
            Command::Steer { text } => {
                let (tx, rx) = oneshot::channel();
                self.cmd_tx
                    .send(SCmd::Steer(text, tx))
                    .await
                    .map_err(|_| anyhow::anyhow!("the session has ended"))?;
                return rx
                    .await
                    .map_err(|_| anyhow::anyhow!("the session has ended"))?
                    .map(|_| ());
            }
            other => {
                let (tx, rx) = oneshot::channel();
                r = self.cmd_tx.send(SCmd::Other(other, tx)).await;
                rx_r = rx;
            }
        }
        r.map_err(|_| anyhow::anyhow!("the session has ended"))?;
        rx_r.await
            .map_err(|_| anyhow::anyhow!("the session has ended"))?
    }

    /// Switch the running session to `model` (a plan route of this session's agent and build,
    /// decided by the caller) and wait for the driver to confirm it. Only after the confirmation
    /// does the session's record follow: its launch row, the model its reports are compared with,
    /// the model the turns from here are recorded on, and a notice in the event stream. On
    /// refusal or failure nothing changes.
    ///
    /// `Ok` is the model the session now runs: the one the agent confirmed when it named one
    /// (Claude resolves `sonnet` to `claude-sonnet-5-5`), else the one the route asked for.
    pub async fn switch_model(&mut self, model: String, to: SwitchTo) -> Result<Option<String>> {
        let sent = model.clone();
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SCmd::Switch(model, to.expected_model.clone(), tx))
            .await
            .map_err(|_| anyhow::anyhow!("the session has ended"))?;
        let confirmed = rx
            .await
            .map_err(|_| anyhow::anyhow!("the session has ended"))??;
        let now = confirmed.or_else(|| to.expected_model.clone());
        self.model_arg = Some(sent);
        self.launch.route = Some(to.route.clone());
        self.launch.billing = to.billing;
        *self.expected.lock().unwrap_or_else(|x| x.into_inner()) = to.expected_model;
        if let Some(m) = &now {
            self.rec
                .lock()
                .unwrap_or_else(|x| x.into_inner())
                .set_model(m);
        }
        let route = muster_core::sanitize::clean_trunc(&to.route, 80);
        let message = match &now {
            Some(m) if *m != to.route => {
                format!(
                    "model switched to {route} ({})",
                    muster_core::sanitize::clean_trunc(m, 80)
                )
            }
            _ => format!("model switched to {route}"),
        };
        self.stream.notice(&self.session, "info", message).await;
        Ok(now)
    }

    /// The agent's own id of the conversation (Claude's session id), once it has named it.
    pub fn agent_session_id(&self) -> Option<String> {
        self.agent_sid
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .clone()
            .or_else(|| self.info.agent_session_id.clone())
    }

    /// One control request of a context edit (Claude's `mcp_toggle`), waited for.
    pub async fn control(&mut self, req: serde_json::Value) -> Result<serde_json::Value> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SCmd::Control(req, tx))
            .await
            .map_err(|_| anyhow::anyhow!("the session has ended"))?;
        rx.await
            .map_err(|_| anyhow::anyhow!("the session has ended"))?
    }

    /// The argv a restart runs: the start's, on the model the session runs now (a confirmed
    /// switch replaces the `--model` value), resuming the agent's conversation, plus `extra`.
    pub fn restart_argv(&self, resume: &str, extra: &[String]) -> Vec<String> {
        let mut argv = self.base.argv.clone();
        if let Some(m) = &self.model_arg {
            if let Some(i) = argv.iter().rposition(|a| a == "--model") {
                if i + 1 < argv.len() {
                    argv[i + 1] = m.clone();
                }
            }
        }
        argv.extend(["--resume".to_string(), resume.to_string()]);
        argv.extend(extra.iter().cloned());
        argv
    }

    /// Stop the agent gracefully and start it again on the same conversation (Claude's `--resume
    /// <agent session id>`) with `extra` flags, between turns only. The same muster session, event
    /// stream, transcript and turn numbering go on; the agent's own exit is not recorded as the
    /// session's end.
    pub async fn restart(&mut self, extra: Vec<String>) -> Result<SessionInfo> {
        self.restart_how(extra, false).await
    }

    /// [`Session::restart`], with `hard`: the running agent is killed and reaped at once instead
    /// of stopped gracefully (its outcome is uncertain; nothing it still does may land).
    pub async fn restart_how(&mut self, extra: Vec<String>, hard: bool) -> Result<SessionInfo> {
        let Some(sid) = self.agent_session_id() else {
            bail!("the agent has not started its conversation yet; send a first prompt");
        };
        let mut spec = self.base.clone();
        spec.argv = self.restart_argv(&sid, &extra);
        spec.expect_model = self
            .expected
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .clone()
            .or(spec.expect_model);
        spec.turns_before = self.rec.lock().unwrap_or_else(|x| x.into_inner()).ended();
        spec.clock = Some(self.stream.opened().await);
        spec.resume_id = Some(sid.clone());
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SCmd::Restart(Box::new(spec), hard, tx))
            .await
            .map_err(|_| anyhow::anyhow!("the session has ended"))?;
        let info = rx
            .await
            .map_err(|_| anyhow::anyhow!("the session has ended"))??;
        self.info.pid = info.pid;
        Ok(info)
    }

    /// The current agent process: its generation and whether it ended, at once (its public exit
    /// may be held back while a restart is not confirmed).
    pub fn agent_state(&self) -> tokio::sync::watch::Receiver<AgentState> {
        self.agent_state.subscribe()
    }

    /// Kill and reap the agent now, cancel its running turn and queued prompts (a notice says
    /// why); the session stays, with no agent until a restart. The prompts cancelled.
    pub async fn kill_agent(&mut self, why: String) -> Result<usize> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(SCmd::KillAgent(why, tx))
            .await
            .map_err(|_| anyhow::anyhow!("the session has ended"))?;
        rx.await
            .map_err(|_| anyhow::anyhow!("the session has ended"))?
            .map_err(|e| anyhow::anyhow!(e))
    }

    /// The restarted agent is the session's own (its exit is the session's end from here). Called
    /// once a restart is verified, or given up on.
    /// See [`SCmd::HoldExit`].
    pub async fn hold_exit(&mut self) {
        let (tx, rx) = oneshot::channel();
        if self.cmd_tx.send(SCmd::HoldExit(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }

    pub async fn confirm_restart(&mut self) {
        let (tx, rx) = oneshot::channel();
        if self.cmd_tx.send(SCmd::ConfirmRestart(tx)).await.is_ok() {
            let _ = rx.await;
        }
    }

    /// Close the child (graceful, then the process group), write the end launch row. The caller
    /// must keep reading the event channel while this runs: a full channel would otherwise
    /// hold the agent's last events (and so its exit) back.
    pub async fn close(self) -> Result<ExitInfo> {
        let (tx, rx) = oneshot::channel();
        let r = if self.cmd_tx.send(SCmd::Close(tx)).await.is_ok() {
            rx.await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the session task ended")))
        } else {
            Err(anyhow::anyhow!("the session has ended"))
        };
        let _ = self.task.await;
        let _ = self.fwd.await;
        let mut l = self.launch;
        if let Some(h) = self.start_row {
            l.version = h.await.ok().flatten();
        }
        l.end = Some(record::now());
        l.agent_session_id = self
            .agent_sid
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .clone()
            .or(l.agent_session_id);
        if let Ok(x) = &r {
            l.exit =
                Some(serde_json::json!({"code": x.code, "signal": x.signal, "killed": x.killed}));
        }
        let r = r.and_then(|info| {
            if info.group_unconfirmed {
                bail!("the agent's process group could not be confirmed stopped");
            }
            Ok(info)
        });
        if let Err(error) = &r {
            let exit = l.exit.get_or_insert_with(|| serde_json::json!({}));
            exit["close_error"] = serde_json::json!(muster_core::sanitize::clean_trunc(
                &muster_core::sanitize::mask_secrets(&format!("{error:#}")),
                240
            ));
        }
        // The terminal row retains recording problems even when the transcript itself failed.
        if let Some(t) = self.transcript.clone() {
            let _ = tokio::task::spawn_blocking(move || t.flush_pending()).await;
        }
        self.stream.check_transcript(&self.session).await;
        let mut row = l.row("end");
        row["recording_issues"] = serde_json::json!(self.stream.0.lock().await.recording_issues);
        let end = record::append_jsonl(&record::launches_path(&self.home), &row);
        if end.is_err() {
            self.stream.recording_issue(&self.session, "launches", None,
                "Could not save the session end. Check the state directory’s permissions and free space.").await;
        }
        if let Some(t) = self.transcript {
            let _ = tokio::task::spawn_blocking(move || t.finish()).await;
            self.stream.check_transcript(&self.session).await;
        }
        // Context watchers may still hold a Stream clone. Close the shared sender so the
        // server can drain this session even while those watchers finish.
        self.stream.0.lock().await.out.take();
        end.context("could not save the session end")?;
        r
    }
}

#[cfg(test)]
mod tests {

    /// A retired generation's events never reach the session, whatever they are (a buffered
    /// breakdown, a notice, its exit); a generation on probation holds back only its exit, and its
    /// end is known at once through the agent state.
    #[tokio::test]
    async fn a_retired_generation_s_events_are_dropped_and_a_probation_exit_is_known_at_once() {
        let (out_tx, mut out_rx) = mpsc::channel(16);
        let state = Arc::new(tokio::sync::watch::channel(AgentState::default()).0);
        let (tx, rx) = mpsc::channel(16);
        let g: GenRef = Arc::new(Mutex::new(Gen {
            id: 3,
            retired: false,
            probation: true,
            parked: None,
        }));
        state.send_replace(AgentState {
            gen: 3,
            ended: false,
            why: None,
            delivered: 0,
        });
        let relay = relay(rx, out_tx, g.clone(), state.clone());
        let ev = |b: Body| Event::new("s", 0, b);
        tx.send(ev(Body::Notice {
            level: "info".into(),
            message: "live".into(),
        }))
        .await
        .unwrap();
        tx.send(ev(Body::Exited {
            code: Some(0),
            signal: None,
        }))
        .await
        .unwrap();
        let got = out_rx.recv().await.unwrap();
        assert!(matches!(got.body, Body::Notice { .. }));
        let mut st = state.subscribe();
        tokio::time::timeout(Duration::from_secs(2), st.wait_for(|a| a.ended))
            .await
            .unwrap()
            .unwrap();
        assert!(g.lock().unwrap().parked.is_some(), "the exit is held back");
        g.lock().unwrap().retired = true;
        tx.send(ev(Body::Notice {
            level: "info".into(),
            message: "stale".into(),
        }))
        .await
        .unwrap();
        tx.send(ev(Body::ContextUsage {
            snapshot: Box::default(),
        }))
        .await
        .unwrap();
        drop(tx);
        relay.await.unwrap();
        assert!(
            out_rx.try_recv().is_err(),
            "nothing of a retired generation arrives"
        );
    }

    use super::*;
    use muster_core::event::Role;
    use muster_core::transcript;

    const ID: &str = "0b5f6a2e-1c4d-4e8f-9a7b-3d2c1e0f9a8b";

    fn chunk(text: &str) -> Event {
        Event::new(
            ID,
            1,
            Body::Chunk {
                role: Role::Agent,
                text: text.into(),
            },
        )
    }

    /// Every event reaches the consumer and the file with the same number and content, whether it
    /// came from the agent or from muster (a notice, a prompt's "You" line), and a credential split
    /// across chunks appears in neither.
    #[tokio::test]
    async fn the_consumer_and_the_transcript_get_the_same_numbered_events() {
        let home = tempfile::tempdir().unwrap();
        let tr = Transcript::open(home.path(), ID).unwrap();
        let (tx, mut rx) = mpsc::channel(64);
        let st = Stream::new(tx, Some(tr.clone()));
        st.user_prompt(ID, "first", false, false).await;
        st.emit(chunk("the file has pass")).await;
        st.notice(ID, "warn", "snapshot failed: no space".into())
            .await;
        st.emit(chunk("word=hun")).await;
        st.emit(chunk("ter2 end")).await;
        st.emit(Event::new(
            ID,
            5,
            Body::TurnEnd {
                stop_reason: "end_turn".into(),
                duration_ms: 1,
            },
        ))
        .await;
        st.user_prompt(ID, "queued", false, true).await;
        st.flush().await;
        drop(st);
        let mut live = Vec::new();
        while let Some(e) = rx.recv().await {
            live.push(e);
        }
        tr.finish();
        let stored = transcript::read(home.path(), ID, 0, 1000).unwrap().events;
        assert_eq!(live.len(), stored.len());
        for (i, (l, d)) in live.iter().zip(&stored).enumerate() {
            let want = i as u64 + 1;
            assert_eq!(l.seq, want, "live numbering");
            assert_eq!(d["seq"], want, "stored numbering");
            let mut lv = serde_json::to_value(l).unwrap();
            lv["seq"] = serde_json::json!(want);
            assert_eq!(&lv, d, "event {want} differs");
        }
        let all = serde_json::to_string(&stored).unwrap();
        assert!(!all.contains("hunter2") && !all.contains("hun\""), "{all}");
        // the notice sits where it happened: before the rest of the split credential
        let types: Vec<&str> = stored.iter().map(|e| e["type"].as_str().unwrap()).collect();
        assert_eq!(types[0], "user_prompt");
        assert!(types.contains(&"notice"));
        assert_eq!(*types.last().unwrap(), "user_prompt");
    }
}
