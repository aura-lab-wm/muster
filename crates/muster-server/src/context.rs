//! `GET /api/v1/sessions/{id}/context` and `POST /api/v1/sessions/{id}/context/refresh`: what
//! fills a session's context window. Claude Code reports a breakdown (the driver turns its
//! `get_context_usage` answer into `context_usage` events, after every turn and, throttled, while a
//! turn runs); every agent's `usage` events give the growth series, one point per API call. Same
//! auth, Origin and CSRF rules as the other session routes (the guard layer).
//!
//! Live push: while a session runs, every change of its view goes to the WebSocket as one
//! `{"type":"context","session","rev","from","view","points"}` message (at most one per
//! [`PUSH_GAP`] per session, see [`Pusher`]): `view` is the document without its series (and
//! without `latest` or `turn_tools` when unchanged since the previous push: keep the ones held),
//! `points` the series points numbered `from` and up (new or changed since the last push). A page that holds
//! the series up to `from - 1` applies it; one that misses points (`from` beyond its last + 1) reads
//! the document again.

use crate::api::blocking;
use crate::live::{lock, Live};
use crate::util::{conflict, not_found, ApiResult};
use crate::{recent, AppState};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use muster_core::ctxderive::Derived;
use muster_core::registry::Registry;
use muster_core::transcript;
use muster_drivers::claude_context::mcp_key;
use muster_drivers::Command;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

type St = State<Arc<AppState>>;

/// The one agent that reports a breakdown of its own context window.
const CLAUDE: &str = "claude";

/// Events read from a stored transcript (all of them: usage and turn ends are anywhere in it).
const STORED_ROWS: usize = 5_000_000;

/// Most distinct tool names kept per session; calls of any further name count under
/// [`OTHER_TOOLS`]. (A runaway agent cannot grow the aggregate without bound.)
const MAX_TOOLS: usize = 256;
const OTHER_TOOLS: &str = "(other tools)";
/// Most growth points kept per session (one per API call): the oldest go first (their numbers and
/// turn numbers stay on the rest).
const MAX_POINTS: usize = 5_000;
/// Most finished turns whose tool counts are kept.
const MAX_TURN_ROWS: usize = 1_000;
/// Most tool call ids remembered (to put a tool's output on its tool); the oldest are forgotten.
const MAX_IDS: usize = 4_096;
/// The shortest time between two context pushes of one session.
pub(crate) const PUSH_GAP: Duration = Duration::from_millis(250);

/// Tool names that say what a tool does, not which tool it is: ACP's tool kinds (an ACP agent names
/// a tool by nothing else) and muster's own. A call named so has its MCP server looked for in its title.
const GENERIC: [&str; 11] = [
    "read",
    "edit",
    "delete",
    "move",
    "search",
    "execute",
    "think",
    "fetch",
    "switch_mode",
    "other",
    "run",
];

fn chars(s: &str) -> u64 {
    s.chars().count() as u64
}

/// An ESTIMATE of the tokens of `chars` characters: chars / 4, rounded up (the rule of thumb the
/// agents' own tokenisers average to on code and English; the C4 estimator replaces it when merged).
/// Only ever shown marked as an estimate (`est: true`).
pub(crate) fn est_tokens(chars: u64) -> u64 {
    chars.div_ceil(4)
}

/// One point of the growth series: the context of one API call (the call's own input, cache and
/// output, as the agent's `usage` says), or of a turn when the agent reports once per turn.
#[derive(Clone, Debug)]
struct Point {
    /// 1, 2, ... over the whole session (an evicted point keeps its number gone).
    n: u64,
    /// The turn it belongs to (0 = before the first prompt).
    turn: u32,
    /// The API call inside the turn, 1, 2, ... (0 = the session's start, before any turn).
    call: u32,
    t: u64,
    total: u64,
    /// Of `total`, what the call read from the cache and wrote to it, the one-hour part of the
    /// writes, and its uncached input, as the agent reports them for the call (`None`: not
    /// reported; whatever of `total` is none of these is the output, for an agent whose context
    /// counts it).
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    cache_write_1h: Option<u64>,
    uncached: Option<u64>,
    trimmed: bool,
    /// A compaction came between this point and the one before it.
    compacted: bool,
    /// The turn's last point (set when the turn ends).
    end: bool,
}

/// One API call's own cache figures and uncached input, from its usage event (`None`: not reported
/// for the call).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct CallCache {
    read: Option<u64>,
    write: Option<u64>,
    write_1h: Option<u64>,
    uncached: Option<u64>,
}

