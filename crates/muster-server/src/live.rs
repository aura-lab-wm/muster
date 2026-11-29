//! Live sessions: the driver session, its in-memory event log, and the summary the UI shows.

use crate::util::{now_rfc3339, now_secs};
use muster_core::event::{Body, Event, UsageSource};
use muster_drivers::session::Session;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;
use tokio::sync::watch;

/// How many events a live session keeps for replay.
pub const LOG_CAP: usize = 100_000;
/// ... and at most this many serialized bytes per session (oldest evicted first).
pub const LOG_BYTES: usize = 64 << 20;
/// Prompts that may wait behind a running turn.
pub const MAX_QUEUED: u32 = 32;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The billing class the UI shows. `raw` is what the manifest or the gateway catalogue says:
/// `plan` and `subscription` are the agent's own plan; `metered`, `unpriced` map to themselves;
/// the gateway's `cloud` (Ollama cloud: billed per token, rate not in the catalogue) is
/// `unpriced`, and only an explicit `free` is free; `local` is `gpu` when the model
/// runs on the rocco GPU group and `local` otherwise.
pub fn map_billing(raw: &str, group: Option<&str>) -> &'static str {
    match raw {
        "plan" | "subscription" | "default" => "plan",
        "metered" => "metered",
        "unpriced" => "unpriced",
        "free" => "free",
        "cloud" => "unpriced",
        "local" | "gpu" => {
            if raw == "gpu" || group.is_some_and(|g| g.eq_ignore_ascii_case("rocco")) {
                "gpu"
            } else {
                "local"
            }
        }
        _ => "unpriced",
    }
}

/// The gateway group a route id comes from, when the id says so (`claude-rocco-...`).
pub fn group_of_route_id(id: &str) -> Option<&str> {
    let rest = id.strip_prefix("claude-")?;
    let g = rest.split('-').next()?;
    ["nearai", "rocco", "mac", "mlx", "abliteration"]
        .contains(&g)
        .then_some(g)
}

pub struct Meta {
    pub id: String,
    pub agent: String,
    pub build: String,
    pub cwd: String,
    pub permission: String,
    pub started_at: String,
    pub native_steer: bool,
    pub opened: Instant,
    /// The account this session launched with, resolved ONCE when it started. Plan readings of the
    /// session belong to it; it is never looked up again, so signing in as someone else while the
    /// session runs does not change whose it is.
    pub launch: Option<muster_core::accounts::Launch>,
    /// The credential the session authenticates with, fixed for its life: a model switch is only
    /// allowed between routes that use the same one.
    pub auth: muster_core::accounts::AuthSource,
    /// The agent's documented compaction rule (its manifest), for the summary's `compact_at`.
    pub compaction: Option<(f64, Option<u64>)>,
}

/// The route a session runs now. A verified model switch replaces it; everything the UI shows
/// about the route (the summary, the readout, the money panel) reads it from here.
#[derive(Clone, Debug, PartialEq)]
pub struct Current {
    pub route: Option<String>,
    pub label: String,
    pub billing: &'static str,
}

impl Default for Current {
    fn default() -> Self {
        Current {
            route: None,
            label: String::new(),
            billing: "plan",
        }
    }
}

#[derive(Clone)]
pub struct TurnInfo {
    pub n: u32,
    pub title: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub usage: Value,
    pub cost_usd: Option<f64>,
    pub est: bool,
}

pub struct RateInfo {
    pub window: String,
    pub used_pct: f64,
    pub resets_at: Option<u64>,
    pub at_secs: u64,
}

pub const STARTING: u8 = 0;
pub const OPEN: u8 = 1;
pub const FAILED: u8 = 2;

