//! `muster run`, `muster chat`, `muster undo`, `muster sessions`: the headless host over the drivers.

use crate::live::{Live, Mode as LiveMode};
use anyhow::{anyhow, bail, Result};
use muster_core::event::{Body, ErrorKind, Event, Role};
use muster_core::record::{self, launches_path, read_jsonl, turns_path};
use muster_core::registry::Registry;
use muster_core::{paths, routes, sanitize, snapshot, transcript};
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts};
use muster_drivers::{Command, ExitInfo};
use muster_server::switch::{plan_switch, Running, Switch};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub struct HostArgs {
    pub agent: String,
    pub build: Option<String>,
    pub route: Option<String>,
    pub cwd: Option<PathBuf>,
    pub ask: bool,
    pub json: bool,
    pub raw: bool,
    pub timeout: u64,
    pub test_argv: Option<Vec<String>>,
}

fn cwd_of(a: &HostArgs) -> Result<PathBuf> {
    let c = match &a.cwd {
        Some(c) => c.clone(),
        None => std::env::current_dir()?,
    };
    std::fs::canonicalize(&c).map_err(|e| anyhow!("cannot use {}: {e}", c.display()))
}

fn plan_for(reg: &Registry, a: &HostArgs) -> Result<muster_drivers::launch::Planned> {
    plan(
        reg,
        &PlanOpts {
            agent: a.agent.clone(),
            build: a.build.clone(),
            route: a.route.clone(),
            cwd: cwd_of(a)?,
            ask: a.ask,
            raw: a.raw,
            argv_override: a.test_argv.clone(),
            ..PlanOpts::default()
        },
        routes::load_gateway,
    )
}

struct Printer {
    json: bool,
    counts: BTreeMap<String, u64>,
    /// The live token line and each turn's summary (stderr), see `live.rs`.
    live: Live,
}

impl Printer {
    fn new(json: bool) -> Self {
        Printer {
            json,
            counts: BTreeMap::new(),
            live: Live::new(LiveMode::detect()),
        }
    }

    fn print(&mut self, e: &Event) {
        let name = serde_json::to_value(e)
            .ok()
            .and_then(|v| v["type"].as_str().map(str::to_string))
            .unwrap_or_default();
        *self.counts.entry(name).or_insert(0) += 1;
        let now = Instant::now();
        let (stdout, stderr) = (std::io::stdout(), std::io::stderr());
        let (mut o, mut er) = (stdout.lock(), stderr.lock());
        let live = &mut self.live;
        live.observe(e, &mut er, now);
        if self.json {
            live.out_text(&mut o, &mut er, &format!("{}\n", e.to_line()));
            live.draw(&mut er, now, false);
            return;
        }
        match &e.body {
            Body::Chunk {
                role: Role::Agent,
                text,
            } => live.out_text(&mut o, &mut er, text),
            Body::MessageEnd { role: Role::Agent } => live.out_text(&mut o, &mut er, "\n"),
            Body::Chunk {
                role: Role::Thought,
                text,
            } => live.err_text(&mut er, text),
            Body::MessageEnd {
                role: Role::Thought,
            } => live.err_break(&mut er),
            Body::SessionStarted {
                agent,
                model_reported,
                ..
            } => live.err_line(
                &mut er,
                &format!(
                    "[session {} · {agent} · {}]",
                    e.session,
                    model_reported.as_deref().unwrap_or("model not reported")
                ),
            ),
            Body::ToolCall { title, .. } => live.err_line(&mut er, &format!("[tool] {title}")),
            Body::PermissionRequest { id, title, .. } => {
                live.err_line(&mut er, &format!("[permission {id}] {title}"))
            }
            Body::PermissionDecided { id, option, by } => {
                live.err_line(&mut er, &format!("[permission {id}] {option:?} by {by:?}"))
            }
            Body::Usage {
                input,
                output,
                cost_usd,
                ..
            } => live.err_line(
                &mut er,
                &format!("[usage] in {input:?} out {output:?} cost {cost_usd:?}"),
            ),
            Body::Error { kind, message, .. } => {
                live.err_line(&mut er, &format!("[error {kind:?}] {message}"))
            }
            Body::RecordingIssue { message, .. } => {
                live.err_line(&mut er, &format!("[recording] {message}"))
            }
            Body::Notice { level, message } => {
                live.err_line(&mut er, &format!("[{level}] {message}"))
            }
            Body::TurnEnd {
                stop_reason,
                duration_ms,
            } => live.err_line(
                &mut er,
                &format!("[turn end: {stop_reason}, {duration_ms} ms]"),
            ),
            Body::Exited { code, signal } => live.err_line(
                &mut er,
                &format!("[exited code {code:?} signal {signal:?}]"),
            ),
            _ => {}
        }
        live.draw(&mut er, now, false);
    }

