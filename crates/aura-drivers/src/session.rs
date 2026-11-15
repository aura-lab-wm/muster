//! A running session: the driver plus everything aura records around it (the launch rows, the
//! `aura.turn.v1` row per turn, the work tree snapshot at each prompt and at each turn end).

use crate::launch::{model_matches, Planned};
use crate::{AnyDriver, Command, Driver, ExitInfo, SessionInfo};
use anyhow::Result;
use aura_core::event::{Body, ErrorKind, Event};
use aura_core::record::{self, Launch, TurnRecorder};
use aura_core::snapshot;
use aura_core::transcript::Transcript;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub struct SessionOpts {
    /// aura's state directory (`launches.jsonl`, `turns.jsonl`).
    pub home: PathBuf,
    /// Snapshot the work tree at each prompt and turn end (only inside a git work tree).
    pub snapshots: bool,
}

enum SCmd {
    Prompt(String, oneshot::Sender<Result<Option<u32>>>),
    Steer(String, oneshot::Sender<Result<Option<u32>>>),
    Other(Command, oneshot::Sender<Result<()>>),
    Close(oneshot::Sender<Result<ExitInfo>>),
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
    agent_sid: Arc<Mutex<Option<String>>>,
    transcript: Option<Transcript>,
    fwd: JoinHandle<()>,
    task: JoinHandle<()>,
}

/// Owns the driver. A prompt is sent (after its snapshot and its turn number) only when no turn
/// is running; anything sent meanwhile waits in `queue`, so each turn is numbered, snapshotted
/// and metered from the moment it really starts.
struct Runner {
    driver: AnyDriver,
    native_steer: bool,
    rec: Arc<Mutex<TurnRecorder>>,
    transcript: Option<Transcript>,
    snapshots: bool,
    cwd: PathBuf,
    session: String,
    out: mpsc::Sender<Event>,
    opened: Instant,
    active: bool,
    queue: VecDeque<(String, bool)>,
}

impl Runner {
    async fn notice(&self, level: &str, message: String) {
        let e = Event::new(
            &self.session,
            self.opened.elapsed().as_millis() as u64,
            Body::Notice {
                level: level.into(),
                message,
            },
        );
        let _ = self.out.send(e).await;
    }

    /// The transcript's "You" line (the web server shows the same line in its live log).
    fn note_prompt(&self, text: &str, steer: bool) {
        if let Some(t) = &self.transcript {
            t.append(&Event::new(
                &self.session,
                self.opened.elapsed().as_millis() as u64,
                Body::UserPrompt {
                    text: text.to_string(),
                    steer,
                },
            ));
        }
    }

    async fn start_turn(&mut self, text: &str, steer: bool) -> Result<u32> {
        let turn = self
            .rec
            .lock()
            .unwrap_or_else(|x| x.into_inner())
            .begin_turn();
        if self.snapshots {
            let (c, s) = (self.cwd.clone(), self.session.clone());
            let r = tokio::task::spawn_blocking(move || {
                if snapshot::in_work_tree(&c) {
                    snapshot::snapshot(&c, &s, &turn.to_string()).map(|_| ())
                } else {
                    Ok(())
                }
            })
            .await;
            if let Ok(Err(e)) = r {
                self.notice("warn", format!("snapshot failed: {e:#}")).await;
            }
        }
        self.active = true;
        self.note_prompt(text, steer);
        if let Err(e) = self
            .driver
            .send(Command::Prompt {
                text: text.to_string(),
            })
            .await
        {
            self.active = false;
            return Err(e);
        }
        Ok(turn)
    }