pub struct LState {
    pub cur: Current,
    pub opened: u8,
    pub closed: bool,
    pub exited: bool,
    pub fatal: bool,
    pub recording_issues: BTreeMap<String, Option<u32>>,
    pub active: bool,
    pub queued: u32,
    pub seq: u64,
    pub log: VecDeque<Value>,
    /// What the events say about the context window, independent of the bounded log.
    pub(crate) ctx: crate::context::ContextAgg,
    log_sizes: VecDeque<usize>,
    log_bytes: usize,
    /// Open permission requests: `{id, tool, title, options}`.
    pub pending: Vec<Value>,
    /// Prompts accepted but not started yet: `(text, steer)`.
    waiting: VecDeque<(String, bool)>,
    pub context: Option<(Option<u64>, Option<u64>)>,
    pub turns: Vec<TurnInfo>,
    titles: VecDeque<String>,
    cur_start: String,
    cur_usage: Map<String, Value>,
    cur_cost: Option<f64>,
    cur_est: bool,
    pub rate: BTreeMap<String, RateInfo>,
    pub model_reported: Option<String>,
    /// The first prompt, one line (masked); the session's title in lists.
    pub first_title: Option<String>,
    /// When the session ended (closed, or the agent exited).
    pub ended_at: Option<String>,
}

impl Default for LState {
    fn default() -> Self {
        LState {
            cur: Current::default(),
            opened: STARTING,
            closed: false,
            exited: false,
            fatal: false,
            recording_issues: Default::default(),
            active: false,
            queued: 0,
            seq: 0,
            log: VecDeque::new(),
            ctx: Default::default(),
            log_sizes: VecDeque::new(),
            log_bytes: 0,
            pending: Vec::new(),
            waiting: VecDeque::new(),
            context: None,
            turns: Vec::new(),
            titles: VecDeque::new(),
            cur_start: now_rfc3339(),
            cur_usage: Map::new(),
            cur_cost: None,
            cur_est: false,
            rate: BTreeMap::new(),
            model_reported: None,
            first_title: None,
            ended_at: None,
        }
    }
}

/// A one-line title from prompt text: masked first (a credential cut by the truncation would
/// otherwise slip through), then collapsed and truncated.
fn clip(s: &str, n: usize) -> String {
    let masked = muster_core::sanitize::mask_secrets(&muster_core::sanitize::clean_text(s));
    let one: String = masked.split_whitespace().collect::<Vec<_>>().join(" ");
    muster_core::sanitize::clean_trunc(&one, n)
}