    /// A prompt went to the agent: its turn's clock starts.
    fn begin(&mut self) {
        self.live
            .begin(&mut std::io::stderr().lock(), Instant::now());
    }

    fn tick(&mut self) {
        self.live
            .tick(&mut std::io::stderr().lock(), Instant::now());
    }

    /// The session is over: held text, a held turn summary, the line cleared.
    fn close(&mut self) {
        self.live
            .close(&mut std::io::stdout().lock(), &mut std::io::stderr().lock());
    }
}

/// The clock of the live line: a redraw (or a plain progress line) between events.
fn live_ticker() -> tokio::time::Interval {
    let mut t = tokio::time::interval(Duration::from_millis(250));
    t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    t
}

fn spawn_stdin(tx: mpsc::Sender<Command>) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            if l.trim().is_empty() {
                continue;
            }
            match serde_json::from_str::<Command>(&l) {
                Ok(c) => {
                    if tx.send(c).await.is_err() {
                        break;
                    }
                }
                Err(e) => eprintln!(
                    "muster: ignoring a stdin line that is not a command: {}",
                    sanitize::clean_trunc(&e.to_string(), 120)
                ),
            }
        }
        // EOF on stdin: the controller is gone.
        let _ = tx.send(Command::Close).await;
    });
}

fn summary(p: &Printer, exit: &Option<ExitInfo>) {
    eprintln!(
        "muster: summary {}",
        json!({"events": p.counts, "unmapped": exit.as_ref().map(|x| &x.unmapped),
               "exit": exit.as_ref().map(|x| json!({"code": x.code, "signal": x.signal, "killed": x.killed}))})
    );
}

/// A blocked read of stdin must not keep the process alive once the session is over.
fn finish<T>(rt: tokio::runtime::Runtime, out: T) -> T {
    rt.shutdown_timeout(Duration::from_millis(50));
    out
}

/// Ctrl-C / SIGINT, and on Unix SIGTERM, as one future that yields the conventional exit code.
/// Windows: `tokio::signal::ctrl_c` also covers Ctrl-Break, and `ctrl_close` / `ctrl_shutdown`
/// cover closing the console window and logoff/shutdown. When muster dies for any reason the
/// agent's Job Object closes and Windows ends the whole tree.
struct Signals {
    #[cfg(unix)]
    int: tokio::signal::unix::Signal,
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
    #[cfg(windows)]
    ctrl_c: tokio::signal::windows::CtrlC,
    #[cfg(windows)]
    brk: tokio::signal::windows::CtrlBreak,
    #[cfg(windows)]
    close: tokio::signal::windows::CtrlClose,
    #[cfg(windows)]
    shutdown: tokio::signal::windows::CtrlShutdown,
}

impl Signals {
    #[cfg(unix)]
    fn new() -> Result<Signals> {
        use tokio::signal::unix::{signal, SignalKind};
        Ok(Signals {
            int: signal(SignalKind::interrupt())?,
            term: signal(SignalKind::terminate())?,
        })
    }

