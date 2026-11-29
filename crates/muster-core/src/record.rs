//! What muster records, and nothing else: `launches.jsonl` and `turns.jsonl` under muster's home,
//! both 0600. No conversation text is stored here.

use crate::event::{Body, Event, UsageSource};
use crate::{paths, sanitize};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The turn ledger's row schema. Rows written before the product was renamed say `aura.turn.v1`,
/// `aura.turn.v2` and `aura.launch.v1`; no reader looks at the prefix, so both kinds read alike.
/// `muster.turn.v2` (this one) against `muster.turn.v1`: `input` is the
/// uncached input for every agent (a v1 row of Codex or grok counted the cache inside it), a count
/// the agent did not report is `null` (a v1 Codex row wrote 0 for it), and the row adds
/// `cache_write_1h` (the one-hour part of `cache_write`), `stop_reason` and `duration_ms` (the
/// `TurnEnd`'s). A reader tells the two apart by `schema`; v1 rows lack the added fields.
pub const TURN_SCHEMA: &str = "muster.turn.v2";
pub const LAUNCH_SCHEMA: &str = "muster.launch.v1";

pub fn launches_path(home: &Path) -> PathBuf {
    home.join("launches.jsonl")
}

pub fn turns_path(home: &Path) -> PathBuf {
    home.join("turns.jsonl")
}

pub fn now() -> String {
    crate::probe::now_rfc3339()
}

/// Append one JSON line. On Unix the directory is created 0700 and the file 0600 (and fixed to
/// 0600 if it already exists with wider bits); see `fsx` for Windows.
pub fn append_jsonl(path: &Path, row: &Value) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        if !dir.exists() {
            crate::fsx::create_private_dir_all(dir)?;
        }
    }
    let mut f = crate::fsx::private_open_options()
        .create(true)
        .append(true)
        .open(path)?;
    crate::fsx::ensure_private_file(&f)?;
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

/// Builds the `muster.turn.v1` row for each turn from the event stream.
///
/// A turn's row is held after its `TurnEnd` until the next event that is not a `Usage`,
/// `RateLimit` or `Notice` (or [`TurnRecorder::flush`]), because some agents (kimi) send their
/// `usage_update` just after the prompt result.
#[derive(Debug, Default)]
pub struct TurnRecorder {
    turn: u32,
    model_reported: Option<String>,
    usage: Option<Value>,
    held: Option<Value>,
    ended: u32,
}