impl LState {
    pub fn status(&self) -> &'static str {
        if self.opened == STARTING {
            "starting"
        } else if self.opened == FAILED {
            "error"
        } else if self.closed {
            "done"
        } else if self.exited {
            if self.fatal {
                "error"
            } else {
                "exited"
            }
        } else if self.fatal {
            "error"
        } else if !self.pending.is_empty() {
            "waiting"
        } else if self.active {
            "streaming"
        } else {
            "idle"
        }
    }

    /// A prompt (or a steer on an idle session) was accepted. `started` = a turn began now.
    pub fn note_prompt(&mut self, text: &str, started: bool, steer: bool) {
        let title = clip(text, 120);
        if self.first_title.is_none() {
            self.first_title = Some(title.clone());
        }
        self.titles.push_back(title);
        if started {
            self.active = true;
            self.cur_start = now_rfc3339();
        } else {
            self.queued += 1;
            self.waiting.push_back((text.to_string(), steer));
        }
    }

    /// The session was closed from the UI or the API.
    pub fn mark_closed(&mut self) {
        self.closed = true;
        self.ended_at.get_or_insert_with(now_rfc3339);
    }

    pub fn has_pending(&self, id: &str) -> bool {
        self.pending.iter().any(|p| p["id"] == id)
    }

    /// Undo `note_prompt` after the session refused the prompt.
    pub fn revert_prompt(&mut self, started: bool) {
        self.titles.pop_back();
        if started {
            self.active = false;
        } else {
            self.queued = self.queued.saturating_sub(1);
            self.waiting.pop_back();
        }
    }

    pub fn note_cancel(&mut self) {
        self.queued = 0;
        self.waiting.clear();
        self.titles.truncate(usize::from(self.active));
    }

    /// Fold one event into the state; the returned entry is the log row (`seq` first).
    pub fn apply(&mut self, e: &Event) -> Value {
        // The number the session's stream gave the event (the one in `events.jsonl`); an event
        // that has none (a unit test) is numbered after the last.
        self.seq = if e.seq != 0 { e.seq } else { self.seq + 1 };
        let mut row = serde_json::to_value(e).unwrap_or_else(|_| json!({}));
        if let Some(o) = row.as_object_mut() {
            o.insert("seq".into(), json!(self.seq));
        }
        match &e.body {
            Body::SessionStarted { model_reported, .. } => {
                self.model_reported = model_reported.clone();
            }
            Body::PermissionRequest {
                id,
                tool,
                title,
                options,
            } => self
                .pending
                .push(json!({"id": id, "tool": tool, "title": title, "options": options})),
            Body::PermissionDecided { id, .. } => self.pending.retain(|p| p["id"] != id.as_str()),
            Body::Usage {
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
                // one call's figures: the turn's usage keeps the turn's (the series reads the row)
                context_input: _,
                context_cache_read: _,
                context_cache_write: _,
                context_cache_write_1h: _,
            } => {
                if context_used.is_some() || context_size.is_some() {
                    let (u0, s0) = self.context.unwrap_or((None, None));
                    self.context = Some((context_used.or(u0), context_size.or(s0)));
                }
                let trailing = !self.active && !self.turns.is_empty();
                let mut delta = Map::new();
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
                        delta.insert(k.into(), json!(v));
                    }
                }
                let est = matches!(source, UsageSource::Estimate);
                if trailing {
                    if let Some(t) = self.turns.last_mut() {
                        if let Some(o) = t.usage.as_object_mut() {
                            o.extend(delta);
                        }
                        if cost_usd.is_some() {
                            t.cost_usd = *cost_usd;
                        }
                        t.est |= est;
                    }
                } else {
                    self.cur_usage.extend(delta);
                    if cost_usd.is_some() {
                        self.cur_cost = *cost_usd;
                    }
                    self.cur_est |= est;
                }
            }
            Body::RateLimit {
                window,
                used_pct,
                resets_at,
            } => {
                self.rate.insert(
                    window.clone(),
                    RateInfo {
                        window: window.clone(),
                        used_pct: *used_pct,
                        resets_at: *resets_at,
                        at_secs: now_secs(),
                    },
                );
            }
            Body::TurnEnd { .. } => {
                let n = self.turns.len() as u32 + 1;
                let now = now_rfc3339();
                self.turns.push(TurnInfo {
                    n,
                    title: self.titles.pop_front().unwrap_or_default(),
                    started_at: std::mem::replace(&mut self.cur_start, now.clone()),
                    ended_at: Some(now),
                    usage: Value::Object(std::mem::take(&mut self.cur_usage)),
                    cost_usd: self.cur_cost.take(),
                    est: std::mem::take(&mut self.cur_est),
                });
                if self.queued > 0 {
                    self.queued -= 1;
                    self.active = true;
                    self.waiting.pop_front();
                } else {
                    self.active = false;
                }
            }
            Body::Error {
                retryable: false, ..
            } => self.fatal = true,
            Body::RecordingIssue { store, turn, .. } => {
                self.recording_issues.insert(store.clone(), *turn);
            }
            Body::Exited { .. } => {
                self.exited = true;
                self.ended_at.get_or_insert_with(now_rfc3339);
                self.active = false;
                self.queued = 0;
                self.waiting.clear();
                self.pending.clear();
            }
            _ => {}
        }
        let rev = self.ctx.rev();
        self.ctx.feed(&row);
        if self.ctx.rev() != rev {
            self.ctx.changed_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_millis() as u64);
        }
        row
    }

    pub fn push_log(&mut self, row: Value) {
        self.push_log_bounded(row, LOG_CAP, LOG_BYTES);
    }

    /// Keep the log under `max_count` rows and `max_bytes` serialized bytes, evicting the oldest
    /// (the newest row is always kept).
    pub fn push_log_bounded(&mut self, row: Value, max_count: usize, max_bytes: usize) {
        let size = row.to_string().len();
        self.log.push_back(row);
        self.log_sizes.push_back(size);
        self.log_bytes += size;
        while self.log.len() > 1 && (self.log.len() > max_count || self.log_bytes > max_bytes) {
            self.log.pop_front();
            self.log_bytes -= self.log_sizes.pop_front().unwrap_or(0);
        }
    }

    pub fn log_bytes(&self) -> usize {
        self.log_bytes
    }

    /// `(charged, est)` over finished turns and the turn in progress; `None` = no cost seen.
    pub fn cost(&self, billing: &str) -> Option<(f64, f64)> {
        let mut any = false;
        let (mut charged, mut est) = (0.0, 0.0);
        let rows = self
            .turns
            .iter()
            .map(|t| (t.cost_usd, t.est))
            .chain(std::iter::once((self.cur_cost, self.cur_est)));
        for (c, e) in rows {
            if let Some(c) = c {
                any = true;
                if billing == "metered" && !e {
                    charged += c;
                } else {
                    est += c;
                }
            }
        }
        any.then_some((charged, est))
    }
}