    #[cfg(windows)]
    fn new() -> Result<Signals> {
        use tokio::signal::windows as w;
        Ok(Signals {
            ctrl_c: w::ctrl_c()?,
            brk: w::ctrl_break()?,
            close: w::ctrl_close()?,
            shutdown: w::ctrl_shutdown()?,
        })
    }

    #[cfg(unix)]
    async fn next(&mut self) -> u8 {
        tokio::select! {
            _ = self.int.recv() => 130,
            _ = self.term.recv() => 143,
        }
    }

    #[cfg(windows)]
    async fn next(&mut self) -> u8 {
        tokio::select! {
            _ = self.ctrl_c.recv() => 130,
            _ = self.brk.recv() => 130,
            _ = self.close.recv() => 143,
            _ = self.shutdown.recv() => 143,
        }
    }
}

/// Close the session while still reading its events: the agent's last events (and so its exit)
/// can be held back by a full channel that nobody reads.
async fn close_draining(
    session: Session,
    rx: &mut mpsc::Receiver<Event>,
    p: &mut Printer,
    failed: &mut bool,
) -> Option<ExitInfo> {
    let mut close = Box::pin(session.close());
    let info = loop {
        tokio::select! {
            r = &mut close => break r.ok(),
            ev = rx.recv() => match ev {
                Some(ev) => {
                    if matches!(ev.body, Body::Error { retryable: false, .. }) { *failed = true; }
                    p.print(&ev);
                }
                None => break (&mut close).await.ok(),
            },
        }
    };
    while let Some(ev) = rx.recv().await {
        if matches!(
            ev.body,
            Body::Error {
                retryable: false,
                ..
            }
        ) {
            *failed = true;
        }
        p.print(&ev);
    }
    info
}

async fn open_or_report(
    planned: muster_drivers::launch::Planned,
    p: &mut Printer,
    rx_out: (mpsc::Sender<Event>, &mut mpsc::Receiver<Event>),
    sig: &mut Signals,
) -> Result<std::result::Result<Session, u8>> {
    let opts = SessionOpts {
        home: record::home(),
        snapshots: true,
    };
    let (out_tx, rx) = rx_out;
    tokio::select! {
        r = Session::open(planned, opts, out_tx) => match r {
            Ok(s) => Ok(Ok(s)),
            Err(e) => {
                // A failed start has already put its Error event on the channel.
                while let Ok(ev) = rx.try_recv() { p.print(&ev); }
                summary(p, &None);
                Err(e)
            }
        },
        code = sig.next() => Ok(Err(code)),
    }
}

/// `muster run`: one turn.
pub fn run(reg: &Registry, a: &HostArgs, prompt: &str) -> Result<ExitCode> {
    let planned = plan_for(reg, a)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let out = rt.block_on(async {
        let mut p = Printer::new(a.json);
        let mut sig = Signals::new()?;
        let (out_tx, mut rx) = mpsc::channel::<Event>(1024);
        let mut session = match open_or_report(planned, &mut p, (out_tx, &mut rx), &mut sig).await?
        {
            Ok(s) => s,
            Err(code) => return Ok(ExitCode::from(code)),
        };
        p.begin();
        session.prompt(prompt).await?;
        let (cmd_tx, mut cmd_rx) = mpsc::channel(16);
        if a.ask {
            spawn_stdin(cmd_tx);
        }
        let mut tick = live_ticker();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(a.timeout);
        let (mut turn_end, mut failed, mut exited) = (false, false, false);
        let mut interrupted = None;
        loop {
            tokio::select! {
                ev = rx.recv() => match ev {
                    Some(ev) => {
                        p.print(&ev);
                        match &ev.body {
                            Body::TurnEnd { stop_reason, .. } => {
                                turn_end = true;
                                if stop_reason == "error" { failed = true; }
                                break;
                            }
                            // Fatal: the agent is gone or broken. (A retryable error is followed
                            // by the turn end, or by the agent's exit.)
                            Body::Error { retryable: false, .. } => { failed = true; break; }
                            Body::Exited { .. } => { exited = true; break; }
                            _ => {}
                        }
                    }
                    None => break,
                },
                c = cmd_rx.recv(), if a.ask => match c {
                    Some(Command::Prompt { .. }) | Some(Command::Steer { .. }) => {
                        eprintln!("muster: `muster run` is one turn; use `muster chat` for more");
                    }
                    Some(Command::Close) | None => { failed = true; break; }
                    Some(c) => { let _ = session.send(c).await; }
                },
                code = sig.next() => { interrupted = Some(code); break; }
                _ = tick.tick() => p.tick(),
                _ = tokio::time::sleep_until(deadline) => {
                    p.print(&Event::new(&session.session, 0, Body::Error {
                        kind: ErrorKind::Offline,
                        message: format!("no turn end after {} s", a.timeout),
                        retryable: false,
                    }));
                    let _ = session.send(Command::Cancel).await;
                    failed = true;
                    break;
                }
            }
        }
        let info = close_draining(session, &mut rx, &mut p, &mut failed).await;
        p.close();
        summary(&p, &info);
        if let Some(code) = interrupted {
            return Ok(ExitCode::from(code));
        }
        let ok = turn_end && !failed && !exited;
        Ok(if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        })
    });
    finish(rt, out)
}

