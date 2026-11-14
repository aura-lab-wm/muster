//! `aura run`, `aura chat`, `aura undo`, `aura sessions`: the headless host over the drivers.

use anyhow::{anyhow, bail, Result};
use aura_core::event::{Body, ErrorKind, Event, Role};
use aura_core::record::{self, launches_path, read_jsonl, turns_path};
use aura_core::registry::Registry;
use aura_core::{paths, routes, sanitize, snapshot};
use aura_drivers::launch::{plan, PlanOpts};
use aura_drivers::session::{Session, SessionOpts};
use aura_drivers::{Command, ExitInfo};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;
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

fn plan_for(reg: &Registry, a: &HostArgs) -> Result<aura_drivers::launch::Planned> {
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
}

impl Printer {
    fn new(json: bool) -> Self {
        Printer {
            json,
            counts: BTreeMap::new(),
        }
    }

    fn print(&mut self, e: &Event) {
        let name = serde_json::to_value(e)
            .ok()
            .and_then(|v| v["type"].as_str().map(str::to_string))
            .unwrap_or_default();
        *self.counts.entry(name).or_insert(0) += 1;
        if self.json {
            let mut o = std::io::stdout().lock();
            let _ = writeln!(o, "{}", e.to_line());
            let _ = o.flush();
            return;
        }
        match &e.body {
            Body::Chunk {
                role: Role::Agent,
                text,
            } => {
                let mut o = std::io::stdout().lock();
                let _ = write!(o, "{text}");
                let _ = o.flush();
            }
            Body::MessageEnd { role: Role::Agent } => println!(),
            Body::Chunk {
                role: Role::Thought,
                text,
            } => eprint!("{text}"),
            Body::SessionStarted {
                agent,
                model_reported,
                ..
            } => eprintln!(
                "[session {} · {agent} · {}]",
                e.session,
                model_reported.as_deref().unwrap_or("model not reported")
            ),
            Body::ToolCall { title, .. } => eprintln!("[tool] {title}"),
            Body::PermissionRequest { id, title, .. } => eprintln!("[permission {id}] {title}"),
            Body::PermissionDecided { id, option, by } => {
                eprintln!("[permission {id}] {option:?} by {by:?}")
            }
            Body::Usage {
                input,
                output,
                cost_usd,
                ..
            } => {
                eprintln!("[usage] in {input:?} out {output:?} cost {cost_usd:?}")
            }
            Body::Error { kind, message, .. } => eprintln!("[error {kind:?}] {message}"),
            Body::Notice { level, message } => eprintln!("[{level}] {message}"),
            Body::TurnEnd {
                stop_reason,
                duration_ms,
            } => {
                eprintln!("[turn end: {stop_reason}, {duration_ms} ms]")
            }
            Body::Exited { code, signal } => eprintln!("[exited code {code:?} signal {signal:?}]"),
            _ => {}
        }
    }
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
                    "aura: ignoring a stdin line that is not a command: {}",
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
        "aura: summary {}",
        json!({"events": p.counts, "unmapped": exit.as_ref().map(|x| &x.unmapped),
               "exit": exit.as_ref().map(|x| json!({"code": x.code, "signal": x.signal, "killed": x.killed}))})
    );
}

/// A blocked read of stdin must not keep the process alive once the session is over.
fn finish<T>(rt: tokio::runtime::Runtime, out: T) -> T {
    rt.shutdown_timeout(Duration::from_millis(50));
    out
}