pub fn cost_json(c: Option<(f64, f64)>) -> Value {
    match c {
        Some((a, b)) => json!({"charged_usd": a, "est_usd": b}),
        None => Value::Null,
    }
}

/// `(live, needs_you)` over session states: a session is live until it is done, errored or
/// exited (the same three the web UI calls ended); it needs you while a permission request is
/// open. A needs-you session is also live.
pub fn tray_counts<'a>(states: impl IntoIterator<Item = &'a LState>) -> (usize, usize) {
    let mut live = 0;
    let mut needs = 0;
    for s in states {
        if matches!(s.status(), "done" | "error" | "exited") {
            continue;
        }
        live += 1;
        if !s.pending.is_empty() {
            needs += 1;
        }
    }
    (live, needs)
}

pub fn summary(m: &Meta, s: &LState) -> Value {
    json!({
        "id": m.id, "agent": m.agent, "build": m.build, "route": s.cur.route.as_deref().unwrap_or("default"), "label": s.cur.label,
        "billing": s.cur.billing, "status": s.status(), "needs_you": !s.pending.is_empty(),
        "context": s.context.map(|(u, z)| crate::compact::context_json(
            json!(u), json!(z),
            crate::compact::compact_at(m.compaction, s.ctx.reported(), z),
        )),
        "cost": cost_json(s.cost(s.cur.billing)),
        "started_at": m.started_at,
        // a message sent while a turn runs reaches it (Codex) or waits for the next turn
        "native_steer": m.native_steer,
        "turns": s.turns.len() + usize::from(s.active),
        "ended_at": s.ended_at, "cwd": m.cwd, "title": s.first_title,
        "recording_issues": s.recording_issues,
        "account": m.launch.as_ref().map(muster_core::accounts::Launch::to_json),
    })
}

pub fn turn_json(t: &TurnInfo, billing: &str) -> Value {
    let c = t.cost_usd.map(|c| {
        if billing == "metered" && !t.est {
            (c, 0.0)
        } else {
            (0.0, c)
        }
    });
    json!({"n": t.n, "title": t.title, "started_at": t.started_at, "ended_at": t.ended_at,
           "usage": t.usage, "cost": cost_json(c)})
}

pub fn detail(m: &Meta, s: &LState) -> Value {
    let mut v = summary(m, s);
    v["cwd"] = json!(m.cwd);
    v["permission"] = json!(m.permission);
    v["model_reported"] = json!(s.model_reported);
    v["queued"] = json!(s.queued);
    v["pending_permissions"] = json!(s.pending);
    v["turns"] = json!(s
        .turns
        .iter()
        .map(|t| turn_json(t, s.cur.billing))
        .collect::<Vec<_>>());
    v
}