/// `muster chat`: stdin JSON commands in, stdout JSON events out.
pub fn chat(reg: &Registry, a: &HostArgs) -> Result<ExitCode> {
    if !a.json {
        bail!("muster chat speaks JSON lines for now; pass --json");
    }
    let planned = plan_for(reg, a)?;
    let mut running = Running {
        agent: planned.spec.agent.clone(),
        build: planned.spec.build.clone(),
        cwd: planned.spec.cwd.clone(),
        session: planned.spec.session.clone(),
        route: planned.spec.route.clone(),
        auth: planned.auth,
        argv_override: a.test_argv.clone(),
    };
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let out = rt.block_on(async {
        let mut p = Printer::new(true);
        let mut sig = Signals::new()?;
        let (out_tx, mut rx) = mpsc::channel::<Event>(1024);
        let mut session = match open_or_report(planned, &mut p, (out_tx, &mut rx), &mut sig).await? {
            Ok(s) => s,
            Err(code) => return Ok(ExitCode::from(code)),
        };
        let (cmd_tx, mut cmd_rx) = mpsc::channel(16);
        spawn_stdin(cmd_tx);
        let mut tick = live_ticker();
        let mut failed = false;
        let mut interrupted = None;
        loop {
            tokio::select! {
                ev = rx.recv() => match ev {
                    Some(ev) => {
                        let done = matches!(ev.body, Body::Exited { .. });
                        if matches!(ev.body, Body::Error { retryable: false, .. }) { failed = true; }
                        p.print(&ev);
                        if done { break; }
                    }
                    None => break,
                },
                c = cmd_rx.recv() => match c {
                    Some(Command::Close) | None => break,
                    Some(Command::SetModel { model }) => {
                        // the API's switch: a refusal is an error event and the session goes on
                        if let Err(why) = switch_route(reg, &mut running, &mut session, &model).await {
                            p.print(&Event::new(&session.session, 0, Body::Error {
                                kind: ErrorKind::Agent,
                                message: why,
                                retryable: true,
                            }));
                        }
                    }
                    Some(c) => {
                        if matches!(c, Command::Prompt { .. }) {
                            p.begin();
                        }
                        if let Err(e) = session.send(c).await {
                            eprintln!("muster: {e:#}");
                            failed = true;
                            break;
                        }
                    }
                },
                code = sig.next() => { interrupted = Some(code); break; }
                _ = tick.tick() => p.tick(),
            }
        }
        let info = close_draining(session, &mut rx, &mut p, &mut failed).await;
        p.close();
        summary(&p, &info);
        if let Some(code) = interrupted {
            return Ok(ExitCode::from(code));
        }
        Ok(if failed { ExitCode::from(1) } else { ExitCode::SUCCESS })
    });
    finish(rt, out)
}