/// `aura run`: one turn.
pub fn run(reg: &Registry, a: &HostArgs, prompt: &str) -> Result<ExitCode> {
    let planned = plan_for(reg, a)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let out = rt.block_on(async {
        let opts = SessionOpts {
            home: record::home(),
            snapshots: true,
        };
        let mut p = Printer::new(a.json);
        let (out_tx, mut rx) = mpsc::channel::<Event>(1024);
        let mut session = match Session::open(planned, opts, out_tx).await {
            Ok(x) => x,
            Err(e) => {
                // A failed start has already put its Error event on the channel.
                while let Ok(ev) = rx.try_recv() {
                    p.print(&ev);
                }
                summary(&p, &None);
                return Err(e);
            }
        };
        session.prompt(prompt).await?;
        let (cmd_tx, mut cmd_rx) = mpsc::channel(16);
        if a.ask {
            spawn_stdin(cmd_tx);
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(a.timeout);
        let (mut turn_end, mut failed, mut exited) = (false, false, false);
        loop {
            tokio::select! {
                ev = rx.recv() => match ev {
                    Some(ev) => {
                        p.print(&ev);
                        match &ev.body {
                            Body::TurnEnd { .. } => { turn_end = true; break; }
                            Body::Error { retryable: false, .. } => { failed = true; break; }
                            Body::Exited { .. } => { exited = true; break; }
                            _ => {}
                        }
                    }
                    None => break,
                },
                c = cmd_rx.recv(), if a.ask => match c {
                    Some(Command::Prompt { .. }) | Some(Command::Steer { .. }) => {
                        eprintln!("aura: `aura run` is one turn; use `aura chat` for more");
                    }
                    Some(Command::Close) | None => { failed = true; break; }
                    Some(c) => { let _ = session.send(c).await; }
                },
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
        let info = session.close().await.ok();
        while let Ok(ev) = rx.try_recv() {
            if matches!(
                ev.body,
                Body::Error {
                    retryable: false,
                    ..
                }
            ) {
                failed = true;
            }
            p.print(&ev);
        }
        // `rx` ends when the forwarder does; pick up the trailing Exited.
        while let Some(ev) = rx.recv().await {
            p.print(&ev);
        }
        summary(&p, &info);
        let ok = turn_end && !failed && !exited;
        Ok(if ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        })
    });
    finish(rt, out)
}

/// `aura chat`: stdin JSON commands in, stdout JSON events out.
pub fn chat(reg: &Registry, a: &HostArgs) -> Result<ExitCode> {
    if !a.json {
        bail!("aura chat speaks JSON lines for now; pass --json");
    }
    let planned = plan_for(reg, a)?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let out = rt.block_on(async {
        let opts = SessionOpts {
            home: record::home(),
            snapshots: true,
        };
        let mut p = Printer::new(true);
        let (out_tx, mut rx) = mpsc::channel::<Event>(1024);
        let mut session = match Session::open(planned, opts, out_tx).await {
            Ok(x) => x,
            Err(e) => {
                while let Ok(ev) = rx.try_recv() {
                    p.print(&ev);
                }
                summary(&p, &None);
                return Err(e);
            }
        };
        let (cmd_tx, mut cmd_rx) = mpsc::channel(16);
        spawn_stdin(cmd_tx);
        let mut failed = false;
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
                    Some(c) => {
                        if let Err(e) = session.send(c).await {
                            eprintln!("aura: {e:#}");
                            failed = true;
                            break;
                        }
                    }
                },
            }
        }
        let info = session.close().await.ok();
        while let Some(ev) = rx.recv().await {
            p.print(&ev);
        }
        summary(&p, &info);
        Ok(if failed { ExitCode::from(1) } else { ExitCode::SUCCESS })
    });
    finish(rt, out)
}

fn launch_rows() -> BTreeMap<String, Value> {
    let mut m = BTreeMap::new();
    for r in read_jsonl(&launches_path(&paths::aura_home())) {
        if let Some(s) = r["session"].as_str() {
            m.insert(s.to_string(), r);
        }
    }
    m
}

/// `aura sessions`
pub fn sessions(json_out: bool) -> Result<ExitCode> {
    let home = paths::aura_home();
    let launches = launch_rows();
    let turns = read_jsonl(&turns_path(&home));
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
            println!(
                "{}  {:7} {}  {} turn(s), {} snapshot(s)  {}",
                s["session"].as_str().unwrap_or(""),
                s["agent"].as_str().unwrap_or(""),
                s["start"].as_str().unwrap_or(""),
                s["turns"].as_array().map(Vec::len).unwrap_or(0),
                s["snapshots"].as_array().map(Vec::len).unwrap_or(0),
                s["cwd"].as_str().unwrap_or("")
            );
            for r in s["snapshots"].as_array().into_iter().flatten() {
                println!("    {}", r["ref"].as_str().unwrap_or(""));
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `aura undo <session> <turn>`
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
                    launches_path(&paths::aura_home()).display()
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
                   "redo_with": format!("aura undo {session} {}", r.pre_undo_label), "pre_undo_ref": r.pre_undo})
        );
    } else {
        println!(
            "restored {} file(s), removed {}; to redo: aura undo {session} {}",
            r.restored, r.removed, r.pre_undo_label
        );
    }
    Ok(ExitCode::SUCCESS)
}