pub struct Live {
    pub meta: Meta,
    pub state: Mutex<LState>,
    /// The driver session; `None` before the handshake ends and after `close`.
    pub session: tokio::sync::Mutex<Option<Session>>,
    pub ready: watch::Sender<u8>,
    /// Every close caller observes the same server-owned operation.
    pub finalization: std::sync::OnceLock<watch::Receiver<Option<Result<(), String>>>>,
    pub drained: watch::Sender<bool>,
    /// Claude's `projects[<folder>].disabledMcpServers` when the session opened (context v1):
    /// observed, or why it could not be (`None` until the read is done).
    pub start_key: Mutex<Option<Result<muster_core::ctxversion::FolderKey, String>>>,
    /// The config file the agent's child uses (Claude: see `ctxversion::claude_config_path`).
    pub claude_config: std::sync::OnceLock<std::path::PathBuf>,
    /// Whether context edits (and, when blocked, turns) may run: see [`EditGate`].
    pub edit_gate: Mutex<EditGate>,
    /// The conversation's size (Claude's `messages` tokens) before the last edit: a restarted
    /// agent must hold at least half of it.
    pub history: Mutex<Option<u64>>,
    /// An edit or a reconcile runs now (under the session lock): its record on disk is its own,
    /// not an unfinished change.
    pub applying: std::sync::atomic::AtomicBool,
}

/// Context edits of a live session.
pub enum EditGate {
    Ready,
    /// The agent was restarted with a version's settings and checked; the version is committed
    /// when Claude's first init names the conversation it resumed.
    Confirming(Box<Confirming>),
    /// The context is uncertain and the agent was killed (see `ctxedit::hard_stop`): edits and
    /// turns wait until it is reconciled. Why.
    Stopped(String),
}

pub struct Confirming {
    pub sid: String,
    pub version: muster_core::ctxversion::ContextVersion,
    pub stream: muster_drivers::session::Stream,
    /// The agent process generation that must confirm it.
    pub gen: u64,
    /// The session's agent state: an init counts only while `gen` is the running generation.
    pub agent: tokio::sync::watch::Receiver<muster_drivers::session::AgentState>,
    /// When the first turn after the restart reached the agent (the wait counts from there).
    pub prompt_at: Option<std::time::Instant>,
    /// The confirming init came and its commit runs (the gate stays "confirming" meanwhile, so
    /// nothing reads the commit's own record as an unfinished change).
    pub committing: bool,
}