/// `set_model` in `muster chat`: move the session to another plan route of its agent and build
/// through the same checks as `POST /api/v1/sessions/{id}/model` (`muster_server::switch`), never
/// a raw model handed to the agent. `id` is a route id (see `muster routes`). Once the agent
/// confirms, the session's record follows (its own notice says so).
async fn switch_route(
    reg: &Registry,
    running: &mut Running,
    session: &mut Session,
    id: &str,
) -> std::result::Result<(), String> {
    // planning can read the gateway catalogue (a child process): off the async workers
    let checked =
        tokio::task::block_in_place(|| plan_switch(reg, running.clone(), id, routes::load_gateway))
            .map_err(|r| r.message().to_string())?;
    match checked {
        Switch::Same => Ok(()),
        Switch::To { value, to, .. } => {
            let route = to.route.clone();
            session
                .switch_model(value, to)
                .await
                .map_err(|e| sanitize::mask_trunc(&format!("{e:#}"), 200))?;
            running.route = Some(route);
            Ok(())
        }
    }
}

fn launch_rows() -> BTreeMap<String, Value> {
    let mut m = BTreeMap::new();
    for r in read_jsonl(&launches_path(&paths::muster_home())) {
        if let Some(s) = r["session"].as_str() {
            m.insert(s.to_string(), r);
        }
    }
    m
}

