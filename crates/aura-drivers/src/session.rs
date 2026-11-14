//! A running session: the driver plus everything aura records around it (the launch rows, the
//! `aura.turn.v1` row per turn, the work tree snapshot at each prompt and at each turn end).

use crate::launch::{model_matches, Planned};
use crate::{AnyDriver, Command, Driver, ExitInfo, SessionInfo};
use anyhow::Result;
use aura_core::event::{Body, ErrorKind, Event};
use aura_core::record::{self, Launch, TurnRecorder};
use aura_core::snapshot;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[derive(Debug, Clone)]
pub struct SessionOpts {
    /// aura's state directory (`launches.jsonl`, `turns.jsonl`).
    pub home: PathBuf,
    /// Snapshot the work tree at each prompt and turn end (only inside a git work tree).
    pub snapshots: bool,
}

pub struct Session {
    driver: AnyDriver,
    pub info: SessionInfo,
    pub session: String,
    cwd: PathBuf,
    home: PathBuf,
    snapshots: bool,
    launch: Launch,
    rec: Arc<Mutex<TurnRecorder>>,
    agent_sid: Arc<Mutex<Option<String>>>,
    out: mpsc::Sender<Event>,
    opened: Instant,
    fwd: JoinHandle<()>,
}

impl Session {
    /// Spawn the agent and complete its handshake. Every event (including the handshake's, and
    /// the `Error` of a failed start) arrives on `out_tx`'s receiver, which the caller keeps.
    pub async fn open(p: Planned, o: SessionOpts, out_tx: mpsc::Sender<Event>) -> Result<Session> {
        let spec = p.spec.clone();
        let (drv_tx, mut drv_rx) = mpsc::channel::<Event>(1024);
        let rec = Arc::new(Mutex::new(TurnRecorder::default()));
        let agent_sid = Arc::new(Mutex::new(None));

        let fwd = {
            let (rec, sid_slot, out) = (rec.clone(), agent_sid.clone(), out_tx.clone());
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
                    if snaps && e.is_turn_end() {
                        let turn = rec.lock().unwrap_or_else(|x| x.into_inner()).ended();
                        let (c, s) = (cwd.clone(), session.clone());
                        let _ = tokio::task::spawn_blocking(move || {
                            if snapshot::in_work_tree(&c) {
                                let _ = snapshot::snapshot(&c, &s, &format!("{turn}-end"));
                            }
                        })
                        .await;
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
        let info = match driver.start(&spec).await {
            Ok(i) => i,
            Err(e) => {
                // A spawn failure produces no event of its own; give the consumer one.
                let msg = aura_core::sanitize::clean_trunc(&format!("{e:#}"), 400);
                if e.downcast_ref::<crate::proto::SpawnError>().is_some() {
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
                }
                drop(driver);
                let _ = fwd.await;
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
            start: record::now(),
            end: None,
            exit: None,
            agent_session_id: info.agent_session_id.clone(),
        };
        let _ = record::append_jsonl(&record::launches_path(&o.home), &launch.row("start"));
        Ok(Session {
            driver,
            info,
            session: spec.session.clone(),
            cwd: spec.cwd.clone(),
            home: o.home,
            snapshots: o.snapshots,
            launch,
            rec,
            agent_sid,
            out: out_tx,
            opened: Instant::now(),
            fwd,
        })
    }

    fn notice(&self, level: &str, message: String) {
        let e = Event::new(
            &self.session,
            self.opened.elapsed().as_millis() as u64,
            Body::Notice {
                level: level.into(),
                message,
            },
        );
        let _ = self.out.try_send(e);
    }

    /// Snapshot the work tree, count the turn, then send the prompt.
    pub async fn prompt(&mut self, text: &str) -> Result<u32> {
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
                self.notice("warn", format!("snapshot failed: {e:#}"));
            }
        }
        self.driver
            .send(Command::Prompt {
                text: text.to_string(),
            })
            .await?;
        Ok(turn)
    }

    pub async fn send(&mut self, cmd: Command) -> Result<()> {
        match cmd {
            Command::Prompt { text } => self.prompt(&text).await.map(|_| ()),
            other => self.driver.send(other).await,
        }
    }

    /// Close the child (graceful, then the process group), write the end launch row.
    pub async fn close(mut self) -> Result<ExitInfo> {
        let r = self.driver.close().await;
        drop(self.driver);
        let _ = self.fwd.await;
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
