//! Live sessions: the driver session, its in-memory event log, and the summary the UI shows.

use crate::util::{now_rfc3339, now_secs};
use aura_core::event::{Body, Event, UsageSource};
use aura_drivers::session::Session;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;
use tokio::sync::watch;

/// How many events a live session keeps for replay.
pub const LOG_CAP: usize = 100_000;

pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The billing class the UI shows. `raw` is what the manifest or the gateway catalogue says:
/// `plan` and `subscription` are the agent's own plan; `metered`, `unpriced` map to themselves;
/// the gateway's `cloud` (free-tier cloud models) is `free`; `local` is `gpu` when the model
/// runs on the rocco GPU group and `local` otherwise.
pub fn map_billing(raw: &str, group: Option<&str>) -> &'static str {
    match raw {
        "plan" | "subscription" | "default" => "plan",
        "metered" => "metered",
        "unpriced" => "unpriced",
        "cloud" | "free" => "free",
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
    pub route: Option<String>,
    pub label: String,
    pub billing: &'static str,
    pub cwd: String,
    pub permission: String,
    pub started_at: String,
    pub native_steer: bool,
    pub opened: Instant,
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
    pub opened: u8,
    pub closed: bool,
    pub exited: bool,
    pub fatal: bool,
    pub active: bool,
    pub queued: u32,
    pub seq: u64,
    pub log: VecDeque<Value>,
    /// Open permission requests: `{id, tool, title, options}`.
    pub pending: Vec<Value>,
    /// Prompts accepted but not started yet: `(text, steer)`.
    waiting: VecDeque<(String, bool)>,
    /// Set when a turn end started the next waiting prompt; the caller emits its `user_prompt`.
    pub started_next: Option<(String, bool)>,
    pub context: Option<(Option<u64>, Option<u64>)>,
    pub turns: Vec<TurnInfo>,
    titles: VecDeque<String>,
    cur_start: String,
    cur_usage: Map<String, Value>,
    cur_cost: Option<f64>,
    cur_est: bool,
    pub rate: BTreeMap<String, RateInfo>,
    pub model_reported: Option<String>,
}

impl Default for LState {
    fn default() -> Self {
        LState {
            opened: STARTING,
            closed: false,
            exited: false,
            fatal: false,
            active: false,
            queued: 0,
            seq: 0,
            log: VecDeque::new(),
            pending: Vec::new(),
            waiting: VecDeque::new(),
            started_next: None,
            context: None,
            turns: Vec::new(),
            titles: VecDeque::new(),
            cur_start: now_rfc3339(),
            cur_usage: Map::new(),
            cur_cost: None,
            cur_est: false,
            rate: BTreeMap::new(),
            model_reported: None,
        }
    }
}

fn clip(s: &str, n: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    aura_core::sanitize::clean_trunc(&one, n)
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
        self.titles.push_back(clip(text, 120));
        if started {
            self.active = true;
            self.cur_start = now_rfc3339();
        } else {
            self.queued += 1;
            self.waiting.push_back((text.to_string(), steer));
        }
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
        self.seq += 1;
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
                context_used,
                context_size,
                cost_usd,
                source,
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
                    self.started_next = self.waiting.pop_front();
                } else {
                    self.active = false;
                }
            }
            Body::Error {
                retryable: false, ..
            } => self.fatal = true,
            Body::Exited { .. } => {
                self.exited = true;
                self.active = false;
                self.queued = 0;
                self.waiting.clear();
                self.pending.clear();
            }
            _ => {}
        }
        row
    }

    pub fn push_log(&mut self, row: Value) {
        self.log.push_back(row);
        while self.log.len() > LOG_CAP {
            self.log.pop_front();
        }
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

pub fn summary(m: &Meta, s: &LState) -> Value {
    json!({
        "id": m.id, "agent": m.agent, "build": m.build, "route": m.route.as_deref().unwrap_or("default"), "label": m.label,
        "billing": m.billing, "status": s.status(), "needs_you": !s.pending.is_empty(),
        "context": s.context.map(|(u, z)| json!({"used": u, "size": z})),
        "cost": cost_json(s.cost(m.billing)),
        "started_at": m.started_at,
        "turns": s.turns.len() + usize::from(s.active),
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
        .map(|t| turn_json(t, m.billing))
        .collect::<Vec<_>>());
    v
}

pub struct Live {
    pub meta: Meta,
    pub state: Mutex<LState>,
    /// The driver session; `None` before the handshake ends and after `close`.
    pub session: tokio::sync::Mutex<Option<Session>>,
    pub ready: watch::Sender<u8>,
}

impl Live {
    pub fn new(meta: Meta) -> Live {
        Live {
            meta,
            state: Mutex::new(LState::default()),
            session: tokio::sync::Mutex::new(None),
            ready: watch::channel(STARTING).0,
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
    fn window_names_match_what_the_ui_looks_for() {
        assert_eq!(window_label("five_hour"), "5-hour");
        assert_eq!(window_label("seven_day"), "weekly");
        assert_eq!(window_label("seven_day_opus"), "weekly opus");
        assert_eq!(window_label("5h"), "5-hour");
        assert_eq!(window_label("weekly"), "weekly");
        assert_eq!(window_label("monthly"), "monthly");
    }
}