/// `muster sessions`. Each row carries `summary`: the session's `GET /api/v1/sessions` element.
pub fn sessions(json_out: bool) -> Result<ExitCode> {
    let home = paths::muster_home();
    let launches = launch_rows();
    let turns = read_jsonl(&turns_path(&home));
    let summaries = muster_server::report::session_summaries(&home);
    let mut list: Vec<Value> = Vec::new();
    for (sid, l) in &launches {
        let cwd = PathBuf::from(l["cwd"].as_str().unwrap_or("."));
        let refs: Vec<Value> = if snapshot::in_work_tree(&cwd) {
            snapshot::list(&cwd, Some(sid))
                .unwrap_or_default()
                .into_iter()
                .map(|r| json!({"label": r.label, "ref": r.ref_name, "commit": r.commit}))
                .collect()
        } else {
            vec![]
        };
        let t: Vec<Value> = turns
            .iter()
            .filter(|t| t["session"] == json!(sid))
            .cloned()
            .collect();
        list.push(json!({
            "session": sid, "agent": l["agent"], "build": l["build"], "route": l["route"],
            "billing": l["billing"], "cwd": l["cwd"], "start": l["start"], "end": l["end"],
            "exit": l["exit"], "agent_session_id": l["agent_session_id"],
            "turns": t, "snapshots": refs,
            "summary": summaries.get(sid),
        }));
    }
    list.sort_by(|a, b| a["start"].as_str().cmp(&b["start"].as_str()));
    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({"sessions": list}))?
        );
    } else if list.is_empty() {
        println!("no sessions recorded in {}", home.display());
    } else {
        for s in &list {
            let sum = &s["summary"];
            println!(
                "{}  {:6} {}  {}  {} turn(s), {} snapshot(s){}  {}",
                s["session"].as_str().unwrap_or(""),
                sum["status"].as_str().unwrap_or("-"),
                sum["label"].as_str().or(s["agent"].as_str()).unwrap_or(""),
                s["start"].as_str().unwrap_or(""),
                s["turns"].as_array().map(Vec::len).unwrap_or(0),
                s["snapshots"].as_array().map(Vec::len).unwrap_or(0),
                crate::report::cost_words(&sum["cost"])
                    .map(|c| format!(", {c}"))
                    .unwrap_or_default(),
                s["cwd"].as_str().unwrap_or("")
            );
            if let Some(t) = sum["title"].as_str() {
                println!("    {t}");
            }
            for r in s["snapshots"].as_array().into_iter().flatten() {
                println!("    {}", r["ref"].as_str().unwrap_or(""));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `muster undo <session> <turn>`
pub fn undo(
    session: &str,
    target: &str,
    force: bool,
    cwd: Option<PathBuf>,
    json_out: bool,
) -> Result<ExitCode> {
    let cwd = match cwd {
        Some(c) => c,
        None => launch_rows()
            .get(session)
            .and_then(|l| l["cwd"].as_str().map(PathBuf::from))
            .ok_or_else(|| {
                anyhow!(
                    "session {session} is not in {}; pass --cwd",
                    launches_path(&paths::muster_home()).display()
                )
            })?,
    };
    if !snapshot::in_work_tree(&cwd) {
        bail!("{} is not inside a git work tree", cwd.display());
    }
    let r = snapshot::undo(&cwd, session, target, force)?;
    if json_out {
        println!(
            "{}",
            json!({"session": session, "target": r.target, "restored": r.restored, "removed": r.removed,
                   "redo_with": format!("muster undo {session} {}", r.pre_undo_label), "pre_undo_ref": r.pre_undo})
        );
    } else {
        println!(
            "restored {} file(s), removed {}; to redo: muster undo {session} {}",
            r.restored, r.removed, r.pre_undo_label
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// The one session whose id is `q` or starts with `q` (launch rows and transcript folders).
pub(crate) fn resolve_session(home: &std::path::Path, q: &str) -> Result<String> {
    let q = q.trim().to_lowercase();
    if q.is_empty() || !q.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-') {
        bail!("`{q}` is not a session id or a prefix of one (see `muster sessions`)");
    }
    let mut ids: Vec<String> = read_jsonl(&launches_path(home))
        .iter()
        .filter_map(|r| r["session"].as_str().map(str::to_string))
        .collect();
    if let Ok(rd) = std::fs::read_dir(home.join("sessions")) {
        ids.extend(
            rd.filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|n| transcript::is_session_id(n)),
        );
    }
    ids.sort();
    ids.dedup();
    let hits: Vec<&String> = ids.iter().filter(|i| i.starts_with(&q)).collect();
    match hits.as_slice() {
        [one] => Ok((*one).clone()),
        [] => bail!("no session matches `{q}` (see `muster sessions`)"),
        many => bail!(
            "`{q}` matches {} sessions ({}, ...); give more of the id",
            many.len(),
            many.iter()
                .take(3)
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn stored_events(home: &std::path::Path, id: &str) -> Option<Vec<Value>> {
    let mut all = Vec::new();
    let mut since = 0;
    loop {
        let p = transcript::read(home, id, since, 5000)?;
        if p.events.is_empty() {
            return Some(all);
        }
        since = p.next;
        all.extend(p.events);
    }
}

fn short_tokens(n: Option<u64>) -> String {
    match n {
        None => "-".into(),
        Some(n) if n >= 10_000 => format!("{}k", n / 1000),
        Some(n) if n >= 1000 => format!("{:.1}k", n as f64 / 1000.0),
        Some(n) => n.to_string(),
    }
}

fn usd(c: f64, exact: bool) -> String {
    let s = if c < 0.01 {
        format!("${c:.3}")
    } else {
        format!("${c:.2}")
    };
    if exact {
        s
    } else {
        format!("~{s}")
    }
}

/// `muster sessions show <id-or-prefix> [--json]`: the stored transcript of one session.
pub fn show(query: &str, json_out: bool) -> Result<ExitCode> {
    let home = paths::muster_home();
    let id = resolve_session(&home, query)?;
    let Some(events) = stored_events(&home, &id) else {
        eprintln!(
            "muster: no transcript was recorded for session {id} (it ran before Muster kept transcripts)"
        );
        return Ok(ExitCode::from(1));
    };
    if json_out {
        for e in &events {
            println!("{e}");
        }
        return Ok(ExitCode::SUCCESS);
    }
    let launch = launch_rows().remove(&id).unwrap_or(Value::Null);
    let turns: Vec<Value> = read_jsonl(&turns_path(&home))
        .into_iter()
        .filter(|t| t["session"] == json!(id))
        .collect();
    let metered = launch["billing"] == json!("metered");
    print!(
        "{}",
        render_transcript(&id, &launch, &events, &turns, metered)
    );
    Ok(ExitCode::SUCCESS)
}

fn one_line(s: &str, n: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    sanitize::clean_trunc(&one, n)
}

fn render_transcript(
    id: &str,
    launch: &Value,
    events: &[Value],
    turns: &[Value],
    metered: bool,
) -> String {
    use std::fmt::Write as _;
    let mut o = String::new();
    let agent = launch["agent"].as_str().unwrap_or("agent");
    let route = launch["route"].as_str().unwrap_or("default");
    let _ = writeln!(o, "session {id}");
    let _ = writeln!(
        o,
        "{agent} · {route} · {} · started {} · {}",
        launch["billing"].as_str().unwrap_or("-"),
        launch["start"].as_str().unwrap_or("-"),
        match launch["end"].as_str() {
            Some(e) => format!("ended {e}"),
            None => "no end recorded".into(),
        }
    );
    if let Some(c) = launch["cwd"].as_str() {
        let _ = writeln!(o, "in {c}");
    }
    let mut text = String::new();
    // Turns are counted the way the web UI counts them (`web/src/state/events.ts`): the first
    // prompt, chunk or tool call after a turn end opens the next turn. A steer is a new turn only
    // when none is open (an idle steer, or a queued steer on an agent without native steering,
    // which starts after the previous turn ended); a steer during a turn stays in it.
    let mut turn = 0usize;
    let mut open = false;
    let mut calls: BTreeMap<String, String> = BTreeMap::new();
    let flush = |o: &mut String, text: &mut String| {
        if !text.trim().is_empty() {
            let _ = writeln!(o, "\n{agent}:");
            for l in text.trim().lines() {
                let _ = writeln!(o, "  {l}");
            }
        }
        text.clear();
    };
    for e in events {
        let kind = e["type"].as_str().unwrap_or("");
        if kind != "chunk" && kind != "usage" && kind != "rate_limit" && kind != "message_end" {
            flush(&mut o, &mut text);
        }
        match kind {
            "user_prompt" => {
                if !open {
                    turn += 1;
                    open = true;
                    let _ = writeln!(o, "\n== turn {turn:02} ==");
                }
                let who = match (e["steer"] == json!(true), e["queued"] == json!(true)) {
                    (true, true) => "you (steer, queued for this turn)",
                    (true, false) => "you (steer)",
                    _ => "you",
                };
                let _ = writeln!(o, "{who}: {}", e["text"].as_str().unwrap_or(""));
            }
            "chunk" if e["role"] == json!("agent") => {
                if !open {
                    turn += 1;
                    open = true;
                    let _ = writeln!(o, "\n== turn {turn:02} ==");
                }
                text.push_str(e["text"].as_str().unwrap_or(""));
            }
            "tool_call" => {
                if !open {
                    turn += 1;
                    open = true;
                    let _ = writeln!(o, "\n== turn {turn:02} ==");
                }
                let title = one_line(e["title"].as_str().unwrap_or(""), 110);
                let _ = writeln!(o, "  [{}] {title}", e["kind"].as_str().unwrap_or("tool"));
                if let Some(id) = e["id"].as_str() {
                    calls.insert(id.to_string(), title);
                }
            }
            "tool_update" => {
                let st = e["status"].as_str().unwrap_or("");
                if st == "ok" || st == "failed" {
                    let mut line = format!("      -> {st}");
                    if let Some(d) = e["diff"]["path"].as_str() {
                        let _ = write!(line, " (edited {d})");
                    } else if let Some(out) =
                        e["output_delta"].as_str().filter(|s| !s.trim().is_empty())
                    {
                        let _ = write!(line, ": {}", one_line(out, 90));
                    }
                    let _ = writeln!(o, "{line}");
                }
            }
            "turn_end" => {
                let _ = write!(
                    o,
                    "-- turn {turn:02} ended ({})",
                    e["stop_reason"].as_str().unwrap_or("-")
                );
                if let Some(t) = turns.get(turn.saturating_sub(1)) {
                    let _ = write!(
                        o,
                        " · in {} out {}",
                        short_tokens(t["input"].as_u64()),
                        short_tokens(t["output"].as_u64())
                    );
                    if let Some(c) = t["cost_usd"].as_f64() {
                        let _ = write!(o, " · {}", usd(c, metered && t["est"] != json!(true)));
                    }
                }
                let _ = writeln!(o);
                open = false;
            }
            "error" => {
                let _ = writeln!(o, "error: {}", e["message"].as_str().unwrap_or(""));
            }
            "log_gap" => {
                let _ = writeln!(o, "(transcript gap: {} events unavailable)", e["dropped"]);
            }
            "recording_issue" | "notice" => {
                let _ = writeln!(o, "notice: {}", e["message"].as_str().unwrap_or(""));
            }
            "exited" => {
                let _ = writeln!(o, "the agent exited");
            }
            "log_truncated" => {
                let _ = writeln!(o, "(the transcript stops here: its size cap was reached)");
            }
            _ => {}
        }
    }
    flush(&mut o, &mut text);
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(text: &str, steer: bool) -> Value {
        json!({"type": "user_prompt", "text": text, "steer": steer})
    }
    fn chunk(text: &str) -> Value {
        json!({"type": "chunk", "role": "agent", "text": text})
    }
    fn end() -> Value {
        json!({"type": "turn_end", "stop_reason": "end_turn", "duration_ms": 5})
    }
    fn rows() -> Vec<Value> {
        vec![
            json!({"input": 100, "output": 10, "cost_usd": 0.5}),
            json!({"input": 999, "output": 99, "cost_usd": 0.7}),
        ]
    }
    fn show(events: &[Value]) -> String {
        render_transcript("s", &Value::Null, events, &rows(), true)
    }

    #[test]
    fn a_steer_on_an_idle_session_is_a_new_turn_with_its_own_usage() {
        let t = show(&[
            prompt("one", false),
            chunk("a"),
            end(),
            prompt("then this", true),
            chunk("b"),
            end(),
        ]);
        assert!(
            t.contains("== turn 01 ==") && t.contains("== turn 02 =="),
            "{t}"
        );
        let ends: Vec<&str> = t.lines().filter(|l| l.starts_with("-- turn")).collect();
        assert_eq!(ends.len(), 2, "{t}");
        assert!(ends[0].contains("in 100 out 10"), "{}", ends[0]);
        assert!(
            ends[1].starts_with("-- turn 02") && ends[1].contains("in 999 out 99"),
            "{}",
            ends[1]
        );
    }

    #[test]
    fn a_queued_steer_that_starts_after_the_turn_ended_is_a_new_turn() {
        // an agent without native steering: the steer waits, and its "You" line follows the end
        let t = show(&[
            prompt("one", false),
            chunk("a"),
            end(),
            prompt("steer after", true),
            end(),
        ]);
        assert!(t.contains("== turn 02 =="), "{t}");
        assert!(
            t.contains("-- turn 02 ended") && t.contains("in 999"),
            "{t}"
        );
    }

    #[test]
    fn a_steer_that_waited_for_the_turn_end_says_it_was_queued() {
        let mut later = prompt("later", true);
        later["queued"] = json!(true);
        let t = show(&[prompt("one", false), chunk("a"), end(), later, end()]);
        assert!(
            t.contains("you (steer, queued for this turn): later"),
            "{t}"
        );
    }

    #[test]
    fn a_native_steer_during_a_turn_stays_in_that_turn() {
        let t = show(&[
            prompt("one", false),
            prompt("nudge", true),
            chunk("a"),
            end(),
        ]);
        assert!(!t.contains("== turn 02 =="), "{t}");
        assert!(
            t.contains("you (steer): nudge") && t.contains("in 100 out 10"),
            "{t}"
        );
    }
}