    async fn next_queued(&mut self) {
        if let Some((t, steer)) = self.queue.pop_front() {
            if let Err(e) = self.start_turn(&t, steer).await {
                self.notice("error", format!("could not start the queued prompt: {e:#}"))
                    .await;
            }
        }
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
                        let r = if self.active { self.queue.push_back((t, false)); Ok(None) }
                                else { self.start_turn(&t, false).await.map(Some) };
                        let _ = reply.send(r);
                    }
                    Some(SCmd::Steer(t, reply)) => {
                        let r = if !self.active { self.start_turn(&t, true).await.map(Some) }
                                else if self.native_steer {
                                    self.note_prompt(&t, true);
                                    self.driver.send(Command::Steer { text: t }).await.map(|_| None)
                                } else { self.queue.push_back((t, true)); Ok(None) };
                        let _ = reply.send(r);
                    }
                    Some(SCmd::Other(c, reply)) => {
                        if matches!(c, Command::Cancel) { self.queue.clear(); }
                        let _ = reply.send(self.driver.send(c).await);
                    }
                    Some(SCmd::Close(reply)) => {
                        let r = self.driver.close().await;
                        let _ = reply.send(r);
                        return;
                    }
                    None => { let _ = self.driver.close().await; return; }
                },
                note = note_rx.recv() => match note {
                    Some(Note::TurnEnd) => { self.active = false; self.next_queued().await; }
                    Some(Note::Exited) => { self.active = false; self.queue.clear(); }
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
        let spec = p.spec.clone();
        let (drv_tx, mut drv_rx) = mpsc::channel::<Event>(1024);
        let (note_tx, note_rx) = mpsc::unbounded_channel::<Note>();
        let rec = Arc::new(Mutex::new(TurnRecorder::default()));
        let agent_sid = Arc::new(Mutex::new(None));
        // Every session's events are kept (see `aura_core::transcript`), whoever started it.
        let transcript = Transcript::open(&o.home, &spec.session);

        let fwd = {
            let (rec, sid_slot, out) = (rec.clone(), agent_sid.clone(), out_tx.clone());
            let tr = transcript.clone();
            let (home, cwd, session) = (o.home.clone(), spec.cwd.clone(), spec.session.clone());
            let (expected, snaps) = (p.expected_model.clone(), o.snapshots);
            tokio::spawn(async move {
                let write_rows = |rows: Vec<serde_json::Value>| {
                    for r in rows {
                        let _ = record::append_jsonl(&record::turns_path(&home), &r);
                    }
                };
                loop {
                    // A held turn row waits briefly for usage that trails the turn end.
                    let held = rec.lock().unwrap_or_else(|x| x.into_inner()).has_held();
                    let e = if held {
                        match tokio::time::timeout(Duration::from_millis(250), drv_rx.recv()).await
                        {
                            Ok(e) => e,
                            Err(_) => {
                                let row = rec.lock().unwrap_or_else(|x| x.into_inner()).flush();
                                write_rows(row.into_iter().collect());
                                continue;
                            }
                        }
                    } else {
                        drv_rx.recv().await
                    };
                    let Some(e) = e else { break };
                    let mut extra: Vec<Event> = Vec::new();
                    if let Body::SessionStarted {
                        model_reported,
                        agent_session_id,
                        ..
                    } = &e.body
                    {
                        *sid_slot.lock().unwrap_or_else(|x| x.into_inner()) =
                            agent_session_id.clone();
                        if let Some(want) = &expected {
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
                    write_rows(rows);
                    // Before the turn-end note below, so a queued prompt's "You" line follows it.
                    if let Some(t) = &tr {
                        t.append(&e);
                        for x in &extra {
                            t.append(x);
                        }
                    }
                    if e.is_turn_end() {
                        if snaps {
                            let turn = rec.lock().unwrap_or_else(|x| x.into_inner()).ended();
                            let (c, s) = (cwd.clone(), session.clone());
                            let _ = tokio::task::spawn_blocking(move || {
                                if snapshot::in_work_tree(&c) {
                                    let _ = snapshot::snapshot(&c, &s, &format!("{turn}-end"));
                                }
                            })
                            .await;
                        }
                        let _ = note_tx.send(Note::TurnEnd);
                    } else if matches!(e.body, Body::Exited { .. }) {
                        let _ = note_tx.send(Note::Exited);
                    }
                    if out.send(e).await.is_err() {
                        break;
                    }
                    for x in extra {
                        let _ = out.send(x).await;
                    }
                }
                let row = rec.lock().unwrap_or_else(|x| x.into_inner()).flush();
                write_rows(row.into_iter().collect());
            })
        };

        let mut driver = AnyDriver::new(p.manifest.driver, drv_tx);
        let started = record::now();
        let info = match driver.start(&spec).await {
            Ok(i) => i,
            Err(e) => {
                let msg = aura_core::sanitize::clean_trunc(&format!("{e:#}"), 400);
                if e.downcast_ref::<crate::proto::SpawnError>().is_some() {
                    // No process ran and no event was produced: give the consumer one.
                    let _ = out_tx
                        .send(Event::new(
                            &spec.session,
                            0,
                            Body::Error {
                                kind: ErrorKind::Agent,
                                message: msg,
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
                        version: p.version.clone(),
                        route: spec.route.clone(),
                        billing: p.billing.clone(),
                        cwd: spec.cwd.to_string_lossy().into_owned(),
                        pid: Some(h.pid),
                        start: started,
                        end: Some(record::now()),
                        exit: Some(serde_json::json!({
                            "code": h.exit.code, "signal": h.exit.signal, "killed": h.exit.killed,
                            "error": aura_core::sanitize::mask_secrets(&msg),
                        })),
                        agent_session_id: None,
                    };
                    let _ = record::append_jsonl(&record::launches_path(&o.home), &l.row("end"));
                }
                drop(driver);
                let _ = fwd.await;
                if let Some(t) = transcript {
                    let _ = tokio::task::spawn_blocking(move || t.finish()).await;
                }
                return Err(e);
            }
        };

        let launch = Launch {
            session: spec.session.clone(),
            agent: spec.agent.clone(),
            build: spec.build.clone(),
            version: p.version.clone(),
            route: spec.route.clone(),
            billing: p.billing.clone(),
            cwd: spec.cwd.to_string_lossy().into_owned(),
            pid: info.pid,
            start: started,
            end: None,
            exit: None,
            agent_session_id: info.agent_session_id.clone(),
        };
        let _ = record::append_jsonl(&record::launches_path(&o.home), &launch.row("start"));

        let (cmd_tx, cmd_rx) = mpsc::channel(64);
        let runner = Runner {
            driver,
            native_steer: p.manifest.driver == aura_core::manifest::Driver::CodexAppServer,
            rec,
            transcript: transcript.clone(),
            snapshots: o.snapshots,
            cwd: spec.cwd.clone(),
            session: spec.session.clone(),
            out: out_tx,
            opened: Instant::now(),
            active: false,
            queue: VecDeque::new(),
        };
        let task = tokio::spawn(runner.run(cmd_rx, note_rx));
        Ok(Session {
            cmd_tx,
            info,
            session: spec.session.clone(),
            home: o.home,
            launch,
            agent_sid,
            transcript,
            fwd,
            task,
        })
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
        if let Some(t) = self.transcript {
            // Waits for the writer thread: the file is complete when `close` returns.
            let _ = tokio::task::spawn_blocking(move || t.finish()).await;
        }
        let mut l = self.launch;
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
        let _ = record::append_jsonl(&record::launches_path(&self.home), &l.row("end"));
        r
    }
}