impl Live {
    pub fn new(meta: Meta, cur: Current) -> Live {
        Live {
            meta,
            state: Mutex::new(LState {
                cur,
                ..LState::default()
            }),
            session: tokio::sync::Mutex::new(None),
            ready: watch::channel(STARTING).0,
            finalization: Default::default(),
            drained: watch::channel(false).0,
            start_key: Mutex::new(None),
            claude_config: std::sync::OnceLock::new(),
            edit_gate: Mutex::new(EditGate::Ready),
            history: Mutex::new(None),
            applying: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub fn summary(&self) -> Value {
        summary(&self.meta, &lock(&self.state))
    }

    /// Wait for the handshake to finish; `Err` carries the reason it did not open.
    pub async fn wait_open(&self) -> Result<(), &'static str> {
        let mut rx = self.ready.subscribe();
        loop {
            match *rx.borrow_and_update() {
                OPEN => return Ok(()),
                FAILED => return Err("the session failed to start"),
                _ => {}
            }
            if tokio::time::timeout(std::time::Duration::from_secs(60), rx.changed())
                .await
                .is_err()
            {
                return Err("the session is still starting");
            }
        }
    }
}

pub fn rate_json(s: &LState, provider: &str, now: u64) -> Vec<Value> {
    s.rate
        .values()
        .map(|r| {
            json!({"provider": provider, "window": window_label(&r.window), "used_pct": r.used_pct,
                   "resets_at": r.resets_at, "age_s": now.saturating_sub(r.at_secs),
                   "source": "rate_limit event"})
        })
        .collect()
}

/// The window names the UI matches on: a name with `5` for the five-hour window and `week` for
/// the weekly ones (`five_hour` -> `5-hour`, `seven_day_opus` -> `weekly opus`, `5h` -> `5-hour`).
pub fn window_label(raw: &str) -> String {
    let l = raw.to_lowercase().replace(['_', '-'], " ");
    let rest = |prefix: &[&str]| -> String {
        let mut w: Vec<&str> = l.split_whitespace().collect();
        w.retain(|x| !prefix.contains(x));
        w.join(" ")
    };
    let five = l.starts_with("five") || l.starts_with("5");
    let seven = l.starts_with("seven") || l.starts_with("7") || l.starts_with("week");
    let (base, extra) = if five {
        ("5-hour", rest(&["five", "5", "5h", "hour", "hours"]))
    } else if seven {
        (
            "weekly",
            rest(&["seven", "7", "7d", "day", "days", "week", "weekly"]),
        )
    } else {
        return raw.to_string();
    };
    if extra.is_empty() {
        base.to_string()
    } else {
        format!("{base} {extra}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prompt_title_is_masked_before_it_is_cut() {
        let mut s = LState::default();
        s.note_prompt(
            "sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123456789 and password=hunter2 please",
            true,
            false,
        );
        let t = s.titles.front().unwrap();
        assert!(!t.contains("abcdefghijkl") && !t.contains("hunter2"), "{t}");
        assert!(t.contains("please"));
        // a long prompt with the key near the cut: still masked
        let long = format!("{} password=SecretValue123", "word ".repeat(23));
        let t = clip(&long, 120);
        assert!(!t.contains("SecretValue"), "{t}");
    }

    #[test]
    fn the_event_log_is_bounded_by_count_and_by_bytes() {
        let row = |i: u64| json!({"seq": i, "type": "chunk", "text": "x".repeat(100)});
        let mut s = LState::default();
        for i in 0..50 {
            s.push_log_bounded(row(i), 10, usize::MAX);
        }
        assert_eq!(s.log.len(), 10);
        assert_eq!(s.log.front().unwrap()["seq"], 40);
        let one = row(49).to_string().len();
        let mut s = LState::default();
        for i in 0..50 {
            s.push_log_bounded(row(i), usize::MAX, one * 5 + 1);
        }
        assert_eq!(s.log.len(), 5);
        assert!(s.log_bytes() <= one * 5 + 1);
        assert_eq!(s.log.back().unwrap()["seq"], 49);
        // one row bigger than the whole budget is still kept (the newest always is)
        let mut s = LState::default();
        s.push_log_bounded(row(1), usize::MAX, 10);
        assert_eq!(s.log.len(), 1);
    }

    #[test]
    fn tray_counts_live_and_needs_you() {
        let open = || LState {
            opened: OPEN,
            ..LState::default()
        };
        let mut waiting = open();
        waiting.pending.push(json!({"id": "p1", "tool": "bash"}));
        let mut streaming = open();
        streaming.active = true;
        let idle = open();
        let starting = LState::default();
        let mut done = open();
        done.mark_closed();
        let mut exited = open();
        exited.exited = true;
        let mut errored = open();
        errored.fatal = true;
        // an ended session never counts, even with a stale open request
        let mut ended_waiting = open();
        ended_waiting.pending.push(json!({"id": "p2"}));
        ended_waiting.closed = true;
        assert_eq!(tray_counts([]), (0, 0));
        assert_eq!(
            tray_counts([&done, &exited, &errored, &ended_waiting]),
            (0, 0)
        );
        assert_eq!(tray_counts([&idle, &starting, &streaming]), (3, 0));
        assert_eq!(
            tray_counts([&waiting, &streaming, &done, &idle, &ended_waiting]),
            (3, 1)
        );
    }

    #[test]
    fn window_names_match_what_the_ui_looks_for() {
        assert_eq!(window_label("five_hour"), "5-hour");
        assert_eq!(window_label("seven_day"), "weekly");
        assert_eq!(window_label("seven_day_opus"), "weekly opus");
        assert_eq!(window_label("5h"), "5-hour");
        assert_eq!(window_label("weekly"), "weekly");
        assert_eq!(window_label("monthly"), "monthly");
    }
}