impl CallCache {
    /// The call's own figures of a usage row whose call has `used` tokens of context: the
    /// `context_cache_*` fields; a row recorded before `context_cache_read` existed has only the
    /// `cache_read` beside it, and one older than `context_cache_write` no per-call writes. A
    /// figure larger than the context it is part of is no call's own.
    fn of(e: &Value, used: u64) -> CallCache {
        let read = match e.get("context_cache_read") {
            Some(own) => own.as_u64(),
            None => e["cache_read"].as_u64(),
        }
        .filter(|c| *c <= used);
        let write = e["context_cache_write"].as_u64().filter(|w| *w <= used);
        let write_1h = e["context_cache_write_1h"]
            .as_u64()
            .filter(|h| write.is_some_and(|w| *h <= w));
        let uncached = e["context_input"].as_u64().filter(|i| *i <= used);
        CallCache {
            read,
            write,
            write_1h,
            uncached,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct ToolAcc {
    calls: u64,
    /// Characters of what the calls sent (title, diff), of what they gave back (output).
    call_chars: u64,
    result_chars: u64,
}

/// What a session's events say about its context window, kept per session and folded in as each
/// event arrives (`LState::apply`), so it does not depend on the bounded replay log: the log
/// evicts old events, these aggregates do not. Bounded by [`MAX_TOOLS`], [`MAX_POINTS`],
/// [`MAX_TURN_ROWS`] and [`MAX_IDS`].
#[derive(Default, Debug)]
pub(crate) struct ContextAgg {
    pub(crate) inspection: crate::compactions::Inspection,
    latest: Option<Value>,
    /// The itemised lists behind the latest breakdown (MCP tools, skills, agents), kept apart from
    /// it: a driver sends them only when they changed, and the view never carries them (the layer
    /// drawers ask for one item at a time).
    pub(crate) details: Option<Arc<Value>>,
    /// Changes to the named inventory and per-item load states.
    inventory_rev: u64,
    /// Breakdowns received.
    pub(crate) snapshots: u64,
    /// The last breakdowns that answered a request asked by id (`Command::ContextRequest`), with
    /// that id: a context edit takes only the answer to its own request.
    answers: VecDeque<(String, Value)>,
    /// The context versions the session's events announced: `{n, reason, summary, applied_via,
    /// turn, at_point, total_before, total_after, restored_from}`. `turn` and `at_point` are where
    /// the version took effect: for one applied through a restart (`applied_via` with `resume`),
    /// the init that confirmed it, which its commit (and so its event) can trail by a whole turn.
    versions: Vec<Value>,
    /// Turns finished and the last point at the latest agent init (`session_started`).
    init_turns: u32,
    init_point: u64,
    /// The latest snapshot arrived while a turn ran.
    latest_in_turn: bool,
    series: VecDeque<Point>,
    next_n: u64,
    /// tool name -> calls and sizes, from `tool_call` / `tool_update` events
    tools: BTreeMap<String, ToolAcc>,
    /// tool call id -> (its tool's key, the diff characters counted for it)
    ids: HashMap<String, (String, u64)>,
    id_order: VecDeque<String>,
    /// finished turns: (turn, tool calls, MCP tool calls)
    per_turn: VecDeque<(u32, u64, u64)>,
    /// the running turn's tool calls and MCP tool calls
    cur_calls: u64,
    cur_mcp: u64,
    turns: u32,
    model: Option<String>,
    used: Option<u64>,
    size: Option<u64>,
    compacted: bool,
    /// an event of the running turn was seen since the last turn end
    open: bool,
    /// the last turn ended with no context size yet: (turn, t); a late usage gives it its point
    pending: Option<(u32, u64)>,
    /// text the events carried, for muster's message estimates (`context_derive`)
    tally: crate::context_derive::Tally,
    /// points of the running turn so far
    calls_in_turn: u32,
    /// +1 on every change of what the view shows
    rev: u64,
    /// the lowest point number added or changed since the last push
    dirty_from: Option<u64>,
    /// when the view last changed (unix ms; live sessions only)
    pub(crate) changed_at: Option<u64>,
}

/// `mcp__<server>__<tool>` -> the server's key (as Claude and Codex write it in tool names).
fn mcp_server_of(tool: &str) -> Option<&str> {
    let rest = tool.strip_prefix("mcp__")?;
    let (server, t) = rest.split_once("__")?;
    (!server.is_empty() && !t.is_empty()).then_some(server)
}

/// An MCP call an ACP agent names only by its kind, read from its title: `mcp__<s>__<t> ...`,
/// `MCPTool(<s>__<t>)` (Grok's own rule form, in its binary's docs) and `<t> (<s> MCP Server)` (the
/// display name Gemini-family CLIs give an MCP tool). INFERRED forms: no recorded ACP session of
/// the operator's called an MCP tool. -> (server, tool).
fn mcp_in_title(title: &str) -> Option<(String, String)> {
    let t = title.trim();
    let word = t.split_whitespace().next().unwrap_or("");
    let word = word.trim_end_matches([':', ',']);
    if let Some(s) = mcp_server_of(word) {
        let tool = &word["mcp__".len() + s.len() + 2..];
        return Some((s.to_string(), tool.to_string()));
    }
    if let Some(inner) = t
        .strip_prefix("MCPTool(")
        .and_then(|r| r.split_once(')'))
        .map(|(a, _)| a)
    {
        let (s, tool) = inner.split_once("__")?;
        return (!s.is_empty() && !tool.is_empty()).then(|| (s.to_string(), tool.to_string()));
    }
    let open = t.strip_suffix(" MCP Server)")?;
    let (tool, server) = open.rsplit_once(" (")?;
    let tool = tool.trim();
    (!server.is_empty() && !tool.is_empty() && !tool.contains(' '))
        .then(|| (server.to_string(), tool.to_string()))
}

impl ContextAgg {
    /// The agent's latest breakdown (without its itemised lists).
    pub(crate) fn latest(&self) -> Option<&Value> {
        self.latest.as_ref()
    }

    /// The breakdown that answered request `id`, if it came.
    pub(crate) fn answer(&self, id: &str) -> Option<&Value> {
        self.answers
            .iter()
            .rev()
            .find(|(r, _)| r == id)
            .map(|(_, v)| v)
    }

    /// What the agent last reported about compaction (its latest snapshot), if anything.
    pub(crate) fn reported(&self) -> Option<crate::compact::Reported> {
        self.latest.as_ref().and_then(crate::compact::reported_of)
    }

    pub(crate) fn rev(&self) -> u64 {
        self.rev
    }

    /// The view changed by something other than an event (what the agent loads by itself landed).
    pub(crate) fn touch(&mut self) {
        self.rev += 1;
        self.changed_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_millis() as u64);
    }

    fn mark(&mut self, n: u64) {
        self.dirty_from = Some(self.dirty_from.map_or(n, |d| d.min(n)));
    }

    fn add_point(&mut self, turn: u32, call: u32, t: u64, total: u64, cache: CallCache, end: bool) {
        let trimmed = !self.compacted && self.series.back().is_some_and(|p| total < p.total);
        self.next_n += 1;
        self.series.push_back(Point {
            n: self.next_n,
            turn,
            call,
            t,
            total,
            cache_read: cache.read,
            cache_write: cache.write,
            cache_write_1h: cache.write_1h,
            uncached: cache.uncached,
            trimmed,
            compacted: self.compacted,
            end,
        });
        self.compacted = false;
        self.mark(self.next_n);
        while self.series.len() > MAX_POINTS {
            self.series.pop_front();
        }
    }

    /// The last point takes a corrected total; `trimmed` is recomputed against the point before.
    fn update_last(&mut self, total: u64, cache: CallCache) {
        let n = self.series.len();
        let prev = n.checked_sub(2).map(|i| self.series[i].total);
        let Some(p) = self.series.back_mut() else {
            return;
        };
        p.total = total;
        p.cache_read = cache.read.or(p.cache_read).filter(|c| *c <= total);
        p.cache_write = cache.write.or(p.cache_write).filter(|w| *w <= total);
        p.cache_write_1h = cache
            .write_1h
            .or(p.cache_write_1h)
            .filter(|h| p.cache_write.is_some_and(|w| *h <= w));
        p.uncached = cache.uncached.or(p.uncached).filter(|i| *i <= total);
        p.trimmed = !p.compacted && prev.is_some_and(|q| total < q);
        let n = p.n;
        self.mark(n);
    }

    /// Fold one event row in.
    pub(crate) fn feed(&mut self, e: &Value) {
        let old_inspection = self.inspection.rev;
        self.inspection.feed(e);
        self.tally.feed(e);
        let t = e["t"].as_u64().unwrap_or(0);
        let changed = match e["type"].as_str().unwrap_or("") {
            "context_usage" => {
                let mut snap = e["snapshot"].clone();
                if let Some(d) = snap.as_object_mut().and_then(|o| o.remove("details")) {
                    if !d.is_null() && self.details.as_deref() != Some(&d) {
                        self.inventory_rev += 1;
                        self.details = Some(Arc::new(d));
                    }
                }
                self.snapshots += 1;
                if let Some(r) = snap["request"].as_str() {
                    self.answers.push_back((r.to_string(), snap.clone()));
                    while self.answers.len() > 8 {
                        self.answers.pop_front();
                    }
                }
                self.latest = Some(snap);
                self.latest_in_turn = self.open;
                true
            }
            "context_version" => {
                // a version applied through a restart is committed from the init that confirmed
                // it: it took effect there, before the points of the turn that init started
                let at_init = e["applied_via"]
                    .as_str()
                    .is_some_and(|v| v.contains("resume"));
                let (turn, at_point) = if at_init {
                    (self.init_turns, self.init_point)
                } else {
                    (self.turns, self.next_n)
                };
                if self.versions.len() < muster_core::ctxversion::MAX_VERSIONS {
                    self.versions.push(json!({
                        "n": e["n"], "reason": e["reason"], "summary": e["summary"],
                        "applied_via": e["applied_via"], "restored_from": e["restored_from"],
                        "total_before": e["total_before"], "total_after": e["total_after"],
                        "turn": turn, "at_point": at_point, "t": t,
                    }));
                }
                true
            }
            "session_started" => {
                self.init_turns = self.turns;
                self.init_point = self.next_n;
                self.model = e["model_reported"]
                    .as_str()
                    .and_then(muster_core::mcpconfig::safe_name);
                true
            }
            "tool_call" => {
                self.begin_turn_events();
                self.tool_call(e);
                true
            }
            "tool_update" => {
                let opened = self.begin_turn_events();
                self.tool_update(e) || opened
            }
            // anything of a turn that follows the last turn end opens the next turn
            "user_prompt" | "chunk" | "plan" | "permission_request" => self.begin_turn_events(),
            "usage" => self.usage(e, t),
            "compaction" => {
                self.compacted = true;
                false
            }
            "turn_end" => {
                self.turn_end(t);
                true
            }
            // the session is over: the view's `live` changes
            "exited" => true,
            _ => false,
        };
        if changed || self.inspection.rev != old_inspection {
            self.rev += 1;
        }
    }

    /// `true` when this opened a turn.
    fn begin_turn_events(&mut self) -> bool {
        self.pending = None;
        !std::mem::replace(&mut self.open, true)
    }

    fn usage(&mut self, e: &Value, t: u64) -> bool {
        let mut changed = false;
        if let Some(z) = e["context_size"].as_u64() {
            changed |= self.size.replace(z) != Some(z);
        }
        let Some(u) = e["context_used"].as_u64() else {
            return changed;
        };
        changed |= self.used.replace(u) != Some(u);
        // the call's own cache figures: `context_cache_read` and `context_cache_write` (`null`: the
        // agent gives none), never `cache_read` or `cache_write`, which may be the turn's or the
        // thread's sums (Grok, Codex, Claude's `result`)
        let cache = CallCache::of(e, u);
        if self.open {
            let turn = self.turns + 1;
            // the same call reported again: Claude's `result` repeats its last call's context with no
            // per-call figure, an ACP prompt's result repeats it with the same one. A call of the
            // same size with another cache figure of its own is a call of its own.
            let own = e.get("context_cache_read").and_then(Value::as_u64);
            let own_w = e.get("context_cache_write").and_then(Value::as_u64);
            if self.series.back().is_some_and(|p| {
                p.turn == turn
                    && !p.end
                    && p.total == u
                    && (own.is_none() || own == p.cache_read)
                    && (own_w.is_none() || own_w == p.cache_write)
            }) {
                return changed;
            }
            self.calls_in_turn += 1;
            self.add_point(turn, self.calls_in_turn, t, u, cache, false);
        } else if let Some((turn, t0)) = self.pending.take() {
            // usage that trails a turn end belongs to that turn
            self.add_point(turn, 1, t0, u, cache, true);
        } else if self.series.back().is_some_and(|p| p.turn == self.turns) {
            self.update_last(u, cache);
        } else {
            // before the first turn: the context the session starts with
            self.add_point(self.turns, 0, t, u, cache, true);
        }
        true
    }

    fn turn_end(&mut self, t: u64) {
        self.turns += 1;
        self.open = false;
        self.pending = None;
        self.calls_in_turn = 0;
        let turn = self.turns;
        match self.series.back_mut() {
            Some(p) if p.turn == turn && !p.end => {
                p.end = true;
                let n = p.n;
                self.mark(n);
            }
            _ => self.pending = Some((turn, t)),
        }
        self.per_turn.push_back((
            turn,
            std::mem::take(&mut self.cur_calls),
            std::mem::take(&mut self.cur_mcp),
        ));
        while self.per_turn.len() > MAX_TURN_ROWS {
            self.per_turn.pop_front();
        }
    }

    fn tool_call(&mut self, e: &Value) {
        let raw = e["tool"]
            .as_str()
            .filter(|s| !s.is_empty())
            .or_else(|| e["kind"].as_str())
            .unwrap_or("");
        let title = e["title"].as_str().unwrap_or("");
        let generic = GENERIC.contains(&raw.to_ascii_lowercase().as_str()) || raw.is_empty();
        let named = match (generic, mcp_in_title(title)) {
            (true, Some((s, t))) => format!("mcp__{}__{}", mcp_key(&s), mcp_key(&t)),
            _ => raw.to_string(),
        };
        let name = muster_core::mcpconfig::safe_name(&named).unwrap_or_else(|| "other".into());
        let key = if self.tools.contains_key(&name) || self.tools.len() < MAX_TOOLS {
            name
        } else {
            OTHER_TOOLS.to_string()
        };
        let acc = self.tools.entry(key.clone()).or_default();
        acc.calls += 1;
        acc.call_chars += chars(title);
        self.cur_calls += 1;
        if mcp_server_of(&key).is_some() {
            self.cur_mcp += 1;
        }
        if let Some(id) = e["id"].as_str() {
            if self.ids.len() >= MAX_IDS {
                if let Some(old) = self.id_order.pop_front() {
                    self.ids.remove(&old);
                }
            }
            if self.ids.insert(id.to_string(), (key, 0)).is_none() {
                self.id_order.push_back(id.to_string());
            }
        }
    }

    /// A tool's output and diff go to its tool: the output adds up (the deltas), the diff is the
    /// latest one (it replaces). `true` when something was counted.
    fn tool_update(&mut self, e: &Value) -> bool {
        let Some(id) = e["id"].as_str() else {
            return false;
        };
        let out = e["output_delta"].as_str().map(chars).unwrap_or(0);
        let d = &e["diff"];
        let diff: Option<u64> = d.is_object().then(|| {
            ["old", "new", "unified"]
                .iter()
                .filter_map(|k| d[*k].as_str())
                .map(chars)
                .sum()
        });
        let Some((key, counted)) = self.ids.get_mut(id) else {
            return false;
        };
        let before = *counted;
        if let Some(n) = diff {
            *counted = n;
        }
        let (key, now) = (key.clone(), *counted);
        let Some(acc) = self.tools.get_mut(&key) else {
            return false;
        };
        acc.result_chars += out;
        acc.call_chars = acc.call_chars.saturating_sub(before) + now;
        out > 0 || now != before
    }

    fn series_json(&self, from: u64) -> Vec<Value> {
        self.series
            .iter()
            .filter(|p| p.n >= from)
            .map(|p| {
                json!({
                    "n": p.n, "turn": p.turn, "call": p.call, "t": p.t, "total": p.total,
                    "cache_read": p.cache_read, "cache_write": p.cache_write,
                    "cache_write_1h": p.cache_write_1h, "uncached": p.uncached,
                    "trimmed": p.trimmed,
                    "compacted": p.compacted, "end": p.end,
                })
            })
            .collect()
    }

    /// `(name, calls)` of every tool, the most called first.
    pub(crate) fn calls(&self) -> Vec<(&str, u64)> {
        let mut v: Vec<(&str, u64)> = self
            .tools
            .iter()
            .map(|(n, a)| (n.as_str(), a.calls))
            .collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        v
    }

    /// The tool rows of a view: calls per tool, the MCP server of an MCP tool, and with `est`
    /// muster's token estimates (marked `est`) for an agent that reports none per tool.
    fn tool_rows(&self, est: bool) -> Vec<Value> {
        self.calls()
            .into_iter()
            .map(|(n, c)| {
                let mut r = json!({"name": n, "calls": c});
                if let Some(s) = mcp_server_of(n) {
                    r["server"] = json!(s);
                }
                if est {
                    let a = &self.tools[n];
                    r["call_tokens"] = json!(est_tokens(a.call_chars));
                    r["result_tokens"] = json!(est_tokens(a.result_chars));
                    r["est"] = json!(true);
                }
                r
            })
            .collect()
    }

    /// Calls per MCP server key (`mcp__<key>__...`), and the distinct tools called on it.
    fn mcp_calls(&self) -> BTreeMap<String, (u64, u64)> {
        let mut m: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        for (tool, a) in &self.tools {
            if let Some(s) = mcp_server_of(tool) {
                let e = m.entry(s.to_string()).or_default();
                e.0 += a.calls;
                e.1 += 1;
            }
        }
        m
    }

    /// What this aggregate adds to any snapshot, the agent's or muster's: the tool rows (estimated
    /// when the snapshot has no per-tool tokens) and, on every MCP server, its tool calls (a called
    /// server the snapshot does not list is added as `used`).
    /// `agent_tokens`: the agent itself reported per-tool tokens (muster's own message estimates in
    /// the same field do not count).
    fn annotate(&self, latest: &mut Value, agent_tokens: bool) {
        let Some(o) = latest.as_object_mut() else {
            return;
        };
        let reported = agent_tokens
            && o.get("messages")
                .and_then(|m| m.get("tools_by_type"))
                .and_then(Value::as_array)
                .is_some_and(|a| a.iter().any(|t| t["tokens"].as_u64().unwrap_or(0) > 0));
        o.insert("tool_calls".into(), json!(self.tool_rows(!reported)));
        let mut called = self.mcp_calls();
        let mcp = o.entry("mcp").or_insert_with(|| json!({}));
        if !mcp["servers"].is_array() {
            mcp["servers"] = json!([]);
        }
        let servers = mcp["servers"].as_array_mut().expect("an array");
        for sv in servers.iter_mut() {
            let key = mcp_key(sv["name"].as_str().unwrap_or(""));
            let (calls, _) = called.remove(&key).unwrap_or_default();
            sv["calls"] = json!(calls);
        }
        for (key, (calls, tools)) in called {
            if let Some(name) = muster_core::mcpconfig::safe_name(&key) {
                servers.push(json!({"name": name, "status": "used", "tools": tools, "tokens": 0, "calls": calls}));
            }
        }
    }
}

/// MCP servers of an muster-built snapshot: the agent's configured ones (names only, status
/// `configured`) and the ones whose tools were called (status `used`); `tools` = distinct tools
/// called on it, `calls` = its tool calls.
fn mcp_of(calls: &[(&str, u64)], configured: &[String]) -> Value {
    // key -> (display name, status, distinct tools, calls)
    let mut m: BTreeMap<String, (String, &str, u64, u64)> = BTreeMap::new();
    for name in configured {
        m.insert(mcp_key(name), (name.clone(), "configured", 0, 0));
    }
    for (tool, n) in calls {
        if let Some(server) = mcp_server_of(tool).and_then(muster_core::mcpconfig::safe_name) {
            let e = m
                .entry(server.clone())
                .or_insert_with(|| (server.clone(), "used", 0, 0));
            e.1 = "used";
            e.2 += 1;
            e.3 += n;
        }
    }
    let mut servers: Vec<(String, &str, u64, u64)> = m.into_values().collect();
    // used first, then by name
    servers.sort_by(|a, b| {
        (a.1 != "used")
            .cmp(&(b.1 != "used"))
            .then_with(|| a.0.cmp(&b.0))
    });
    json!({
        "servers": servers.iter().map(|(n, st, t, c)| json!({"name": n, "status": st, "tools": t, "tokens": 0, "calls": c})).collect::<Vec<_>>(),
        "tokens_loaded": 0, "tokens_instructions": 0, "tokens_deferred": 0,
    })
}

/// Merge the current breakdown for the Context view or an individual drawer.
pub(crate) fn breakdown(
    sc: &ContextAgg,
    agent: &str,
    d: &Derived,
) -> (Value, Value, Vec<&'static str>) {
    let complete = agent == CLAUDE;
    let calls = sc.calls();
    let fill = crate::context_derive::Fill {
        used: sc.used,
        size: sc.size,
        turns: sc.turns,
        model: sc.model.clone(),
        calls: calls
            .iter()
            .map(|(n, c)| json!({"name": n, "calls": c}))
            .collect(),
        mcp: if complete {
            Value::Null
        } else {
            mcp_of(&calls, d.mcp.as_deref().unwrap_or_default())
        },
        mcp_known: !complete
            && (d.mcp.is_some() || calls.iter().any(|(t, _)| mcp_server_of(t).is_some())),
    };
    let (mut latest, mut origins, not_reported) =
        crate::context_derive::merge(complete, sc.latest.as_ref(), &fill, &sc.tally, d);
    sc.annotate(&mut latest, origins["tools"] == "agent");
    // per-tool tokens muster estimated are muster's, whoever reported the rest
    if latest["tool_calls"]
        .as_array()
        .is_some_and(|r| r.iter().any(|t| t["est"] == true))
    {
        origins["tools"] = json!("muster");
    }
    (latest, origins, not_reported)
}

/// The document without its series (what a push carries as `view`).
pub(crate) fn head(sc: &ContextAgg, id: &str, agent: &str, live: bool, d: &Derived) -> Value {
    let (latest, origins, not_reported) = breakdown(sc, agent, d);
    // the page's headline source: the agent's own breakdown (Claude; qwen's /context), else muster's
    // stack of what the agent and muster know (each section's own source is in `origins`)
    let origin = if agent == CLAUDE || origins["categories"] == "agent" {
        "agent"
    } else {
        "muster"
    };
    let running = sc.open.then(|| {
        json!({"turn": sc.turns + 1, "api_calls": sc.calls_in_turn,
               "tool_calls": sc.cur_calls, "mcp_calls": sc.cur_mcp})
    });
    json!({
        "session": id,
        "agent": agent,
        "live": live,
        "supported": true,
        "origin": origin,
        "origins": origins,
        "not_reported": not_reported,
        "reason": null,
        "latest": latest,
        "latest_in_turn": sc.latest.is_some() && sc.latest_in_turn,
        "running": running,
        "turn_tools": sc.per_turn.iter().map(|(t, c, m)| json!({"turn": t, "calls": c, "mcp_calls": m})).collect::<Vec<_>>(),
        "versions": sc.versions,
        "rev": sc.rev,
        "compactions_rev": sc.inspection.rev,
        "inventory_rev": sc.inventory_rev,
        "changed_at": sc.changed_at,
    })
}

/// The document for one session, from its event rows in order (the live log or the stored
/// transcript). Every agent gets the same shape. Claude: `latest` is its own last `context_usage`
/// snapshot (`origin: "agent"`). Any other agent: muster builds `latest` from the usage events, the
/// tool calls and the agent's MCP config (`origin: "muster"`), and `not_reported` names what the
/// agent does not say. The tool calls are always the server's own count, from `tool_call` events,
/// with token estimates (`est`) where the agent reports no per-tool tokens; `series` has one point
/// per API call (`n`, `turn`, `call`, `end` on a turn's last); `running` is the turn in progress;
/// `turn_tools` the tool and MCP calls of each finished turn.
/// `configured`: MCP server names from the agent's config files.
pub(crate) fn view(sc: &ContextAgg, id: &str, agent: &str, live: bool, d: &Derived) -> Value {
    let mut v = head(sc, id, agent, live, d);
    v["series"] = json!(sc.series_json(0));
    v
}

/// The WebSocket message for the view's changes since the last push (see the module doc).
fn push_doc(sc: &mut ContextAgg, id: &str, agent: &str, live: bool, d: &Derived) -> Value {
    let from = sc.dirty_from.take().unwrap_or(sc.next_n + 1);
    json!({
        "type": "context", "session": id, "rev": sc.rev, "from": from,
        "view": head(sc, id, agent, live, d),
        "points": sc.series_json(from),
    })
}

/// The parts of a pushed view left out when unchanged since the previous push: the breakdown (with
/// Claude and many MCP servers most of the bytes) and the per-turn tool counts (up to
/// [`MAX_TURN_ROWS`] rows; they change only when a turn ends).
const HEAVY: [&str; 2] = ["latest", "turn_tools"];

/// What the agent loads by itself for one live session (memory files, skills, MCP config names),
/// read once on a blocking thread: the walk reads the session's folder, which a cloned repo
/// controls, so it never runs on the session's event pump. Until it lands, an empty one stands in.
#[derive(Default)]
pub(crate) struct Deriving {
    got: Option<Arc<Derived>>,
    rx: Option<tokio::sync::oneshot::Receiver<Arc<Derived>>>,
}

impl Deriving {
    /// Start `read` on a blocking thread (once).
    fn start(&mut self, read: impl FnOnce() -> Arc<Derived> + Send + 'static) {
        if self.got.is_some() || self.rx.is_some() {
            return;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let _ = tx.send(read());
        });
        self.rx = Some(rx);
    }

    /// What has landed, without waiting: an empty one before it does (or when the read failed).
    fn now(&mut self) -> Arc<Derived> {
        use tokio::sync::oneshot::error::TryRecvError;
        if let Some(rx) = self.rx.as_mut() {
            match rx.try_recv() {
                Ok(d) => {
                    self.got = Some(d);
                    self.rx = None;
                }
                Err(TryRecvError::Closed) => self.rx = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        self.got.clone().unwrap_or_default()
    }

    fn pending(&self) -> bool {
        self.rx.is_some()
    }

    /// Resolves when the read lands (or fails); never while none is on its way.
    async fn landed(&mut self) {
        let Some(rx) = self.rx.as_mut() else {
            return std::future::pending().await;
        };
        let got = rx.await;
        self.rx = None;
        if let Ok(d) = got {
            self.got = Some(d);
        }
    }
}

/// Pushes one live session's context view to the WebSocket as it changes: at once when the last
/// push is [`PUSH_GAP`] old, else once the gap is over (changes in between go out together). Run by
/// the session's event pump; nothing is pushed while nothing changes.
#[derive(Default)]
pub(crate) struct Pusher {
    sent: u64,
    /// `live`, and hashes of the [`HEAVY`] parts, as the last push carried them.
    sent_live: Option<bool>,
    sent_heavy: [Option<u64>; 2],
    last: Option<Instant>,
    due: Option<Instant>,
    /// What the agent loads by itself, read once per session (the agent loads it when it starts,
    /// and a push may come 4 times a second), off the pump.
    derived: Deriving,
    /// The derivation the pushes carried so far (`None` before the first push).
    sent_derived: Option<Arc<Derived>>,
}

impl Pusher {
    /// Start reading what the session's agent loads by itself, on a blocking thread.
    pub(crate) fn derive(&mut self, st: &Arc<AppState>, lv: &Arc<Live>) {
        let (st, lv) = (st.clone(), lv.clone());
        self.derived.start(move || {
            let m = &lv.meta;
            derived(
                &st.reg,
                &m.agent,
                &m.build,
                &m.cwd,
                &st.claude_home,
                &st.home,
            )
        });
    }

    /// The derivation is still on its way.
    pub(crate) fn deriving(&self) -> bool {
        self.derived.pending()
    }

    /// Resolves when the derivation lands; never while none is on its way.
    pub(crate) async fn landed(&mut self) {
        self.derived.landed().await;
    }

    /// After the derivation landed: when a push already carried another one (the empty stand-in),
    /// the view changed: a new revision, pushed like any change. Before any push nothing is
    /// stale (a read derives on its own), and the first push carries it.
    pub(crate) fn derived_landed(&mut self, st: &AppState, lv: &Live) {
        if self.landed_change(lv) {
            self.note(st, lv);
        }
    }

    /// `true` (and a new revision) when what landed differs from what the pushes carried.
    fn landed_change(&mut self, lv: &Live) -> bool {
        let d = self.derived.now();
        let changed = self
            .sent_derived
            .as_ref()
            .is_some_and(|s| !Arc::ptr_eq(s, &d) && **s != *d);
        if changed {
            lock(&lv.state).ctx.touch();
        }
        changed
    }

    /// When the next push is due (a change waits for the gap to end).
    pub(crate) fn due(&self) -> Option<Instant> {
        self.due
    }

    /// After an event was folded in.
    pub(crate) fn note(&mut self, st: &AppState, lv: &Live) {
        if lock(&lv.state).ctx.rev() == self.sent {
            return;
        }
        match self.last {
            Some(l) if l.elapsed() < PUSH_GAP => {
                self.due.get_or_insert(l + PUSH_GAP);
            }
            _ => self.fire(st, lv),
        }
    }

    /// Push now if the view changed since the last push (its revision, or only `live`: the
    /// session ended). A [`HEAVY`] part is left out of the push when it is the one the last push
    /// carried (with Claude and many MCP servers `latest` is most of the bytes, and most changes are
    /// a point or a count); a page keeps the one it holds then.
    pub(crate) fn fire(&mut self, st: &AppState, lv: &Live) {
        if let Some(msg) = self.message(lv) {
            st.broadcast(&msg);
        }
    }

    /// The push [`Pusher::fire`] sends, if any. Never reads the file system: the derivation is
    /// the one that has landed (an empty one before).
    fn message(&mut self, lv: &Live) -> Option<Value> {
        use std::hash::{Hash, Hasher};
        self.due = None;
        let mut msg = {
            let mut s = lock(&lv.state);
            let live = !s.closed && !s.exited;
            if s.ctx.rev() == self.sent && self.sent_live == Some(live) {
                return None;
            }
            self.sent = s.ctx.rev();
            self.sent_live = Some(live);
            // taken only for a push that goes out: one that lands meanwhile is left to `landed`
            let d = self.derived.now();
            let msg = push_doc(&mut s.ctx, &lv.meta.id, &lv.meta.agent, live, &d);
            self.sent_derived = Some(d);
            msg
        };
        for (k, sent) in HEAVY.iter().zip(self.sent_heavy.iter_mut()) {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            msg["view"][*k].to_string().hash(&mut h);
            let now = Some(h.finish());
            if now == *sent {
                if let Some(v) = msg["view"].as_object_mut() {
                    v.remove(*k);
                }
            }
            *sent = now;
        }
        self.last = Some(Instant::now());
        Some(msg)
    }
}

/// The document of a session of an earlier process, from its records and transcript (the CLI
/// prints the same). `None` = no such session.
/// `user_home`: the folder that holds the agent's own config folders (`~`).
pub(crate) fn stored(
    reg: &Registry,
    home: &std::path::Path,
    user_home: &std::path::Path,
    id: &str,
) -> Option<Value> {
    let launch = recent::load(home).get(id)?.launch.clone();
    let field = |key: &str| launch[key].as_str().unwrap_or("");
    let agent = field("agent");
    let agg = archived_aggregate(home, id);
    let d = derived(reg, agent, field("build"), field("cwd"), user_home, home);
    Some(view(&agg, id, agent, false, &d))
}

/// Share the last archived session's aggregate across its overview and individual drawer reads.
/// A growing recorder, or another Muster home, must never reuse a stale snapshot.
pub(crate) fn archived_aggregate(home: &std::path::Path, id: &str) -> Arc<ContextAgg> {
    use std::sync::Mutex;
    type Key = (std::path::PathBuf, u64, std::time::SystemTime);
    static LAST: Mutex<Option<(Key, Arc<ContextAgg>)>> = Mutex::new(None);
    let key = transcript::path_of(home, id).and_then(|p| {
        let m = transcript::metadata(home, id)?;
        Some((p, m.len(), m.modified().ok()?))
    });
    if let Some((_, cached)) = lock(&LAST)
        .as_ref()
        .filter(|(k, _)| Some(k) == key.as_ref())
    {
        return cached.clone();
    }
    let mut agg = ContextAgg::default();
    let mut offset = 0;
    let mut remaining = STORED_ROWS;
    while remaining > 0 {
        let Some((rows, end)) = transcript::read_from(home, id, offset, remaining.min(512)) else {
            break;
        };
        if end <= offset {
            break;
        }
        offset = end;
        remaining -= rows.len();
        for row in &rows {
            agg.feed(row);
        }
    }
    let agg = Arc::new(agg);
    if let Some(key) = key {
        *lock(&LAST) = Some((key, agg.clone()));
    }
    agg
}

/// Follows a session's transcript as it grows (`muster sessions context <id> --watch`): the
/// transcript is what every muster process records (the web UI, the desktop app, `muster run`), so this
/// works for a session of any of them, with no server, token or socket. Reads only what was added
/// since the last poll.
pub struct Watch {
    home: std::path::PathBuf,
    id: String,
    agent: String,
    derived: Arc<Derived>,
    agg: ContextAgg,
    offset: u64,
    rev: Option<u64>,
    ended: bool,
}

impl Watch {
    /// `None` = no such session.
    /// `user_home`: the folder that holds the agent's own config folders (`~`).
    pub fn open(
        reg: &Registry,
        home: &std::path::Path,
        user_home: &std::path::Path,
        id: &str,
    ) -> Option<Watch> {
        let rec = recent::load(home);
        let r = rec.get(id)?;
        let s = |k: &str| r.launch[k].as_str().unwrap_or("").to_string();
        let agent = s("agent");
        Some(Watch {
            home: home.to_path_buf(),
            id: id.to_string(),
            derived: derived(reg, &agent, &s("build"), &s("cwd"), user_home, home),
            ended: !r.launch["end"].is_null(),
            agent,
            agg: ContextAgg::default(),
            offset: 0,
            rev: None,
        })
    }

    /// Fold in what the transcript gained; the view when it changed since the last call (the
    /// first call always returns it).
    pub fn poll(&mut self) -> Option<Value> {
        while let Some((rows, at)) =
            transcript::read_from(&self.home, &self.id, self.offset, 10_000)
        {
            if rows.is_empty() && at == self.offset {
                break;
            }
            self.offset = at;
            for r in &rows {
                if r["type"] == "exited" {
                    self.ended = true;
                }
                self.agg.feed(r);
            }
        }
        if self.rev == Some(self.agg.rev()) {
            return None;
        }
        self.rev = Some(self.agg.rev());
        Some(view(
            &self.agg,
            &self.id,
            &self.agent,
            !self.ended,
            &self.derived,
        ))
    }

    /// The session ended (its agent exited, or its record says it ended).
    pub fn ended(&mut self) -> bool {
        if !self.ended {
            self.ended = recent::load(&self.home)
                .get(&self.id)
                .is_some_and(|r| !r.launch["end"].is_null());
        }
        self.ended
    }
}

/// What the agent loads by itself in `cwd` (none for an empty cwd).
fn derived(
    reg: &Registry,
    agent: &str,
    build: &str,
    cwd: &str,
    user_home: &std::path::Path,
    home: &std::path::Path,
) -> Arc<Derived> {
    crate::context_derive::derived(
        reg,
        agent,
        build,
        std::path::Path::new(cwd),
        user_home,
        home,
    )
}

#[cfg(test)]
fn from_state(st: &crate::live::LState, id: &str, agent: &str, live: bool) -> Value {
    view(&st.ctx, id, agent, live, &Derived::default())
}

pub async fn context(State(st): St, Path(id): Path<String>) -> ApiResult {
    if let Some(l) = st.live(&id) {
        let (st2, l2) = (st.clone(), l.clone());
        let d = blocking(move || {
            let m = &l2.meta;
            derived(
                &st2.reg,
                &m.agent,
                &m.build,
                &m.cwd,
                &st2.claude_home,
                &st2.home,
            )
        })
        .await?;
        let s = lock(&l.state);
        let live = !s.closed && !s.exited;
        return Ok(Json(view(&s.ctx, &id, &l.meta.agent, live, &d)));
    }
    let (home, st2) = (st.home.clone(), st.clone());
    let doc = blocking(move || stored(&st2.reg, &home, &st2.claude_home, &id)).await?;
    doc.map(Json).ok_or_else(|| not_found("no such session"))
}

pub async fn refresh(State(st): St, Path(id): Path<String>) -> Result<Response, Response> {
    let Some(lv) = st.live(&id) else {
        let home = st.home.clone();
        let known = blocking(move || recent::load(&home).contains_key(&id)).await?;
        return Err(if known {
            conflict("the session is not live")
        } else {
            not_found("no such session")
        });
    };
    // every driver answers Command::ContextUsage: Claude and Qwen are asked for their own
    // breakdown, Codex for its token usage and MCP state, the other ACP agents re-send their report
    lv.wait_open().await.map_err(conflict)?;
    {
        let s = lock(&lv.state);
        if s.closed || s.exited {
            return Err(conflict("the session is not live"));
        }
    }
    let mut g = lv.session.lock().await;
    let Some(sess) = g.as_mut() else {
        return Err(conflict("the session is closed"));
    };
    sess.send(Command::ContextUsage)
        .await
        .map_err(|e| conflict(format!("{e:#}")))?;
    Ok((StatusCode::ACCEPTED, Json(json!({"ok": true}))).into_response())
}

#[cfg(test)]
mod tests {

    /// An edit takes only the answer to its own request: a breakdown that answers another request,
    /// or none, is never taken for it.
    #[test]
    fn only_the_answer_to_a_request_is_taken_for_it() {
        let mut a = ContextAgg::default();
        let snap = |req: Option<&str>| json!({"type": "context_usage", "t": 0, "snapshot": {"total": 1, "request": req}});
        a.feed(&snap(None));
        a.feed(&snap(Some("muster-edit-1")));
        assert!(a.answer("muster-edit-2").is_none());
        assert!(a.answer("muster-edit-1").is_some());
        assert!(a.latest().unwrap().get("details").is_none());
    }

    /// A version applied through a restart commits from the init that confirmed it, and that
    /// commit can land after the turn the init started has drawn its points (even after its end):
    /// its marker sits at the init, before them. A live version sits where it was announced.
    #[test]
    fn a_resumed_version_is_marked_at_its_init_not_where_its_commit_landed() {
        let mut a = ContextAgg::default();
        let usage = |t: u64, used: u64| json!({"type": "usage", "t": t, "context_used": used});
        let ver = |n: u32, via: &str| json!({"type": "context_version", "t": 0, "n": n, "applied_via": via, "summary": "s"});
        a.feed(&json!({"type": "session_started", "t": 0}));
        a.feed(&json!({"type": "user_prompt", "t": 1}));
        a.feed(&usage(2, 1000));
        a.feed(&json!({"type": "turn_end", "t": 3}));
        let before = a.next_n;
        // turn two: the restarted agent's init, its points, its end, and only then the commit
        a.feed(&json!({"type": "user_prompt", "t": 4}));
        a.feed(&json!({"type": "session_started", "t": 5}));
        a.feed(&usage(6, 1500));
        a.feed(&usage(7, 1600));
        a.feed(&json!({"type": "turn_end", "t": 8}));
        assert!(a.next_n > before, "turn two drew points");
        a.feed(&ver(2, "resume"));
        // a live change after turn two: marked where it was announced
        a.feed(&ver(3, "live"));
        a.feed(&ver(4, "live+resume"));
        let v = &a.versions;
        assert_eq!(
            (v[0]["turn"].clone(), v[0]["at_point"].clone()),
            (json!(1), json!(before))
        );
        assert_eq!(
            (v[1]["turn"].clone(), v[1]["at_point"].clone()),
            (json!(2), json!(a.next_n))
        );
        assert_eq!(
            v[2]["at_point"],
            json!(before),
            "live+resume confirms at the init too"
        );
    }

    use super::*;

    fn live_grok() -> Live {
        let meta = crate::live::Meta {
            id: "s".into(),
            agent: "grok".into(),
            build: "default".into(),
            cwd: "/nowhere".into(),
            permission: "ask".into(),
            started_at: String::new(),
            native_steer: false,
            opened: Instant::now(),
            launch: None,
            auth: muster_core::accounts::AuthSource::own("grok"),
            compaction: None,
        };
        Live::new(meta, crate::live::Current::default())
    }

    fn agents_md() -> Derived {
        Derived {
            memory: Some(vec![muster_core::event::ContextFile {
                path: "~/p/AGENTS.md".into(),
                kind: "Project".into(),
                tokens: 100,
            }]),
            ..Derived::default()
        }
    }

    fn files(push: &Value) -> usize {
        push["view"]["latest"]["memory_files"]
            .as_array()
            .map_or(0, Vec::len)
    }

    /// What the agent loads by itself is read off the event pump (a repo's folder can make that
    /// read slow): while it is on its way a push goes out at once, without it; when it lands after
    /// a push, the view gets a new revision and goes out again with it; when it lands before any
    /// push, nothing extra goes out and the first push carries it.
    #[tokio::test]
    async fn a_push_never_waits_for_the_derivation() {
        let lv = live_grok();
        let event = |lv: &Live| {
            lock(&lv.state)
                .ctx
                .feed(&json!({"type": "usage", "context_used": 1234, "context_size": 200_000}))
        };
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let mut p = Pusher::default();
        p.derived.start(move || {
            let _ = wait.recv();
            Arc::new(agents_md())
        });
        event(&lv);
        let t0 = Instant::now();
        let first = p.message(&lv).expect("a push");
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert_eq!(files(&first), 0, "{first}");
        assert!(p.deriving());
        go.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(10), p.landed())
            .await
            .expect("the read lands");
        assert!(p.landed_change(&lv));
        let again = p.message(&lv).expect("pushed again");
        assert!(again["rev"].as_u64() > first["rev"].as_u64());
        assert_eq!(files(&again), 1, "{again}");
        assert!(!p.landed_change(&lv), "nothing new");
        assert!(p.message(&lv).is_none());

        // landed before the first push: no extra revision, the first push has it
        let lv = live_grok();
        let mut p = Pusher::default();
        p.derived.start(|| Arc::new(agents_md()));
        tokio::time::timeout(Duration::from_secs(10), p.landed())
            .await
            .expect("the read lands");
        let rev = lock(&lv.state).ctx.rev();
        assert!(!p.landed_change(&lv));
        assert_eq!(lock(&lv.state).ctx.rev(), rev);
        event(&lv);
        assert_eq!(files(&p.message(&lv).expect("a push")), 1);
    }

    fn tview<'a>(
        rows: impl Iterator<Item = &'a Value>,
        id: &str,
        agent: &str,
        live: bool,
        conf: &[String],
    ) -> Value {
        let mut agg = ContextAgg::default();
        rows.for_each(|r| agg.feed(r));
        let d = Derived {
            mcp: (!conf.is_empty()).then(|| conf.to_vec()),
            ..Derived::default()
        };
        view(&agg, id, agent, live, &d)
    }

    fn turn(rows: &mut Vec<Value>, used: u64, cache: u64, t: u64) {
        rows.push(json!({"type": "user_prompt", "text": "x"}));
        rows.push(json!({"type": "chunk", "text": "x"}));
        rows.push(json!({"type": "usage", "context_used": used, "cache_read": cache, "t": t - 1}));
        rows.push(json!({"type": "turn_end", "t": t}));
    }

    /// `trimmed` marks a total that fell with no `compaction` event in between.
    /// Two calls of one turn with the same context size are two points (each with its own cache
    /// read); the turn's summary that repeats the last one (no per-call figure) is not a third.
    #[test]
    fn equal_sized_calls_are_each_a_point() {
        let call = |cache: u64| {
            json!({"type": "usage", "context_used": 5_000, "context_size": 10_000,
            "cache_read": cache, "context_cache_read": cache})
        };
        let rows = [
            json!({"type": "user_prompt", "text": "x"}),
            call(100),
            call(300),
            json!({"type": "usage", "context_used": 5_000, "cache_read": 400, "context_cache_read": null}),
            json!({"type": "turn_end", "t": 9}),
        ];
        let mut a = ContextAgg::default();
        rows.iter().for_each(|r| a.feed(r));
        let caches: Vec<Value> = a.series.iter().map(|p| json!(p.cache_read)).collect();
        assert_eq!(caches, vec![json!(100), json!(300)], "{:?}", a.series);
    }

    #[test]
    fn a_fall_without_a_compaction_is_trimmed() {
        let mut rows = vec![];
        turn(&mut rows, 100_000, 90_000, 10);
        turn(&mut rows, 60_000, 50_000, 20); // fell, nothing compacted
        turn(&mut rows, 70_000, 60_000, 30); // grew
        rows.push(json!({"type": "compaction", "before": 70_000, "after": 5_000}));
        turn(&mut rows, 5_000, 0, 40); // fell, but compacted
        let v = tview(rows.iter(), "s", "claude", true, &[]);
        let p = v["series"].as_array().unwrap();
        let flags: Vec<bool> = p.iter().map(|x| x["trimmed"].as_bool().unwrap()).collect();
        assert_eq!(flags, [false, true, false, false]);
        assert_eq!(p[1]["turn"], 2);
        assert_eq!(p[1]["total"], 60_000);
        assert_eq!(p[1]["cache_read"], 50_000);
        // a point is the time of its call's usage
        assert_eq!(p[3]["t"], 39);
    }

    /// Every usage of a turn is a point (one per API call); usage that trails the turn end corrects
    /// that turn's last point and does not start the next one; a turn with no context size gets no
    /// point, but is counted.
    #[test]
    fn the_turns_usages_make_its_points() {
        let mut rows = vec![
            json!({"type": "user_prompt"}),
            json!({"type": "usage", "context_used": 10, "cache_read": 1}),
            json!({"type": "usage", "context_used": 20}),
            json!({"type": "turn_end", "t": 1}),
            json!({"type": "usage", "context_used": 25, "cache_read": 5}),
            json!({"type": "user_prompt"}),
            json!({"type": "usage", "output": 3}),
            json!({"type": "turn_end", "t": 2}),
            json!({"type": "user_prompt"}),
            json!({"type": "usage", "context_used": 40}),
            json!({"type": "turn_end", "t": 3}),
        ];
        let v = tview(rows.iter(), "s", "grok", false, &[]);
        let p = v["series"].as_array().unwrap();
        assert_eq!(p.len(), 3, "{v}");
        let pt = |i: usize| {
            (
                p[i]["turn"].clone(),
                p[i]["call"].clone(),
                p[i]["total"].clone(),
                p[i]["cache_read"].clone(),
                p[i]["end"].clone(),
            )
        };
        assert_eq!(
            pt(0),
            (json!(1), json!(1), json!(10), json!(1), json!(false))
        );
        // the trailing usage corrected turn 1's last point
        assert_eq!(
            pt(1),
            (json!(1), json!(2), json!(25), json!(5), json!(true))
        );
        assert_eq!(
            pt(2),
            (json!(3), json!(1), json!(40), Value::Null, json!(true))
        );
        // not Claude: muster builds the view, and says what the agent does not report
        assert_eq!(
            (v["supported"].clone(), v["origin"].clone()),
            (json!(true), json!("muster"))
        );
        assert!(v["not_reported"]
            .as_array()
            .unwrap()
            .contains(&json!("memory_files")));
        assert_eq!(v["latest"]["total"], 40);
        rows.push(json!({"type": "context_usage", "snapshot": {"turn": 1}}));
        // a Claude session reports the last snapshot
        let c = tview(rows.iter(), "s", "claude", true, &[]);
        assert_eq!(c["latest"]["turn"], 1);
        assert!(c["reason"].is_null());
    }

    /// Configured servers are `configured`; a server whose tool was called is `used`, matched on the
    /// normalised name (`mcp__claude_ai_Fake__x` is the configured `claude.ai Fake`); a called
    /// server nobody configured is still listed.
    #[test]
    fn mcp_servers_merge_the_config_and_the_calls() {
        let calls = [
            ("mcp__claude_ai_Fake__a", 3),
            ("mcp__claude_ai_Fake__b", 1),
            ("mcp__other__x", 2),
            ("shell", 9),
            ("mcp__broken", 1),
        ];
        let m = mcp_of(&calls, &["claude.ai Fake".into(), "idle".into()]);
        let got: Vec<(String, String, u64)> = m["servers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| {
                (
                    x["name"].as_str().unwrap().into(),
                    x["status"].as_str().unwrap().into(),
                    x["tools"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                ("claude.ai Fake".into(), "used".into(), 2),
                ("other".into(), "used".into(), 1),
                ("idle".into(), "configured".into(), 0)
            ]
        );
    }

    /// Usage that arrives after the first turn end (the ACP `late` order) makes that turn's point,
    /// and a later late usage updates it with `trimmed` recomputed; it never leaks into the next turn.
    #[test]
    fn usage_after_the_first_turn_end_makes_its_point() {
        let mut rows = vec![
            json!({"type": "user_prompt"}),
            json!({"type": "turn_end", "t": 1}),
            json!({"type": "usage", "context_used": 100, "cache_read": 10}),
            json!({"type": "user_prompt"}),
            json!({"type": "turn_end", "t": 2}),
            json!({"type": "usage", "context_used": 60, "cache_read": 5}),
        ];
        let v = tview(rows.iter(), "s", "grok", true, &[]);
        let p = v["series"].as_array().unwrap();
        assert_eq!(p.len(), 2, "{v}");
        assert_eq!(
            (p[0]["turn"].clone(), p[0]["total"].clone()),
            (json!(1), json!(100))
        );
        assert_eq!(
            (
                p[1]["turn"].clone(),
                p[1]["total"].clone(),
                p[1]["trimmed"].clone()
            ),
            (json!(2), json!(60), json!(true))
        );
        // a corrected late usage recomputes `trimmed`
        rows.push(json!({"type": "usage", "context_used": 150}));
        let v = tview(rows.iter(), "s", "grok", true, &[]);
        assert_eq!(v["series"][1]["total"], 150);
        assert_eq!(v["series"][1]["trimmed"], false);
    }

    /// The aggregates do not come from the bounded replay log: once it evicts old events, the tool
    /// counts, the series and the turn numbers are still the whole session's.
    #[test]
    fn eviction_of_the_replay_log_does_not_change_the_aggregates() {
        use crate::live::LState;
        use muster_core::event::{Body, Event, ToolKind, ToolStatus, UsageSource};
        let mut st = LState::default();
        for turn in 1..=30u64 {
            for k in 0..5 {
                let e = Event::new(
                    "s",
                    turn,
                    Body::ToolCall {
                        id: format!("{turn}-{k}"),
                        kind: ToolKind::Run,
                        title: "t".into(),
                        status: ToolStatus::Pending,
                        locations: vec![],
                        tool: Some("Bash".into()),
                    },
                );
                let row = st.apply(&e);
                st.push_log_bounded(row, 10, usize::MAX); // the replay log keeps 10 rows
            }
            let u = Event::new(
                "s",
                turn,
                Body::Usage {
                    input: None,
                    output: None,
                    thought: None,
                    cache_read: None,
                    cache_write: None,
                    cache_write_1h: None,
                    context_used: Some(1000 * turn),
                    context_input: None,
                    context_cache_read: None,
                    context_cache_write: None,
                    context_cache_write_1h: None,
                    context_size: Some(100_000),
                    cost_usd: None,
                    source: UsageSource::Stream,
                },
            );
            let row = st.apply(&u);
            st.push_log_bounded(row, 10, usize::MAX);
            let end = Event::new(
                "s",
                turn,
                Body::TurnEnd {
                    stop_reason: "end_turn".into(),
                    duration_ms: 1,
                },
            );
            let row = st.apply(&end);
            st.push_log_bounded(row, 10, usize::MAX);
        }
        assert!(st.log.len() <= 10);
        let v = from_state(&st, "s", "grok", true);
        assert_eq!(
            v["series"].as_array().unwrap().len(),
            30,
            "the growth history stays"
        );
        assert_eq!(v["series"][0]["turn"], 1);
        assert_eq!(v["latest"]["turn"], 30, "turn numbers do not restart");
        // Grok reports no per-tool tokens: muster's estimate (150 one-character titles), marked
        assert_eq!(
            v["latest"]["tool_calls"],
            json!([{"name": "Bash", "calls": 150, "call_tokens": 38, "result_tokens": 0, "est": true}])
        );
    }

    /// Names the server builds into a snapshot (tool names, the MCP servers read from them) are
    /// cleaned, masked and denylist-filtered, and the distinct names are bounded.
    #[test]
    fn names_built_into_a_snapshot_are_safe_and_bounded() {
        let banned = format!("mcp__{}__x", muster_core::denylist::BANNED_FAMILY);
        let mut rows = vec![
            json!({"type": "tool_call", "tool": "mcp__a\u{1b}]0;x\u{7}b__t"}),
            json!({"type": "tool_call", "tool": banned}),
            json!({"type": "tool_call", "tool": "execute",
                "title": format!("MCPTool({}__x)", muster_core::denylist::BANNED_FAMILY)}),
            json!({"type": "tool_call", "tool": "other",
                "title": format!("x ({} MCP Server)", muster_core::denylist::BANNED_FAMILY)}),
            json!({"type": "usage", "context_used": 5, "context_size": 10}),
        ];
        for i in 0..(MAX_TOOLS + 40) {
            rows.push(json!({"type": "tool_call", "tool": format!("t{i}")}));
        }
        let v = tview(rows.iter(), "s", "grok", true, &[]);
        let text = v.to_string();
        assert!(
            !text.contains("\\u001b") && !text.contains(muster_core::denylist::BANNED_FAMILY),
            "{text}"
        );
        let calls = v["latest"]["tool_calls"].as_array().unwrap();
        assert!(calls.len() <= MAX_TOOLS + 1, "{}", calls.len());
        assert!(calls
            .iter()
            .any(|c| c["name"] == OTHER_TOOLS && c["calls"].as_u64().unwrap() >= 40));
    }

    // ---- p10 ctx-live: written first, against the per-turn aggregate (they fail there) ----

    fn usage(used: u64, cache: u64, t: u64) -> Value {
        json!({"type": "usage", "context_used": used, "cache_read": cache, "t": t})
    }

    /// Every API call's usage is a point of the growth series (three calls, three points), numbered
    /// `call` 1..3 inside its turn; the turn's last point carries `end`, the others do not.
    #[test]
    fn each_api_call_is_a_point_with_its_turn_boundary() {
        let rows = [
            json!({"type": "user_prompt", "text": "x"}),
            usage(16_000, 15_000, 10),
            json!({"type": "tool_call", "id": "a", "tool": "Bash", "title": "Bash: ls", "kind": "run"}),
            usage(16_300, 16_000, 20),
            usage(16_600, 16_300, 30),
            json!({"type": "turn_end", "t": 40}),
            json!({"type": "user_prompt", "text": "y"}),
            usage(17_000, 16_600, 50),
            json!({"type": "turn_end", "t": 60}),
        ];
        let v = tview(rows.iter(), "s", "claude", true, &[]);
        let p = v["series"].as_array().unwrap();
        let got: Vec<(u64, u64, u64, bool)> = p
            .iter()
            .map(|x| {
                (
                    x["turn"].as_u64().unwrap(),
                    x["call"].as_u64().unwrap_or(0),
                    x["total"].as_u64().unwrap(),
                    x["end"].as_bool().unwrap_or(false),
                )
            })
            .collect();
        assert_eq!(
            got,
            [
                (1, 1, 16_000, false),
                (1, 2, 16_300, false),
                (1, 3, 16_600, true),
                (2, 1, 17_000, true)
            ],
            "{v}"
        );
        // every point has its own number, in order
        let ns: Vec<u64> = p.iter().map(|x| x["n"].as_u64().unwrap_or(0)).collect();
        assert_eq!(ns, [1, 2, 3, 4]);
    }

    /// Claude's `result` usage repeats the last call's context but carries the TURN's summed cache
    /// reads (51.9k against an 17.8k context: the "52k read from cache" the page showed). A point's
    /// cache read is its own call's, never more than the context it is part of.
    #[test]
    fn a_points_cache_read_is_its_calls_own() {
        let rows = [
            json!({"type": "user_prompt", "text": "x"}),
            usage(17_805, 17_600, 10),
            // the result: same context, the turn's aggregate cache read, the window
            json!({"type": "usage", "context_used": 17_805, "cache_read": 51_900, "context_size": 1_000_000, "t": 11}),
            json!({"type": "turn_end", "t": 12}),
        ];
        let v = tview(rows.iter(), "s", "claude", true, &[]);
        let p = v["series"].as_array().unwrap();
        assert_eq!(p.len(), 1, "{v}");
        assert_eq!(p[0]["total"], 17_805);
        assert_eq!(p[0]["cache_read"], 17_600, "{v}");
        // an agent whose only cache figure is larger than the context gives the point none
        let rows = [
            json!({"type": "user_prompt", "text": "x"}),
            usage(10_000, 30_000, 10),
            json!({"type": "turn_end", "t": 12}),
        ];
        let v = tview(rows.iter(), "s", "codex", true, &[]);
        assert!(v["series"][0]["cache_read"].is_null(), "{v}");
    }

    /// A usage event's `cache_read` is the TURN's (Grok sums its calls, Codex counts the thread):
    /// beside it the driver gives the call's own figure as `context_cache_read`, and the point takes
    /// that one, whether the cumulative figure is smaller than the context (it inflated the point)
    /// or larger (it left the point with none). A `null` there says the agent gave no per-call
    /// figure: the turn's is not used instead. A row recorded before the field keeps the old rule.
    #[test]
    fn a_point_takes_the_calls_own_cache_read_not_the_turns() {
        let call = |used: u64, turn_cache: u64, own: Value, t: u64| {
            json!({"type": "usage", "context_used": used, "cache_read": turn_cache,
                   "context_cache_read": own, "t": t})
        };
        let rows = [
            json!({"type": "user_prompt", "text": "x"}),
            // grok's PROVEN turn: each call read 2,176 cached tokens; the turn's sum is 4,352
            call(28_516, 2_176, json!(2_176), 10),
            call(28_990, 4_352, json!(2_176), 20),
            // codex's real two calls: the thread's 38,144 is more than the 25,037 context
            call(24_959, 13_312, json!(13_312), 30),
            call(25_037, 38_144, json!(24_832), 40),
            // an agent with no per-call figure: the point gets none, not the turn's 100
            call(25_100, 100, Value::Null, 50),
            json!({"type": "turn_end", "t": 60}),
            // a row of an older transcript (no such field): the old rule
            json!({"type": "user_prompt", "text": "y"}),
            usage(26_000, 900, 70),
            json!({"type": "turn_end", "t": 80}),
        ];
        let v = tview(rows.iter(), "s", "grok", true, &[]);
        let got: Vec<Value> = v["series"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["cache_read"].clone())
            .collect();
        assert_eq!(
            got,
            [
                json!(2_176),
                json!(2_176),
                json!(13_312),
                json!(24_832),
                Value::Null,
                json!(900)
            ],
            "{v}"
        );
    }

    /// An agent that reports no tool tokens gets muster's estimates (call: title + diff, result: the
    /// output), chars / 4 rounded up, marked `est`; Claude's own figures are never replaced.
    #[test]
    fn tool_tokens_are_estimated_for_agents_that_do_not_report_them() {
        let out = "x".repeat(400); // 100 tokens
        let rows = vec![
            json!({"type": "user_prompt", "text": "x"}),
            json!({"type": "tool_call", "id": "t1", "tool": "shell", "title": "ls -la /tmp/abcdefgh", "kind": "run"}), // 20 chars -> 5
            json!({"type": "tool_update", "id": "t1", "status": "running", "output_delta": out}),
            json!({"type": "tool_update", "id": "t1", "status": "ok", "output_delta": "1234"}), // +1
            json!({"type": "tool_call", "id": "t2", "tool": "apply_patch", "title": "apply patch: a", "kind": "edit"}), // 14 -> (14+8)/4
            json!({"type": "tool_update", "id": "t2", "status": "ok", "diff": {"path": "a", "old": "one", "new": "two!!"}}),
            usage(5_000, 0, 10),
            json!({"type": "turn_end", "t": 20}),
        ];
        let v = tview(rows.iter(), "s", "codex", true, &[]);
        let calls = v["latest"]["tool_calls"].as_array().unwrap();
        let shell = calls.iter().find(|c| c["name"] == "shell").expect("shell");
        assert_eq!(
            (
                shell["calls"].clone(),
                shell["call_tokens"].clone(),
                shell["result_tokens"].clone(),
                shell["est"].clone()
            ),
            (json!(1), json!(5), json!(101), json!(true)),
            "{v}"
        );
        let patch = calls
            .iter()
            .find(|c| c["name"] == "apply_patch")
            .expect("patch");
        assert_eq!(patch["call_tokens"], 6, "title 14 + diff 8 chars: {v}");
        // Claude reports its own per-tool tokens: no estimate is added
        let mut c = rows.clone();
        c.push(
            json!({"type": "context_usage", "snapshot": {"turn": 1, "total": 9, "max": 10,
            "messages": {"tools_by_type": [{"name": "shell", "tokens": 7}]}}}),
        );
        let v = tview(c.iter(), "s", "claude", true, &[]);
        let shell = v["latest"]["tool_calls"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "shell")
            .cloned()
            .unwrap();
        assert!(
            shell["call_tokens"].is_null() && shell["est"] != true,
            "{v}"
        );
    }

    /// MCP calls are attributed to their server for every agent's naming: `mcp__<server>__<tool>`
    /// (Claude, Codex's mcpToolCall as the driver names it, Qwen's `_meta.toolName`), and, for an ACP
    /// tool named only by its kind, the title forms `mcp__s__t`, `MCPTool(s__t)` and
    /// `t (s MCP Server)`. Servers carry their call counts; each turn its tool and MCP call counts.
    #[test]
    fn mcp_calls_are_attributed_for_every_naming_and_counted_per_turn() {
        let rows = [
            json!({"type": "user_prompt", "text": "x"}),
            json!({"type": "tool_call", "id": "1", "tool": "mcp__openalex__search", "title": "openalex: search", "kind": "other"}),
            json!({"type": "tool_call", "id": "2", "tool": "other", "title": "search_docs (docs MCP Server)", "kind": "other"}),
            json!({"type": "tool_call", "id": "3", "tool": "execute", "title": "MCPTool(github__create_issue)", "kind": "run"}),
            json!({"type": "tool_call", "id": "4", "tool": "execute", "title": "ls -la", "kind": "run"}),
            json!({"type": "turn_end", "t": 1}),
            json!({"type": "user_prompt", "text": "y"}),
            json!({"type": "tool_call", "id": "5", "tool": "mcp__openalex__fetch", "title": "f", "kind": "other"}),
            usage(100, 0, 2),
        ];
        let v = tview(
            rows.iter(),
            "s",
            "grok",
            true,
            &["openalex".into(), "idle".into()],
        );
        let servers: Vec<(String, u64)> = v["latest"]["mcp"]["servers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| {
                (
                    x["name"].as_str().unwrap().to_string(),
                    x["calls"].as_u64().unwrap_or(0),
                )
            })
            .collect();
        for want in [("openalex", 2), ("docs", 1), ("github", 1), ("idle", 0)] {
            assert!(
                servers.contains(&(want.0.to_string(), want.1)),
                "{want:?} in {servers:?}"
            );
        }
        let names: Vec<&str> = v["latest"]["tool_calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["name"].as_str().unwrap())
            .collect();
        assert!(
            names.contains(&"mcp__docs__search_docs")
                && names.contains(&"mcp__github__create_issue"),
            "{names:?}"
        );
        assert_eq!(
            v["turn_tools"],
            json!([{"turn": 1, "calls": 4, "mcp_calls": 3}]),
            "{v}"
        );
        assert_eq!(v["running"]["turn"], 2);
        assert_eq!(v["running"]["tool_calls"], 1);
        assert_eq!(v["running"]["mcp_calls"], 1);
    }

    /// A snapshot taken while a turn runs says so (`latest_in_turn`), one after the turn's end does not.
    #[test]
    fn a_snapshot_says_whether_it_was_taken_during_a_turn() {
        let snap = json!({"type": "context_usage", "snapshot": {"turn": 1, "total": 9, "max": 10}});
        let mut rows = vec![json!({"type": "user_prompt", "text": "x"}), snap.clone()];
        let v = tview(rows.iter(), "s", "claude", true, &[]);
        assert_eq!(v["latest_in_turn"], true, "{v}");
        rows.push(json!({"type": "turn_end", "t": 3}));
        rows.push(snap);
        let v = tview(rows.iter(), "s", "claude", true, &[]);
        assert_eq!(v["latest_in_turn"], false, "{v}");
    }

    /// A push carries the view and only the points that are new or changed since the last push
    /// (`from` = the lowest of them); with nothing changed it carries none and `from` is past the end.
    #[test]
    fn a_push_carries_only_the_new_or_changed_points() {
        let mut a = ContextAgg::default();
        for r in [
            json!({"type": "user_prompt", "text": "x"}),
            usage(100, 0, 1),
            usage(200, 0, 2),
        ] {
            a.feed(&r);
        }
        let p = push_doc(&mut a, "s", "grok", true, &Derived::default());
        assert_eq!(
            (p["type"].clone(), p["from"].clone()),
            (json!("context"), json!(1))
        );
        assert_eq!(p["points"].as_array().unwrap().len(), 2);
        assert!(
            p["view"]["series"].is_null(),
            "the series is not in the view"
        );
        assert_eq!(p["view"]["running"]["api_calls"], 2);
        let rev = p["rev"].as_u64().unwrap();
        a.feed(&usage(300, 0, 3));
        a.feed(&json!({"type": "turn_end", "t": 4}));
        let p = push_doc(&mut a, "s", "grok", true, &Derived::default());
        assert_eq!(p["from"], 3, "{p}");
        let ends: Vec<(u64, bool)> = p["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| (x["n"].as_u64().unwrap(), x["end"] == true))
            .collect();
        assert_eq!(ends, [(3, true)]);
        assert!(p["rev"].as_u64().unwrap() > rev);
        assert!(p["view"]["running"].is_null());
        // a late correction of the last point is pushed again under its own number
        a.feed(&usage(310, 0, 5));
        let p = push_doc(&mut a, "s", "grok", true, &Derived::default());
        assert_eq!(
            (p["from"].clone(), p["points"][0]["total"].clone()),
            (json!(3), json!(310))
        );
        // nothing new
        let p = push_doc(&mut a, "s", "grok", true, &Derived::default());
        assert_eq!(
            (p["from"].clone(), p["points"].as_array().unwrap().len()),
            (json!(4), 0)
        );
    }

    /// `muster sessions context --watch`: the transcript is followed by offset; a poll returns the
    /// view only when it changed, and the session's end is seen in the transcript.
    #[test]
    fn a_watch_follows_the_transcript_as_it_grows() {
        use std::io::Write as _;
        const ID: &str = "0b5f6a2e-1c4d-4e8f-9a7b-3d2c1e0f9a8b";
        let h = tempfile::tempdir().unwrap();
        std::fs::write(
            muster_core::record::launches_path(h.path()),
            format!(
                "{}\n",
                json!({"session": ID, "agent": "grok", "phase": "start"})
            ),
        )
        .unwrap();
        let d = transcript::dir_of(h.path(), ID).unwrap();
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("events.jsonl");
        let line = |v: Value| format!("{v}\n");
        std::fs::write(
            &f,
            line(json!({"seq": 1, "type": "user_prompt", "text": "x"})),
        )
        .unwrap();
        let reg = Registry::from_manifests(vec![]);
        let mut w = Watch::open(&reg, h.path(), h.path(), ID).expect("the session");
        let v = w.poll().expect("the first poll gives the view");
        assert_eq!(
            (v["live"].clone(), v["series"].as_array().unwrap().len()),
            (json!(true), 0)
        );
        assert!(w.poll().is_none(), "nothing changed");
        let mut a = std::fs::OpenOptions::new().append(true).open(&f).unwrap();
        a.write_all(
            line(json!({"seq": 2, "type": "usage", "context_used": 500, "t": 3})).as_bytes(),
        )
        .unwrap();
        a.write_all(br#"{"seq":3,"type":"tool_call","id":"t","tool":"shell","ti"#)
            .unwrap();
        let v = w.poll().expect("a new point");
        assert_eq!(v["series"][0]["total"], 500);
        assert_eq!(
            v["running"]["tool_calls"], 0,
            "the half-written tool call is not read yet"
        );
        a.write_all(b"tle\":\"ls\",\"kind\":\"run\"}\n").unwrap();
        let v = w.poll().expect("the tool call");
        assert_eq!(v["running"]["tool_calls"], 1);
        assert!(!w.ended());
        a.write_all(line(json!({"seq": 4, "type": "exited", "code": 0})).as_bytes())
            .unwrap();
        let v = w.poll().expect("the end");
        assert_eq!(v["live"], false);
        assert!(w.ended());
    }
}
