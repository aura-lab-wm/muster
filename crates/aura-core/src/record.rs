//! What aura records, and nothing else: `launches.jsonl` and `turns.jsonl` under aura's home,
//! both 0600. No conversation text is stored here.

use crate::event::{Body, Event, UsageSource};
use crate::{paths, sanitize};
use serde_json::{json, Value};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub const TURN_SCHEMA: &str = "aura.turn.v1";
pub const LAUNCH_SCHEMA: &str = "aura.launch.v1";

pub fn launches_path(home: &Path) -> PathBuf {
    home.join("launches.jsonl")
}

pub fn turns_path(home: &Path) -> PathBuf {
    home.join("turns.jsonl")
}

pub fn now() -> String {
    crate::probe::now_rfc3339()
}

/// Append one JSON line. The directory is created 0700 and the file 0600 (and fixed to 0600
/// if it already exists with wider bits).
pub fn append_jsonl(path: &Path, row: &Value) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.exists() {
            let mut b = std::fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
            b.recursive(true).create(dir)?;
        }
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    if f.metadata()?.permissions().mode() & 0o077 != 0 {
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    let mut line = serde_json::to_string(row).unwrap_or_else(|_| "{}".into());
    line.push('\n');
    f.write_all(line.as_bytes())
}

/// Every row of a JSONL file; unreadable or non-JSON lines are skipped.
pub fn read_jsonl(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// What `launches.jsonl` holds per start. `phase` is "start" (written when the child is up) or
/// "end" (written when it is reaped); both rows carry every field known at that point, so the
/// last row for a session is the whole record.
#[derive(Debug, Clone)]
pub struct Launch {
    pub session: String,
    pub agent: String,
    pub build: String,
    pub version: Option<String>,
    pub route: Option<String>,
    pub billing: String,
    pub cwd: String,
    pub pid: Option<u32>,
    pub start: String,
    pub end: Option<String>,
    pub exit: Option<Value>,
    pub agent_session_id: Option<String>,
}

impl Launch {
    pub fn row(&self, phase: &str) -> Value {
        json!({
            "schema": LAUNCH_SCHEMA, "phase": phase, "session": self.session, "agent": self.agent,
            "build": self.build, "version": self.version, "route": self.route,
            "billing": self.billing, "cwd": self.cwd, "pid": self.pid, "start": self.start,
            "end": self.end, "exit": self.exit, "agent_session_id": self.agent_session_id,
        })
    }
}

/// Builds the `aura.turn.v1` row for each turn from the event stream.
#[derive(Debug, Default)]
pub struct TurnRecorder {
    turn: u32,
    model_reported: Option<String>,
    usage: Option<Value>,
}

impl TurnRecorder {
    /// A prompt was sent: the next `TurnEnd` closes this turn.
    pub fn begin_turn(&mut self) -> u32 {
        self.turn += 1;
        self.usage = None;
        self.turn
    }

    pub fn turn(&self) -> u32 {
        self.turn
    }

    /// Feed every event; a `TurnEnd` returns the row to append.
    pub fn feed(&mut self, e: &Event) -> Option<Value> {
        match &e.body {
            Body::SessionStarted { model_reported, .. } => {
                if model_reported.is_some() {
                    self.model_reported = model_reported.clone();
                }
                None
            }
            Body::Usage {
                input,
                output,
                thought,
                cache_read,
                cache_write,
                context_used,
                context_size,
                cost_usd,
                source,
            } => {
                // Usage events are running totals for the turn; fields a later event does not
                // know keep the value an earlier one gave.
                let mut cur = self.usage.take().unwrap_or_else(|| json!({}));
                let o = cur.as_object_mut().expect("object");
                for (k, v) in [
                    ("input", input),
                    ("output", output),
                    ("thought", thought),
                    ("cache_read", cache_read),
                    ("cache_write", cache_write),
                    ("context_used", context_used),
                    ("context_size", context_size),
                ] {
                    if let Some(v) = v {
                        o.insert(k.into(), json!(v));
                    }
                }
                if let Some(c) = cost_usd {
                    o.insert("cost_usd".into(), json!(c));
                }
                o.insert(
                    "source".into(),
                    json!(match source {
                        UsageSource::Stream => "stream",
                        UsageSource::Estimate => "estimate",
                    }),
                );
                self.usage = Some(cur);
                None
            }
            Body::TurnEnd { .. } => {
                let u = self.usage.take().unwrap_or_else(|| json!({}));
                let get = |k: &str| u.get(k).cloned().unwrap_or(Value::Null);
                let source = u.get("source").cloned().unwrap_or(json!("none"));
                Some(json!({
                    "schema": TURN_SCHEMA, "ts": now(), "session": e.session, "turn": self.turn,
                    "model_reported": self.model_reported.as_deref().map(sanitize::clean),
                    "input": get("input"), "output": get("output"), "thought": get("thought"),
                    "cache_read": get("cache_read"), "cache_write": get("cache_write"),
                    "context_used": get("context_used"), "context_size": get("context_size"),
                    "cost_usd": get("cost_usd"),
                    "est": source == json!("estimate"), "source": source,
                }))
            }
            _ => None,
        }
    }
}

/// aura's state directory: `aura_home()`.
pub fn home() -> PathBuf {
    paths::aura_home()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Body, Event};

    fn usage(input: u64, cost: Option<f64>) -> Event {
        Event::new(
            "s",
            1,
            Body::Usage {
                input: Some(input),
                output: Some(2),
                thought: None,
                cache_read: Some(5),
                cache_write: None,
                context_used: None,
                context_size: Some(1000),
                cost_usd: cost,
                source: UsageSource::Stream,
            },
        )
    }

    fn end() -> Event {
        Event::new(
            "s",
            9,
            Body::TurnEnd {
                stop_reason: "end_turn".into(),
                duration_ms: 3,
            },
        )
    }

    #[test]
    fn files_are_0600_and_the_dir_0700() {
        let d = tempfile::tempdir().unwrap();
        let p = launches_path(&d.path().join("home"));
        append_jsonl(&p, &json!({"a": 1})).unwrap();
        append_jsonl(&p, &json!({"a": 2})).unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(p.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(read_jsonl(&p).len(), 2);
    }

    #[test]
    fn a_wide_existing_file_is_tightened() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("t.jsonl");
        std::fs::write(&p, "").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        append_jsonl(&p, &json!({})).unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn turn_row_takes_the_last_usage_and_omits_cost_unless_reported() {
        let mut r = TurnRecorder::default();
        r.feed(&Event::new(
            "s",
            0,
            Body::SessionStarted {
                agent: "a".into(),
                build: "b".into(),
                route: None,
                model_reported: Some("m-1".into()),
                agent_session_id: None,
                capabilities: json!({}),
            },
        ));
        r.begin_turn();
        assert!(r.feed(&usage(10, None)).is_none());
        r.feed(&usage(11, None));
        let row = r.feed(&end()).unwrap();
        assert_eq!(row["schema"], TURN_SCHEMA);
        assert_eq!(
            (row["turn"].clone(), row["input"].clone()),
            (json!(1), json!(11))
        );
        assert_eq!(row["model_reported"], "m-1");
        assert_eq!(row["cost_usd"], Value::Null);
        assert_eq!(row["est"], false);
        assert_eq!(row["thought"], Value::Null);
        r.begin_turn();
        r.feed(&usage(20, Some(0.25)));
        let row = r.feed(&end()).unwrap();
        assert_eq!(
            (row["turn"].clone(), row["cost_usd"].clone()),
            (json!(2), json!(0.25))
        );
    }

    #[test]
    fn a_turn_without_usage_still_gets_a_row_marked_none() {
        let mut r = TurnRecorder::default();
        r.begin_turn();
        let row = r.feed(&end()).unwrap();
        assert_eq!(row["source"], "none");
        assert_eq!(row["input"], Value::Null);
    }

    #[test]
    fn launch_rows_carry_the_schema_and_phase() {
        let l = Launch {
            session: "s".into(),
            agent: "a".into(),
            build: "b".into(),
            version: Some("1".into()),
            route: None,
            billing: "plan".into(),
            cwd: "/x".into(),
            pid: Some(7),
            start: now(),
            end: None,
            exit: None,
            agent_session_id: None,
        };
        let r = l.row("start");
        assert_eq!(
            (r["schema"].clone(), r["phase"].clone()),
            (json!(LAUNCH_SCHEMA), json!("start"))
        );
        assert_eq!(r["pid"], 7);
    }
}