fn merge_usage(cur: &mut Value, body: &Body) {
    let Body::Usage {
        input,
        output,
        thought,
        cache_read,
        cache_write,
        cache_write_1h,
        context_used,
        context_size,
        cost_usd,
        source,
        // one call's figures, not a turn's: the turn record keeps the turn's numbers only
        context_input: _,
        context_cache_read: _,
        context_cache_write: _,
        context_cache_write_1h: _,
    } = body
    else {
        return;
    };
    let o = cur.as_object_mut().expect("object");
    for (k, v) in [
        ("input", input),
        ("output", output),
        ("thought", thought),
        ("cache_read", cache_read),
        ("cache_write", cache_write),
        ("cache_write_1h", cache_write_1h),
        ("context_used", context_used),
        ("context_size", context_size),
    ] {
        if let Some(v) = v {
            o.insert(k.into(), json!(v));
        }
    }
    // a new write figure without its split: an older call's split does not describe it
    if cache_write.is_some() && cache_write_1h.is_none() {
        o.remove("cache_write_1h");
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

    /// The session now runs `model` (a confirmed model switch): the turns that end from here are
    /// recorded on it. A row already built (one held for late usage) keeps the model it ran.
    pub fn set_model(&mut self, model: &str) {
        self.model_reported = Some(model.to_string());
    }

    /// How many turns have ended (the number of the turn whose `TurnEnd` came last).
    pub fn ended(&self) -> u32 {
        self.ended
    }

    /// The row still waiting for late usage, if any.
    pub fn flush(&mut self) -> Option<Value> {
        self.held.take()
    }

    pub fn has_held(&self) -> bool {
        self.held.is_some()
    }

    /// Feed every event; the rows that are now final (to append) come back.
    pub fn feed(&mut self, e: &Event) -> Vec<Value> {
        let mut ready = Vec::new();
        if self.held.is_some() {
            match &e.body {
                Body::Usage { .. } => {
                    let mut row = self.held.take().expect("held");
                    merge_usage(&mut row, &e.body);
                    let est = row["source"] == json!("estimate");
                    row["est"] = json!(est);
                    self.held = Some(row);
                    return ready;
                }
                Body::RateLimit { .. } | Body::Notice { .. } => {}
                _ => ready.extend(self.held.take()),
            }
        }
        match &e.body {
            Body::SessionStarted {
                model_reported: Some(m),
                ..
            } => self.model_reported = Some(m.clone()),
            Body::Error {
                retryable: false, ..
            } => self.ended = (self.ended + 1).min(self.turn),
            Body::Usage { .. } => {
                let mut cur = self.usage.take().unwrap_or_else(|| json!({}));
                merge_usage(&mut cur, &e.body);
                self.usage = Some(cur);
            }
            Body::TurnEnd {
                stop_reason,
                duration_ms,
            } => {
                // With queued prompts `turn` runs ahead of the turn that just ended.
                self.ended = (self.ended + 1).min(self.turn.max(1));
                let u = self.usage.take().unwrap_or_else(|| json!({}));
                let get = |k: &str| u.get(k).cloned().unwrap_or(Value::Null);
                let source = u.get("source").cloned().unwrap_or(json!("none"));
                self.held = Some(json!({
                    "schema": TURN_SCHEMA, "ts": now(), "session": e.session, "turn": self.ended,
                    "model_reported": self.model_reported.as_deref().map(sanitize::clean),
                    "input": get("input"), "output": get("output"), "thought": get("thought"),
                    "cache_read": get("cache_read"), "cache_write": get("cache_write"),
                    "cache_write_1h": get("cache_write_1h"),
                    "context_used": get("context_used"), "context_size": get("context_size"),
                    "cost_usd": get("cost_usd"),
                    "est": source == json!("estimate"), "source": source,
                    "stop_reason": sanitize::clean(stop_reason), "duration_ms": duration_ms,
                }));
            }
            _ => {}
        }
        ready
    }
}

/// muster's state directory: `muster_home()`.
pub fn home() -> PathBuf {
    paths::muster_home()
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
                cache_write_1h: None,
                context_used: None,
                context_input: None,
                context_cache_read: None,
                context_cache_write: None,
                context_cache_write_1h: None,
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
    fn append_creates_the_directory_and_appends() {
        let d = tempfile::tempdir().unwrap();
        let p = launches_path(&d.path().join("home/deeper"));
        append_jsonl(&p, &json!({"a": 1})).unwrap();
        append_jsonl(&p, &json!({"a": 2})).unwrap();
        assert_eq!(read_jsonl(&p).len(), 2);
    }

    // Unix only by nature: Windows has no mode bits (see `fsx`).
    #[cfg(unix)]
    #[test]
    fn files_are_0600_and_the_dir_0700() {
        use std::os::unix::fs::PermissionsExt;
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

    #[cfg(unix)]
    #[test]
    fn a_wide_existing_file_is_tightened() {
        use std::os::unix::fs::PermissionsExt;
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
        assert!(r.feed(&usage(10, None)).is_empty());
        r.feed(&usage(11, None));
        assert!(r.feed(&end()).is_empty(), "the row is held for late usage");
        let row = r.flush().unwrap();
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
        r.feed(&end());
        let row = r.flush().unwrap();
        assert_eq!(
            (row["turn"].clone(), row["cost_usd"].clone()),
            (json!(2), json!(0.25))
        );
    }

    #[test]
    fn a_turn_without_usage_still_gets_a_row_marked_none() {
        let mut r = TurnRecorder::default();
        r.begin_turn();
        r.feed(&end());
        let row = r.flush().unwrap();
        assert_eq!(row["source"], "none");
        assert_eq!(row["input"], Value::Null);
    }

    #[test]
    fn usage_arriving_after_the_turn_end_lands_in_that_turns_row() {
        let mut r = TurnRecorder::default();
        r.begin_turn();
        r.feed(&end());
        assert!(r.has_held());
        assert!(r.feed(&usage(77, Some(0.5))).is_empty());
        let next = Event::new(
            "s",
            12,
            Body::Chunk {
                role: crate::event::Role::Agent,
                text: "x".into(),
            },
        );
        let rows = r.feed(&next);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0]["input"].clone(), rows[0]["cost_usd"].clone()),
            (json!(77), json!(0.5))
        );
        assert!(!r.has_held());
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

    #[test]
    fn the_row_keeps_the_turn_ends_stop_reason_duration_and_one_hour_writes() {
        let mut r = TurnRecorder::default();
        r.begin_turn();
        r.feed(&Event::new(
            "s",
            1,
            Body::Usage {
                input: Some(4),
                output: Some(561),
                thought: None,
                cache_read: Some(186_862),
                cache_write: Some(705),
                cache_write_1h: Some(705),
                context_used: None,
                context_input: None,
                context_cache_read: None,
                context_cache_write: None,
                context_cache_write_1h: None,
                context_size: None,
                cost_usd: Some(0.0458104),
                source: UsageSource::Stream,
            },
        ));
        r.feed(&Event::new(
            "s",
            2,
            Body::TurnEnd {
                stop_reason: "max_tokens".into(),
                duration_ms: 42,
            },
        ));
        let row = r.flush().unwrap();
        assert_eq!(row["schema"], "muster.turn.v2");
        assert_eq!(
            (row["stop_reason"].clone(), row["duration_ms"].clone()),
            (json!("max_tokens"), json!(42))
        );
        assert_eq!(
            (row["cache_write"].clone(), row["cache_write_1h"].clone()),
            (json!(705), json!(705))
        );
    }

    /// The turn's writes come with their own split or none: a call's split never describes the
    /// turn's sum that follows it.
    #[test]
    fn a_stale_split_never_describes_a_later_write_figure() {
        let u = |w: u64, h: Option<u64>| {
            Event::new(
                "s",
                1,
                Body::Usage {
                    input: Some(1),
                    output: Some(1),
                    thought: None,
                    cache_read: None,
                    cache_write: Some(w),
                    cache_write_1h: h,
                    context_used: None,
                    context_input: None,
                    context_cache_read: None,
                    context_cache_write: None,
                    context_cache_write_1h: None,
                    context_size: None,
                    cost_usd: None,
                    source: UsageSource::Stream,
                },
            )
        };
        let mut r = TurnRecorder::default();
        r.begin_turn();
        r.feed(&u(705, Some(705)));
        r.feed(&u(37_644, None));
        r.feed(&end());
        let row = r.flush().unwrap();
        assert_eq!(
            (row["cache_write"].clone(), row["cache_write_1h"].clone()),
            (json!(37_644), Value::Null)
        );
    }

    /// A count the agent does not report (Codex's cache writes) is `null` in the row, never 0.
    #[test]
    fn an_unreported_count_is_null_in_the_row() {
        let mut r = TurnRecorder::default();
        r.begin_turn();
        r.feed(&usage(36_258, None));
        r.feed(&end());
        let row = r.flush().unwrap();
        assert_eq!(row["input"], 36_258);
        assert_eq!(row["cache_write"], Value::Null);
        assert_eq!(row["cache_write_1h"], Value::Null);
        assert_eq!(row["stop_reason"], "end_turn");
        assert_eq!(row["duration_ms"], 3);
    }
}
