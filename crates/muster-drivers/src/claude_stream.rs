//! Claude Code's `-p --input-format stream-json --output-format stream-json
//! --include-partial-messages --permission-prompts host --permission-prompt-tool stdio`.
//!
//! PROVEN by running claude 2.1.325 (2026-11-14): `system/init` arrives only after the first
//! user frame; `stream_event`s carry the text deltas; `result` carries usage and
//! `total_cost_usd`; closing stdin after the frame ends the turn and the child exits 0.
//! PROVEN by sending the installed claude only control requests, no prompt (2026-11-16):
//! `set_model` answers `{"type":"control_response","response":{"subtype":"success",
//! "request_id":<same>,"response":{"model":<resolved id>}}}` (haiku -> claude-haiku-5-5,
//! claude-opus-5-5[1m] -> claude-opus-5-5, so the reply's model is matched with the asked value
//! by [`model_matches`], never compared as a string), and an unknown model answers
//! `{"subtype":"error","request_id":<same>,"error":"Model '<id>' not found"}`.
//! PROVEN through `muster web` on claude 2.1.325 (2026-11-16 UTC, real turns: haiku, then
//! `POST /sessions/{id}/model {"model":"sonnet"}`, then a turn):
//! - muster writes `{"type":"control_request","request_id":"muster-1","request":{"subtype":
//!   "set_model","model":"sonnet"}}` between turns; claude answers 4 ms later with
//!   `{"type":"control_response","response":{"subtype":"success","request_id":"muster-1",
//!   "response":{"model":"claude-sonnet-5-5"}}}` and writes nothing else.
//! - every turn starts with its own `system/init` that names the model the turn runs: turn 1
//!   `"model":"claude-haiku-5-5"`, turn 2 (after the switch) `"model":"claude-sonnet-5-5"`; the
//!   turn's `assistant` messages carry the same id in `message.model`, and its `result` has
//!   `model_usage_since_last_result` keyed by it alone (`modelUsage` keeps every model the
//!   session used).
//! - the route's `--model` value is what that init names, resolved: `haiku` -> `claude-haiku-5-5`,
//!   `sonnet` -> `claude-sonnet-5-5`, `opus` and `claude-opus-5-5[1m]` -> `claude-opus-5-5`; and
//!   (through `muster run`, 2026-11-16) `claude-sonnet-5` and `claude-opus-4-8` as given.
//!
//! Every init, the first included, is checked before anything of its turn is accepted, against
//! the model the session runs: what the launch route asked for, after a confirmed switch what the
//! switch asked for (matched as the start matches a route, [`model_matches`]: the alias or the id
//! Claude resolved it to), and with no route the model the first turn ran. A turn on any other
//! model, or a report of the denylisted family, ends the session with a plain error; the rest of
//! that turn is dropped and nothing more is sent. Claude writes nothing before the first user
//! frame, so that frame is the one thing a session on the wrong model has received.
//!
//! A turn can also leave its model after an accepted init: with a fallback model configured,
//! claude switches the turn to it after repeated overloads or an unavailable model, and says so
//! in a `system/model_fallback` notice (its shape read in the code of the installed 2.1.325 and of
//! the 2.1.280 tree, not run). That notice, naming any model but the session's, ends the session
//! the same way, and so does a message of the main agent (no `parent_tool_use_id`) on another
//! model; a subagent's messages are checked for the denylisted family only.
//!
//! The context breakdown (`get_context_usage` + `mcp_status`, see `claude_context`) is asked for
//! after every turn's `result` and, while a turn runs, after each main-agent API call that goes on
//! to a tool and after each tool result: one request in flight, at most one per [`MID_TURN_GAP`],
//! written to stdin only (the turn never waits for it). PROVEN through `muster web` on claude 2.1.326
//! (2026-11-16, two real Haiku 5.5 turns with two Bash calls each): three mid-turn answers per
//! turn, 0.03-0.55 s after the call's usage, and the turn ran on.
//!
//! The `can_use_tool` permission exchange: PROVEN 2026-11-28 with claude 2.1.332. Under
//! `--permission-mode default`, `--permission-prompts host` alone has nobody to ask: Claude denies
//! the prompt itself (`system`/`permission_denied`, "you haven't granted it yet") and never writes a
//! `control_request`. With `--permission-prompt-tool stdio` (the Agent SDK's flag) it writes
//! `control_request {subtype: can_use_tool, tool_name, input, permission_suggestions}` and waits for
//! the `control_response` below.

use crate::launch::{is_claude_family, model_matches};
use crate::proto::{classify_error, Ctx, Proto, SwitchError};
use crate::{Command, LaunchSpec, Policy, SessionInfo};
use muster_core::compaction::{self, KeptMessages, MessageKind};
use muster_core::event::*;
use muster_core::rpc::Frame;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// How long the `mcp_status` answer is waited for once the context answer is in.
const MCP_WAIT: Duration = Duration::from_secs(3);
/// How long a context request may stay unanswered before it is given up on.
const CONTEXT_WAIT: Duration = Duration::from_secs(15);
/// The shortest time between two context requests while a turn runs.
const MID_TURN_GAP: Duration = Duration::from_secs(2);

/// A context snapshot being put together: the `get_context_usage` request and the `mcp_status`
/// one, each under its own id (`muster-ctx-N`, `muster-mcp-N`), so neither can be taken for the
/// `muster-N` `set_model` request a switch waits on.
struct PendingContext {
    ctx_id: String,
    mcp_id: String,
    ctx: Option<Value>,
    mcp: Option<Value>,
    mcp_answered: bool,
    deadline: Instant,
    /// The snapshot's `turn`: the turn just ended (asked after a `result`), or the turn running
    /// when it was asked (`mid`).
    turn: u32,
    /// Asked while a turn ran: the turn's end needs a request of its own.
    mid: bool,
    /// Asked by id (`Command::ContextRequest`): the snapshot carries it.
    tag: Option<String>,
}

/// The model claude names in the messages it writes itself (an API error, an interruption).
const SYNTHETIC: &str = "<synthetic>";

struct PendingPerm {
    request_id: String,
    input: Value,
    suggestions: Value,
}

pub struct ClaudeStream {
    agent: String,
    build: String,
    route: Option<String>,
    started: bool,
    info: SessionInfo,
    outstanding: u32,
    open: HashMap<u64, Role>,
    streamed: HashSet<String>,
    tools: HashSet<String>,
    ctx_used: Option<u64>,
    /// The usage object of the current API call's `message_start`: its input and cache numbers.
    call_usage: Option<Value>,
    /// The turn's cache writes so far, summed over the main agent's calls, and of them the one-hour
    /// part (`None` once a call reported no 5-minute / 1-hour split): the turn's split when its
    /// `result` carries none.
    turn_writes: (u64, Option<u64>),
    // Native frame IDs are kept in memory solely to identify explicitly preserved messages.
    message_ids: HashMap<String, (u32, MessageKind)>,
    message_order: VecDeque<String>,
    main_call: Option<String>,
    cleared_calls: VecDeque<String>,
    /// Tool-input bytes streamed (`input_json_delta`) and not yet reported as `ToolInput`.
    tool_bytes: u64,
    prev_total_cost: f64,
    perms: HashMap<String, PendingPerm>,
    perm_order: Vec<String>,
    next_ctl: u64,
    /// Results seen: the `turn` of a context snapshot.
    turns: u32,
    next_ctx: u64,
    /// A turn ended while a request was pending: ask again when it is done.
    ctx_follow_up: bool,
    pending_ctx: Option<PendingContext>,
    /// A context request was refused or never answered: no automatic one after a turn any more.
    ctx_off: bool,
    ctx_noted: bool,
    /// A mid-turn context request is wanted at this instant (the gap, or the one in flight).
    ctx_due: Option<Instant>,
    /// When the last context request was written.
    ctx_asked: Option<Instant>,
    /// The `stop_reason` of the main agent's API call being streamed.
    call_stop: Option<String>,
    /// The `set_model` control request a switch waits on: its request id and the model asked for.
    /// The switch being waited on: request id, the value sent, and what the route promises.
    switching: Option<(String, String, Option<String>)>,
    /// Set when claude reported a model that is not allowed; the host ends the session.
    drift: Option<String>,
    /// The model every turn must run, the first included, and where that comes from: what the
    /// launch route asked for (`haiku-5.5`), what a confirmed switch asked for (`sonnet`, whether
    /// or not the confirmation named the id Claude resolved it to), or, with no route, the model
    /// the first turn ran. `None` only before the first turn of a session with no route.
    expect: Option<(String, Expect)>,
    /// The id of muster's control request (`muster-ctl-N`, an `mcp_toggle`) waiting for its answer.
    ctl_waiting: Option<String>,
    /// The itemised lists last sent (a snapshot carries them only when they changed).
    sent_details: Option<muster_core::event::ContextDetails>,
    /// A restart's conversation: the first init must name it.
    resume_id: Option<String>,
    /// A request asked by id while another was in flight: sent when that one is done.
    queued_tag: Option<String>,
}

/// The control requests muster may send for a context edit: `mcp_toggle` only (PROVEN 2.1.326,
/// 2026-11-17: `{"subtype":"mcp_toggle","serverName":<mcp_status name>,"enabled":bool}` switches
/// the server in the running process and Claude persists it as the folder's
/// `disabledMcpServers`). Anything else is refused before it is written.
pub fn allowed_control(req: &Value) -> Result<(), String> {
    let keys: Vec<&str> = req
        .as_object()
        .map(|o| o.keys().map(String::as_str).collect())
        .unwrap_or_default();
    let ok = s(req, "subtype") == Some("mcp_toggle")
        && s(req, "serverName").is_some_and(|n| !n.trim().is_empty() && n.len() <= 200)
        && req.get("enabled").is_some_and(Value::is_boolean)
        && keys.len() == 3;
    if ok {
        Ok(())
    } else {
        Err("only mcp_toggle {serverName, enabled} is sent to claude".into())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    Route,
    Switch,
    FirstTurn,
}

impl Expect {
    fn what(self) -> &'static str {
        match self {
            Expect::Route => "the model of this session's route",
            Expect::Switch => "the model this session was switched to",
            Expect::FirstTurn => "the model this session started on",
        }
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn n(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(Value::as_u64)
}

fn tool_kind(name: &str) -> ToolKind {
    match name {
        "Read" => ToolKind::Read,
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => ToolKind::Edit,
        "Glob" | "Grep" | "LS" => ToolKind::Search,
        "Bash" | "BashOutput" | "KillShell" => ToolKind::Run,
        "WebFetch" | "WebSearch" => ToolKind::Fetch,
        "Task" | "Agent" => ToolKind::Think,
        _ => ToolKind::Other,
    }
}

fn describe(name: &str, input: &Value) -> String {
    let key = [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "query",
        "description",
    ]
    .iter()
    .find_map(|k| s(input, k));
    match key {
        Some(v) => format!("{name}: {}", muster_core::sanitize::clean_trunc(v, 120)),
        None => name.to_string(),
    }
}

fn tool_locations(input: &Value) -> Vec<String> {
    ["file_path", "path", "notebook_path"]
        .iter()
        .filter_map(|k| s(input, k))
        .map(str::to_string)
        .collect()
}

fn result_text(content: &Value) -> String {
    match content {
        Value::String(t) => t.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| s(b, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// A call's usage: `start` (its `message_start` usage) overlaid with the `message_delta` usage.
fn merge_call_usage(start: Option<&Value>, delta: &Value) -> Value {
    let mut m = start
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if let Some(d) = delta.as_object() {
        m.extend(
            d.iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k.clone(), v.clone())),
        );
    }
    Value::Object(m)
}

/// Usage numbers from a message or result `usage` object. `per_call`: the object is one API call's
/// (its `message_start` usage overlaid with its `message_delta` usage), whose cache figures are that
/// call's own and go beside its context `ctx_used`; a `result`'s usage sums the turn's calls.
/// Anthropic's `input_tokens` is already the uncached input (the cache reads and writes are apart).
fn usage_body(
    u: &Value,
    ctx_used: Option<u64>,
    per_call: bool,
    ctx_size: Option<u64>,
    cost: Option<f64>,
) -> Body {
    let input = n(u, "input_tokens");
    let cache_read = n(u, "cache_read_input_tokens");
    let (cache_write, cache_write_1h) = cache_writes(u);
    let own = |v: Option<u64>| if per_call { v } else { None };
    Body::Usage {
        input,
        output: n(u, "output_tokens"),
        thought: u
            .pointer("/output_tokens_details/thinking_tokens")
            .and_then(Value::as_u64),
        cache_read,
        cache_write,
        cache_write_1h,
        context_used: ctx_used,
        context_input: own(input),
        context_cache_read: own(cache_read),
        context_cache_write: own(cache_write),
        context_cache_write_1h: own(cache_write_1h),
        context_size: ctx_size,
        cost_usd: cost,
        source: UsageSource::Stream,
    }
}

/// The cache writes of a `usage` object, and of them the one-hour part: Anthropic splits
/// `cache_creation_input_tokens` into `cache_creation.ephemeral_5m_input_tokens` and
/// `ephemeral_1h_input_tokens` (the two sum to it; Claude Code chooses the TTL of its writes).
/// The split is `None` when the object is absent (an older Claude Code): the TTL is then unknown.
fn cache_writes(u: &Value) -> (Option<u64>, Option<u64>) {
    let total = n(u, "cache_creation_input_tokens");
    let split = u
        .get("cache_creation")
        .filter(|c| c.is_object())
        .and_then(|c| {
            match (
                n(c, "ephemeral_5m_input_tokens"),
                n(c, "ephemeral_1h_input_tokens"),
            ) {
                (None, None) => None,
                (m5, h1) => Some((m5.unwrap_or(0), h1.unwrap_or(0))),
            }
        });
    match (total, split) {
        (Some(t), Some((_, h1))) => (Some(t), Some(h1.min(t))),
        (None, Some((m5, h1))) => (Some(m5.saturating_add(h1)), Some(h1)),
        (t, None) => (t, None),
    }
}

fn context_used(u: &Value) -> Option<u64> {
    let parts = [
        n(u, "input_tokens"),
        n(u, "cache_read_input_tokens"),
        n(u, "cache_creation_input_tokens"),
    ];
    parts
        .iter()
        .any(Option::is_some)
        .then(|| parts.iter().flatten().sum())
}

/// Report streamed tool input every this many bytes (about 26 tokens), so a long input moves
/// the live count a few times a second without an event per delta.
const TOOL_INPUT_STEP: u64 = 64;

impl ClaudeStream {
    fn flush_tool_input(&mut self, cx: &mut Ctx) {
        if self.tool_bytes > 0 {
            cx.emit(Body::ToolInput {
                bytes: std::mem::take(&mut self.tool_bytes),
            });
        }
    }

    fn close_block(&mut self, cx: &mut Ctx, index: u64) {
        if let Some(role) = self.open.remove(&index) {
            cx.emit(Body::MessageEnd { role });
        }
    }

    fn tool_call(&mut self, cx: &mut Ctx, id: &str, name: &str, input: &Value) {
        if !self.tools.insert(id.to_string()) {
            return;
        }
        cx.emit(Body::ToolCall {
            id: id.to_string(),
            kind: tool_kind(name),
            title: describe(name, input),
            status: ToolStatus::Pending,
            locations: tool_locations(input),
            tool: Some(name.to_string()),
        });
        if name == "TodoWrite" {
            let entries: Vec<PlanEntry> = input
                .get("todos")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|t| PlanEntry {
                    text: s(t, "content").unwrap_or("").to_string(),
                    status: match s(t, "status") {
                        Some("completed") => PlanStatus::Done,
                        Some("in_progress") => PlanStatus::Running,
                        _ => PlanStatus::Pending,
                    },
                })
                .collect();
            cx.emit(Body::Plan { entries });
        }
    }

    /// `parent`: the `parent_tool_use_id` the event carries (a subagent's), if any.
    fn stream_event(&mut self, ev: &Value, parent: Option<&str>, cx: &mut Ctx) {
        let ty = s(ev, "type").unwrap_or("");
        let index = n(ev, "index").unwrap_or(0);
        match ty {
            "message_start" => {
                if !self.message_model_allowed(ev.pointer("/message/model"), parent, cx) {
                    return;
                }
                if parent.is_none() {
                    self.main_call = s(&ev["message"], "id")
                        .filter(|id| id.len() <= 200)
                        .map(str::to_owned);
                }
                if let Some(id) = ev.pointer("/message/id").and_then(Value::as_str) {
                    self.streamed.insert(id.to_string());
                }
                if let Some(u) = ev.pointer("/message/usage").filter(|_| parent.is_none()) {
                    self.ctx_used = context_used(u);
                    self.call_usage = Some(u.clone());
                }
            }
            "content_block_start" => {
                match ev.pointer("/content_block/type").and_then(Value::as_str) {
                    Some("text") => {
                        self.open.insert(index, Role::Agent);
                    }
                    Some("thinking") => {
                        self.open.insert(index, Role::Thought);
                    }
                    Some("tool_use") => {} // emitted from the complete `assistant` message
                    other => cx.unmapped(
                        &format!("stream_event:content_block_start:{}", other.unwrap_or("?")),
                        ev,
                    ),
                }
            }
            "content_block_delta" => {
                let d = ev.get("delta").cloned().unwrap_or(Value::Null);
                match s(&d, "type") {
                    Some("text_delta") => {
                        if let Some(t) = s(&d, "text").filter(|t| !t.is_empty()) {
                            cx.emit(Body::Chunk {
                                role: Role::Agent,
                                text: t.to_string(),
                            });
                        }
                    }
                    Some("thinking_delta") => {
                        if let Some(t) = s(&d, "thinking").filter(|t| !t.is_empty()) {
                            cx.emit(Body::Chunk {
                                role: Role::Thought,
                                text: t.to_string(),
                            });
                        }
                    }
                    // A tool call's input streaming (a file being written can take minutes): only
                    // its size, for the live token estimate; the complete block becomes the call.
                    Some("input_json_delta") => {
                        let n = s(&d, "partial_json").map_or(0, str::len) as u64;
                        self.tool_bytes += n;
                        if self.tool_bytes >= TOOL_INPUT_STEP {
                            self.flush_tool_input(cx);
                        }
                    }
                    // Opaque.
                    Some("signature_delta") => {}
                    other => {
                        cx.unmapped(&format!("stream_event:delta:{}", other.unwrap_or("?")), ev)
                    }
                }
            }
            "content_block_stop" => {
                self.flush_tool_input(cx);
                self.close_block(cx, index)
            }
            "message_delta" => {
                if parent.is_none() {
                    if let Some(r) = ev.pointer("/delta/stop_reason").and_then(Value::as_str) {
                        self.call_stop = Some(r.to_string());
                    }
                }
                // what streamed is counted before the call's real usage replaces the estimate
                self.flush_tool_input(cx);
                if parent.is_none() {
                    let call = self.main_call.clone();
                    self.context_cleared(&ev["context_management"], call.as_deref(), cx);
                }
                if let Some(u) = ev.get("usage").filter(|_| parent.is_none()) {
                    // One complete record per API call: Claude's `message_delta` usage may hold only
                    // the output tokens, so the call's input and cache numbers come from its
                    // `message_start`, and the delta's own numbers win where it has them.
                    let merged = merge_call_usage(self.call_usage.as_ref(), u);
                    let used = context_used(&merged).or(self.ctx_used);
                    if let (Some(w), h1) = cache_writes(&merged) {
                        let (sum, long) = self.turn_writes;
                        self.turn_writes =
                            (sum.saturating_add(w), long.zip(h1).map(|(a, b)| a + b));
                    }
                    cx.emit(usage_body(&merged, used, true, None, None));
                }
            }
            "message_stop" => {
                // the main agent's API call is complete; one that goes on (to a tool) leaves the
                // turn running, and its context is asked for now (the turn's last is asked for
                // after its `result`)
                let stop = self.call_stop.take();
                let ends = matches!(
                    stop.as_deref(),
                    Some("end_turn" | "stop_sequence" | "refusal")
                );
                if parent.is_none() && !ends {
                    self.want_mid_turn(cx);
                }
            }
            other => cx.unmapped(&format!("stream_event:{other}"), ev),
        }
    }

    fn context_cleared(&mut self, management: &Value, call: Option<&str>, cx: &mut Ctx) {
        let Some(cleared) = compaction::Cleared::from_response(management) else {
            return;
        };
        let Some(call) = call.filter(|id| !id.is_empty() && id.len() <= 200) else {
            return;
        };
        if self.cleared_calls.iter().any(|id| id == call) {
            return;
        }
        if self.cleared_calls.len() == 128 {
            self.cleared_calls.pop_front();
        }
        self.cleared_calls.push_back(call.into());
        cx.emit(Body::ContextCleared { cleared });
    }

    fn remember_message(&mut self, v: &Value, kind: MessageKind) {
        if self.outstanding == 0
            || !v["parent_tool_use_id"].is_null()
            || v["historical"] == true
            || v["isReplay"] == true
        {
            return;
        }
        let Some(id) = s(v, "uuid").filter(|id| muster_core::transcript::is_session_id(id)) else {
            return;
        };
        if !self.message_ids.contains_key(id) {
            if self.message_order.len() >= 4096 {
                if let Some(old) = self.message_order.pop_front() {
                    self.message_ids.remove(&old);
                }
            }
            self.message_order.push_back(id.to_owned());
            self.message_ids
                .insert(id.to_owned(), (self.turns + 1, kind));
        }
    }

    fn compact_boundary(&mut self, v: &Value, cx: &mut Ctx) {
        let Some((before, after, mut evidence)) = compaction::claude_boundary(v) else {
            return;
        };
        let meta = &v["compact_metadata"];
        // For an older segment, its endpoints are the only explicitly identified members.
        let mut groups = BTreeMap::new();
        let mut matched = HashSet::new();
        let mut include = |value: &Value| {
            let Some(id) = value.as_str() else { return };
            if let Some((key, group)) = self.message_ids.get_key_value(id) {
                if matched.insert(key) {
                    *groups.entry(*group).or_insert(0) += 1;
                }
            }
        };
        if let Some(ids) = compaction::preserved_ids(meta) {
            ids.iter().for_each(include);
        } else if evidence.preserved_segment {
            include(&meta["preserved_segment"]["head_uuid"]);
            include(&meta["preserved_segment"]["tail_uuid"]);
        }
        evidence.matched = groups
            .into_iter()
            .rev()
            .take(16)
            .rev()
            .map(|((turn, kind), count)| KeptMessages { turn, kind, count })
            .collect();
        cx.emit(Body::Compaction {
            before,
            after,
            evidence: Some(Box::new(evidence)),
        });
    }

    fn assistant(&mut self, v: &Value, cx: &mut Ctx) {
        let msg = v.get("message").cloned().unwrap_or(Value::Null);
        if !self.message_model_allowed(msg.get("model"), s(v, "parent_tool_use_id"), cx) {
            return;
        }
        if v["parent_tool_use_id"].is_null() && v["historical"] != true {
            self.context_cleared(&msg["context_management"], s(&msg, "id"), cx);
        }
        self.remember_message(v, MessageKind::Assistant);
        let streamed = s(&msg, "id").is_some_and(|i| self.streamed.contains(i));
        for b in msg
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match s(b, "type") {
                Some("tool_use") => {
                    let id = s(b, "id").unwrap_or("").to_string();
                    let name = s(b, "name").unwrap_or("tool").to_string();
                    let input = b.get("input").cloned().unwrap_or(Value::Null);
                    self.tool_call(cx, &id, &name, &input);
                }
                Some(t @ ("text" | "thinking")) if !streamed => {
                    let role = if t == "text" {
                        Role::Agent
                    } else {
                        Role::Thought
                    };
                    let text = s(b, if t == "text" { "text" } else { "thinking" }).unwrap_or("");
                    if !text.is_empty() {
                        cx.emit(Body::Chunk {
                            role,
                            text: text.to_string(),
                        });
                        cx.emit(Body::MessageEnd { role });
                    }
                }
                _ => {}
            }
        }
    }

    fn user(&mut self, v: &Value, cx: &mut Ctx) {
        let mut results = false;
        for b in v
            .pointer("/message/content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if s(b, "type") != Some("tool_result") {
                continue;
            }
            let id = s(b, "tool_use_id").unwrap_or("").to_string();
            let failed = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
            let text = result_text(b.get("content").unwrap_or(&Value::Null));
            // INFERRED shape: Edit/Write results carry filePath + oldString/newString.
            let diff = v.get("tool_use_result").and_then(|r| {
                let path = s(r, "filePath")?;
                let new = s(r, "newString").or_else(|| s(r, "content"))?;
                Some(Diff {
                    path: path.to_string(),
                    old: s(r, "oldString").map(str::to_string),
                    new: new.to_string(),
                    unified: None,
                })
            });
            cx.emit(Body::ToolUpdate {
                id,
                status: if failed {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Ok
                },
                output_delta: (!text.is_empty())
                    .then(|| muster_core::sanitize::clean_trunc_keep(&text, 16_384)),
                diff,
            });
            results = true;
        }
        if results {
            self.remember_message(v, MessageKind::ToolResult);
        } else if v["message"]["content"].is_string()
            || v["message"]["content"]
                .as_array()
                .is_some_and(|parts| parts.iter().any(|part| part["type"] == "text"))
        {
            self.remember_message(v, MessageKind::User);
        }
        // a tool result of the main agent is in its context now
        if results && s(v, "parent_tool_use_id").is_none() {
            self.want_mid_turn(cx);
        }
    }

    fn result(&mut self, v: &Value, cx: &mut Ctx) {
        self.outstanding = self.outstanding.saturating_sub(1);
        self.turns += 1;
        let model = self.info.model_reported.clone().unwrap_or_default();
        // Per-result cost: the delta block when present, else the running total minus the last.
        let delta_cost: Option<f64> = v
            .get("model_usage_since_last_result")
            .and_then(Value::as_object)
            .map(|m| {
                m.values()
                    .filter_map(|x| x.get("costUSD").and_then(Value::as_f64))
                    .sum()
            });
        let total = v.get("total_cost_usd").and_then(Value::as_f64);
        let cost = delta_cost.or_else(|| total.map(|t| (t - self.prev_total_cost).max(0.0)));
        if let Some(t) = total {
            self.prev_total_cost = t;
        }
        let ctx_size = v
            .get("model_usage_since_last_result")
            .or_else(|| v.get("modelUsage"))
            .and_then(Value::as_object)
            .and_then(|m| m.get(&model).or_else(|| m.values().next()))
            .and_then(|x| n(x, "contextWindow"));
        if let Some(u) = v.get("usage") {
            let used = self.ctx_used.or_else(|| context_used(u));
            let mut body = usage_body(u, used, false, ctx_size, cost);
            // a `result` whose usage carries no 5-minute / 1-hour split: the turn's split is its
            // calls' summed, when their writes add up to the result's (a subagent's do not count)
            if let Body::Usage {
                cache_write: Some(w),
                cache_write_1h: split @ None,
                ..
            } = &mut body
            {
                if let (sum, Some(long)) = self.turn_writes {
                    if sum == *w {
                        *split = Some(long);
                    }
                }
            }
            cx.emit(body);
        }
        self.turn_writes = (0, Some(0));
        if v.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
            // Execution failures carry `errors` (a list); plain API failures carry `result`.
            let from_errors: Vec<String> = v
                .get("errors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|e| {
                    e.as_str()
                        .map(str::to_string)
                        .or_else(|| s(e, "message").map(str::to_string))
                })
                .collect();
            let msg = if !from_errors.is_empty() {
                from_errors.join("; ")
            } else {
                s(v, "result")
                    .map(str::to_string)
                    .unwrap_or_else(|| s(v, "subtype").unwrap_or("error").to_string())
            };
            let code = n(v, "api_error_status").map(|c| c as i64);
            let (kind, retry) = classify_error(code, &format!("{} {}", code.unwrap_or(0), msg));
            cx.error(kind, &msg, retry);
            cx.emit(Body::TurnEnd {
                stop_reason: "error".into(),
                duration_ms: n(v, "duration_ms").unwrap_or(0),
            });
        } else {
            cx.emit(Body::TurnEnd {
                stop_reason: s(v, "stop_reason")
                    .or_else(|| s(v, "terminal_reason"))
                    .or_else(|| s(v, "subtype"))
                    .unwrap_or("unknown")
                    .to_string(),
                duration_ms: n(v, "duration_ms").unwrap_or(0),
            });
        }
        // after every turn, once the turn end is in the stream; a mid-turn wish is superseded
        self.ctx_due = None;
        if !self.ctx_off {
            self.request_context(cx, false, None);
        }
    }

    /// The main agent's context changed while its turn runs (an API call went on to a tool, a tool
    /// result came in): ask for the breakdown now, or, with one in flight or one asked less than
    /// [`MID_TURN_GAP`] ago, once that is over. Claude answers these mid-turn with no model call
    /// (PROVEN 2.1.325, 2026-11-16: 0.4 s after a `tool_use`); the request is only written to its
    /// stdin, so it never holds the turn up.
    fn want_mid_turn(&mut self, cx: &mut Ctx) {
        if self.ctx_off || self.drift.is_some() || self.outstanding == 0 {
            return;
        }
        let now = Instant::now();
        let at = self.ctx_asked.map_or(now, |a| (a + MID_TURN_GAP).max(now));
        if self.pending_ctx.is_none() && at <= now {
            self.request_context(cx, true, None);
        } else {
            self.ctx_due = Some(self.ctx_due.map_or(at, |d| d.min(at)));
        }
    }

    /// A mid-turn request that waited is sent when its time has come and nothing is in flight.
    fn ask_due(&mut self, cx: &mut Ctx) {
        if self.pending_ctx.is_some() {
            return;
        }
        if self.ctx_due.is_some_and(|d| d <= Instant::now()) {
            self.ctx_due = None;
            if self.outstanding > 0 && !self.ctx_off {
                self.request_context(cx, true, None);
            }
        }
    }

    /// Ask claude for `get_context_usage` and `mcp_status` (one request of each in flight).
    /// `mid`: asked while a turn runs (its snapshot is that turn's, and the turn's end is asked for
    /// again); otherwise after a turn's `result` (or between turns).
    fn request_context(&mut self, cx: &mut Ctx, mid: bool, tag: Option<String>) {
        if self.drift.is_some() {
            return;
        }
        if let Some(p) = &self.pending_ctx {
            // a request asked by id is answered by a pair of its own, sent once this one is done
            if tag.is_some() {
                self.queued_tag = tag;
                return;
            }
            // one pair in flight; a turn's end that the one in flight does not cover (asked
            // mid-turn, or for an earlier turn) is asked for again once it is done, so no turn
            // goes without its end snapshot and none is labelled with another's
            if !mid && (p.mid || p.turn != self.turns) {
                self.ctx_follow_up = true;
            }
            return;
        }
        self.next_ctx += 1;
        let (ctx_id, mcp_id) = (
            format!("muster-ctx-{}", self.next_ctx),
            format!("muster-mcp-{}", self.next_ctx),
        );
        cx.write(
            json!({"type": "control_request", "request_id": ctx_id,
                "request": {"subtype": "get_context_usage", "detail": "full"}})
            .to_string()
                + "\n",
        );
        cx.write(
            json!({"type": "control_request", "request_id": mcp_id,
                "request": {"subtype": "mcp_status"}})
            .to_string()
                + "\n",
        );
        self.ctx_asked = Some(Instant::now());
        self.pending_ctx = Some(PendingContext {
            ctx_id,
            mcp_id,
            ctx: None,
            mcp: None,
            mcp_answered: false,
            deadline: Instant::now() + CONTEXT_WAIT,
            turn: if mid { self.turns + 1 } else { self.turns },
            mid,
            tag,
        });
    }

    /// One notice for the whole session: an older claude that does not know the request, or one
    /// that does not answer. The session goes on.
    fn context_unavailable(&mut self, why: &str, cx: &mut Ctx) {
        self.pending_ctx = None;
        self.ctx_follow_up = false;
        self.ctx_due = None;
        self.ctx_off = true;
        if !std::mem::replace(&mut self.ctx_noted, true) {
            cx.emit(Body::Notice {
                level: "info".into(),
                message: format!(
                    "this claude gives no context breakdown ({})",
                    muster_core::sanitize::mask_trunc(why, 120)
                ),
            });
        }
    }

    /// The answer to one of our context requests (`muster-ctx-N` / `muster-mcp-N`). Never an error
    /// event: a refusal or a late answer must not end or fail the session.
    fn context_answer(&mut self, rid: &str, r: &Value, cx: &mut Ctx) {
        let ok = s(r, "subtype") == Some("success");
        let Some(p) = self.pending_ctx.as_mut() else {
            return; // a late answer to a request already given up on
        };
        if rid == p.ctx_id {
            if !ok {
                if p.tag.is_some() {
                    // a request asked by id: its asker learns from the missing answer
                    self.pending_ctx = None;
                    return self.ask_again(cx);
                }
                let why = s(r, "error").unwrap_or("refused").to_string();
                return self.context_unavailable(&why, cx);
            }
            p.ctx = Some(r.pointer("/response").cloned().unwrap_or(Value::Null));
            p.deadline = p.deadline.min(Instant::now() + MCP_WAIT);
        } else if rid == p.mcp_id {
            p.mcp_answered = true;
            if ok {
                p.mcp = r.pointer("/response").cloned();
            }
        } else {
            return;
        }
        if p.ctx.is_some() && p.mcp_answered {
            self.finish_context(cx);
        }
    }

    /// Emit the snapshot from what has arrived (the context answer is there; `mcp_status` may
    /// not be).
    fn finish_context(&mut self, cx: &mut Ctx) {
        let Some(p) = self.pending_ctx.take() else {
            return;
        };
        let Some(ctx) = p.ctx else {
            return;
        };
        let tag = p.tag.clone();
        let home = muster_core::paths::home().to_string_lossy().into_owned();
        // the tool calls are counted by the server, from the session's `tool_call` events
        let mut snapshot = crate::claude_context::snapshot(&ctx, p.mcp.as_ref(), p.turn, &home);
        snapshot.request = tag;
        // the lists behind the counts go out only when they changed (they are large: hundreds of
        // skills and agents) — normally once a session and after an MCP switch
        if snapshot.details.is_some() && snapshot.details == self.sent_details {
            snapshot.details = None;
        } else if snapshot.details.is_some() {
            self.sent_details = snapshot.details.clone();
        }
        cx.emit(Body::ContextUsage {
            snapshot: Box::new(snapshot),
        });
        self.ask_again(cx);
    }

    fn ask_again(&mut self, cx: &mut Ctx) {
        if let Some(tag) = self.queued_tag.take() {
            let mid = self.in_turn();
            self.request_context(cx, mid, Some(tag));
            return;
        }
        if std::mem::take(&mut self.ctx_follow_up) && !self.ctx_off {
            // labelled by what Claude is doing NOW: when the next turn has started meanwhile, the
            // answer is that turn's running context, not the end of the one that asked for it
            let mid = self.in_turn();
            self.request_context(cx, mid, None);
        }
        self.ask_due(cx);
    }

    fn control_request(&mut self, v: &Value, cx: &mut Ctx) {
        let rid = s(v, "request_id").unwrap_or("").to_string();
        let req = v.get("request").cloned().unwrap_or(Value::Null);
        if s(&req, "subtype") != Some("can_use_tool") {
            cx.unmapped(
                &format!("control_request:{}", s(&req, "subtype").unwrap_or("?")),
                v,
            );
            cx.write(
                json!({"type": "control_response", "response": {"subtype": "error", "request_id": rid, "error": "unsupported control request"}})
                    .to_string()
                    + "\n",
            );
            return;
        }
        let name = s(&req, "tool_name").unwrap_or("tool").to_string();
        let input = req.get("input").cloned().unwrap_or(Value::Null);
        let suggestions = req
            .get("permission_suggestions")
            .cloned()
            .unwrap_or(Value::Null);
        let has_sugg = suggestions.as_array().is_some_and(|a| !a.is_empty());
        let mut options = vec![PermKind::AllowOnce];
        if has_sugg {
            options.push(PermKind::AllowAlways);
        }
        options.push(PermKind::RejectOnce);
        cx.emit(Body::PermissionRequest {
            id: rid.clone(),
            tool: name.clone(),
            title: describe(&name, &input),
            options,
        });
        let pp = PendingPerm {
            request_id: rid.clone(),
            input,
            suggestions,
        };
        match cx.policy {
            Policy::Bypass => self.answer(cx, pp, PermKind::AllowOnce, Decider::Policy),
            Policy::Ask => {
                self.perm_order.push(rid.clone());
                self.perms.insert(rid, pp);
            }
        }
    }

    fn answer(&mut self, cx: &mut Ctx, p: PendingPerm, option: PermKind, by: Decider) {
        let body = match option {
            PermKind::AllowOnce => json!({"behavior": "allow", "updatedInput": p.input}),
            PermKind::AllowAlways => {
                json!({"behavior": "allow", "updatedInput": p.input, "updatedPermissions": p.suggestions})
            }
            PermKind::RejectOnce | PermKind::RejectAlways => {
                json!({"behavior": "deny", "message": "denied from Muster"})
            }
        };
        cx.write(
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": p.request_id, "response": body}})
                .to_string()
                + "\n",
        );
        cx.emit(Body::PermissionDecided {
            id: p.request_id,
            option,
            by,
        });
    }
}

impl ClaudeStream {
    /// A `set_model` success: claude names the model it resolved the asked value to. A name that
    /// is not the asked model (or is not allowed) leaves the session's model unknown, so the
    /// session is ended; a success that names no model is taken as given. Either way the asked
    /// model is what every later turn must run.
    fn confirmed(
        &mut self,
        asked: &str,
        want: Option<&str>,
        got: Option<&str>,
    ) -> Result<Option<String>, SwitchError> {
        // what every later turn must run: the route's own promise when it differs from the value
        // sent (the route `haiku-5.5` is sent as the alias `haiku`, which any Haiku would meet)
        let want = want.unwrap_or(asked);
        let Some(got) = got.filter(|g| !g.trim().is_empty()) else {
            // the id it resolves to is learnt from the next turn's init, which must match it
            self.info.model_reported = None;
            self.expect = Some((want.to_string(), Expect::Switch));
            return Ok(None);
        };
        if muster_core::denylist::is_banned(got)
            || !model_matches(asked, got)
            || !model_matches(want, got)
        {
            let shown = if muster_core::denylist::is_banned(got) {
                muster_core::denylist::BANNED_PLACEHOLDER.to_string()
            } else {
                muster_core::sanitize::mask_trunc(got, 80)
            };
            return Err(SwitchError::Uncertain(format!(
                "claude confirmed {shown}, not {}, so the session was ended; start a new session",
                muster_core::sanitize::clean_trunc(want, 80)
            )));
        }
        let got = muster_core::sanitize::clean(got);
        self.info.model_reported = Some(got.clone());
        self.expect = Some((want.to_string(), Expect::Switch));
        Ok(Some(got))
    }

    /// Every turn's `system/init`, the first included, before anything of the turn is accepted:
    /// the model it names must not be of the denylisted family and must be the one the session
    /// runs (`expect`). Anything else, or an init that names no model, ends the session.
    /// Returns the model when the init is accepted.
    fn check_init(&mut self, v: &Value, cx: &mut Ctx) -> Option<String> {
        let Some(got) = s(v, "model").map(str::trim).filter(|g| !g.is_empty()) else {
            self.stop(cx, "claude names no model for this turn".into());
            return None;
        };
        if muster_core::denylist::is_banned(got) {
            let why = format!(
                "claude reports {} for this turn",
                muster_core::denylist::BANNED_PLACEHOLDER
            );
            self.stop(cx, why);
            return None;
        }
        let got = muster_core::sanitize::clean(got);
        match &self.expect {
            Some((want, from)) if !model_matches(want, &got) => {
                let why = format!(
                    "claude reports {} for this turn, not {}, {}",
                    muster_core::sanitize::mask_trunc(&got, 80),
                    muster_core::sanitize::clean_trunc(want, 80),
                    from.what()
                );
                self.stop(cx, why);
                return None;
            }
            Some(_) => {}
            None => self.expect = Some((got.clone(), Expect::FirstTurn)),
        }
        self.info.model_reported = Some(got.clone());
        Some(got)
    }

    /// The model a message of the turn names (`message.model`). One of the denylisted family ends
    /// the session, whoever wrote the message. A message of the main agent (no
    /// `parent_tool_use_id`) must also be on the model the session runs (`expect`): a turn that
    /// claude moved to another model after its init ends there. A subagent's message (it carries
    /// the `parent_tool_use_id` of the tool call that runs it, one the session has seen) may name
    /// the subagent's own model.
    /// Not held to `expect`: a message that names no model; claude's own messages, which name
    /// `<synthetic>` (an API error, an interruption; seen in the operator's transcripts); and the
    /// messages of a session whose model is not of Anthropic's families, a gateway route's, since
    /// the gateway answers with its upstream's own id (seen in the operator's transcripts:
    /// `rocco-qwen38-q4` on a `claude-rocco-...` route). There the init and the fallback notices
    /// are what is checked.
    fn message_model_allowed(
        &mut self,
        model: Option<&Value>,
        parent: Option<&str>,
        cx: &mut Ctx,
    ) -> bool {
        let got = model.and_then(Value::as_str).map(str::trim).unwrap_or("");
        if muster_core::denylist::is_banned(got) {
            let why = format!(
                "claude reports {} for a message of this turn",
                muster_core::denylist::BANNED_PLACEHOLDER
            );
            self.stop(cx, why);
            return false;
        }
        // a subagent runs in a tool call the session has seen (claude writes the assistant message
        // that holds a tool_use when that block ends, before the tool runs); a parent that names
        // no such call makes no subagent of a main-agent message
        let subagent = parent.is_some_and(|p| !p.trim().is_empty() && self.tools.contains(p));
        if subagent || got.is_empty() || got == SYNTHETIC {
            return true;
        }
        let why = match &self.expect {
            Some((want, from)) if is_claude_family(want) && !model_matches(want, got) => format!(
                "claude reports {} for a message of this turn, not {}, {}",
                muster_core::sanitize::mask_trunc(got, 80),
                muster_core::sanitize::clean_trunc(want, 80),
                from.what()
            ),
            _ => return true,
        };
        self.stop(cx, why);
        false
    }

    /// A notice that claude moved the turn off the model it was on: `system/model_fallback`
    /// (repeated overloads, a server error, an unknown, refused or blocked model, once a fallback
    /// model is configured), `model_consent_fallback` (a consent gate swapped the model) or
    /// `model_refusal_fallback` (a refusal retried on another model). The model it falls back to
    /// must be the one the session runs, else the session ends with a plain error; one of the
    /// denylisted family, or a notice that names no model, ends it too. The shape is the one in
    /// the installed claude 2.1.325 and in the 2.1.280 tree (read in their code, not run):
    /// `{"type":"system","subtype":"model_fallback","uuid":..,"trigger":"overloaded",
    /// "original_model":..,"fallback_model":..,"content":..,"session_id":..}`. It carries no
    /// `parent_tool_use_id`, so every such notice is taken as the session's.
    fn fallback(&mut self, v: &Value, sub: &str, cx: &mut Ctx) {
        if muster_core::denylist::is_banned(&v.to_string()) {
            let why = format!(
                "claude fell back to {} for this turn",
                muster_core::denylist::BANNED_PLACEHOLDER
            );
            return self.stop(cx, why);
        }
        let Some(got) = s(v, "fallback_model")
            .map(str::trim)
            .filter(|g| !g.is_empty())
        else {
            return self.stop(
                cx,
                "claude fell back to a model it does not name for this turn".into(),
            );
        };
        match &self.expect {
            Some((want, from)) if !model_matches(want, got) => {
                let why = format!(
                    "claude fell back to {} for this turn ({}), not {}, {}",
                    muster_core::sanitize::mask_trunc(got, 80),
                    muster_core::sanitize::clean_trunc(
                        s(v, "trigger").or_else(|| s(v, "choice")).unwrap_or(sub),
                        40
                    ),
                    muster_core::sanitize::clean_trunc(want, 80),
                    from.what()
                );
                self.stop(cx, why)
            }
            _ => cx.unmapped(&format!("system:{sub}"), v),
        }
    }

    /// The first accepted init starts the session.
    fn session_started(&mut self, v: &Value, cx: &mut Ctx) {
        if let Some(want) = &self.resume_id {
            let got = s(v, "session_id").unwrap_or("");
            if got != want {
                let why = format!(
                    "claude started conversation {} instead of resuming {}",
                    muster_core::sanitize::clean_trunc(got, 40),
                    muster_core::sanitize::clean_trunc(want, 40)
                );
                return self.stop(cx, why);
            }
        }
        self.started = true;
        self.info.agent_session_id = s(v, "session_id").map(str::to_string);
        let count = |k: &str| v.get(k).and_then(Value::as_array).map(Vec::len);
        self.info.capabilities = json!({
            "claude_code_version": s(v, "claude_code_version"),
            "permission_mode": s(v, "permissionMode"),
            "api_key_source": s(v, "apiKeySource"),
            "tools": count("tools"), "mcp_servers": count("mcp_servers"),
            "slash_commands": count("slash_commands"), "skills": count("skills"),
        });
        cx.emit(Body::SessionStarted {
            agent: self.agent.clone(),
            build: self.build.clone(),
            route: self.route.clone(),
            model_reported: self.info.model_reported.clone(),
            agent_session_id: self.info.agent_session_id.clone(),
            capabilities: self.info.capabilities.clone(),
        });
    }

    /// End the session with a plain error: the host kills claude, whatever it still writes is
    /// dropped, and every later prompt is refused.
    fn stop(&mut self, cx: &mut Ctx, why: String) {
        let msg = format!("{why}; the session was stopped, nothing more was sent");
        cx.error(ErrorKind::Agent, &msg, false);
        self.drift = Some(msg);
    }
}

impl Proto for ClaudeStream {
    fn create(spec: &LaunchSpec) -> Self {
        ClaudeStream {
            agent: spec.agent.clone(),
            build: spec.build.clone(),
            route: spec.route.clone(),
            started: false,
            info: SessionInfo::default(),
            outstanding: 0,
            open: HashMap::new(),
            streamed: HashSet::new(),
            tools: HashSet::new(),
            ctx_used: None,
            call_usage: None,
            turn_writes: (0, Some(0)),
            message_ids: HashMap::new(),
            message_order: VecDeque::new(),
            main_call: None,
            cleared_calls: VecDeque::new(),
            tool_bytes: 0,
            prev_total_cost: 0.0,
            perms: HashMap::new(),
            perm_order: Vec::new(),
            next_ctl: 0,
            turns: spec.turns_before,
            next_ctx: 0,
            ctx_follow_up: false,
            pending_ctx: None,
            ctx_off: false,
            ctx_noted: false,
            ctx_due: None,
            ctx_asked: None,
            call_stop: None,
            switching: None,
            drift: None,
            expect: spec
                .expect_model
                .clone()
                .filter(|m| !m.trim().is_empty())
                .map(|m| (m, Expect::Route)),
            ctl_waiting: None,
            sent_details: None,
            resume_id: spec.resume_id.clone(),
            queued_tag: None,
        }
    }

    // Claude says nothing until the first user frame, so there is no handshake to wait for.
    fn begin(&mut self, _cx: &mut Ctx) {}

    fn frame(&mut self, f: Frame, cx: &mut Ctx) {
        let v = match f {
            Frame::Other(v) => v,
            Frame::Notification { method, params } => {
                return cx.unmapped(&format!("notification:{method}"), &params)
            }
            Frame::Request { method, params, .. } => {
                return cx.unmapped(&format!("request:{method}"), &params)
            }
            Frame::Response { id, .. } => return cx.unmapped("response", &json!({"id": id})),
        };
        // After a drift the session is over: whatever claude had already written on the wrong
        // model (the rest of that turn) is dropped, so none of it reaches the consumer.
        if self.drift.is_some() {
            return;
        }
        match s(&v, "type") {
            Some("system") => match s(&v, "subtype") {
                Some("init") => {
                    // checked before it is accepted, the first turn's included
                    if self.check_init(&v, cx).is_some() && !self.started {
                        self.session_started(&v, cx);
                    }
                }
                Some(
                    sub @ ("model_fallback" | "model_consent_fallback" | "model_refusal_fallback"),
                ) => self.fallback(&v, sub, cx),
                Some("compact_boundary") => self.compact_boundary(&v, cx),
                other => cx.unmapped(&format!("system:{}", other.unwrap_or("?")), &v),
            },
            Some("stream_event") => {
                let ev = v.get("event").cloned().unwrap_or(Value::Null);
                self.stream_event(&ev, s(&v, "parent_tool_use_id"), cx)
            }
            Some("assistant") => self.assistant(&v, cx),
            Some("user") => self.user(&v, cx),
            Some("result") => self.result(&v, cx),
            Some("rate_limit_event") => {
                let i = v.get("rate_limit_info").cloned().unwrap_or(Value::Null);
                if let (Some(w), Some(u)) = (
                    s(&i, "rateLimitType"),
                    i.get("utilization").and_then(Value::as_f64),
                ) {
                    cx.emit(Body::RateLimit {
                        window: w.to_string(),
                        used_pct: (u * 1000.0).round() / 10.0,
                        resets_at: n(&i, "resetsAt"),
                    });
                } else {
                    cx.unmapped("rate_limit_event", &v);
                }
            }
            Some("control_request") => self.control_request(&v, cx),
            Some("control_response") => {
                let r = v.get("response").cloned().unwrap_or(Value::Null);
                let rid = s(&r, "request_id");
                if let Some(rid) =
                    rid.filter(|i| i.starts_with("muster-ctx-") || i.starts_with("muster-mcp-"))
                {
                    return self.context_answer(rid, &r, cx);
                }
                if rid.is_some() && rid == self.ctl_waiting.as_deref() {
                    self.ctl_waiting = None;
                    return cx.control_done(match s(&r, "subtype") {
                        Some("success") => Ok(r.get("response").cloned().unwrap_or(Value::Null)),
                        _ => Err(format!(
                            "claude refused: {}",
                            muster_core::sanitize::mask_trunc(
                                s(&r, "error").unwrap_or("rejected"),
                                160
                            )
                        )),
                    });
                }
                let waited = self
                    .switching
                    .as_ref()
                    .is_some_and(|(id, _, _)| rid == Some(id.as_str()));
                if waited {
                    // the answer to the switch being waited on, and only that one
                    let (_, asked, want) = self.switching.take().expect("waited");
                    return match s(&r, "subtype") {
                        Some("success") => {
                            let got = r.pointer("/response/model").and_then(Value::as_str);
                            let r = self.confirmed(&asked, want.as_deref(), got);
                            cx.switch_done(r)
                        }
                        _ => cx.switch_done(Err(SwitchError::Refused(format!(
                            "claude refused the model: {}",
                            muster_core::sanitize::mask_trunc(
                                s(&r, "error").unwrap_or("rejected"),
                                120
                            )
                        )))),
                    };
                }
                if s(&r, "subtype") == Some("error") {
                    cx.error(
                        ErrorKind::Agent,
                        &format!(
                            "claude refused a control request: {}",
                            s(&r, "error").unwrap_or("?")
                        ),
                        false,
                    );
                } else {
                    cx.unmapped("control_response", &v);
                }
            }
            other => cx.unmapped(other.unwrap_or("no_type"), &v),
        }
    }

    fn command(&mut self, c: Command, cx: &mut Ctx) {
        if self.drift.is_some()
            && matches!(
                c,
                Command::Prompt { .. } | Command::Steer { .. } | Command::SetModel { .. }
            )
        {
            return cx.error(
                ErrorKind::Agent,
                "the session was stopped; nothing was sent",
                false,
            );
        }
        match c {
            // A second user frame is queued by Claude until the running turn ends.
            Command::Prompt { text } | Command::Steer { text } => {
                self.outstanding += 1;
                cx.write(
                    json!({"type": "user", "message": {"role": "user", "content": text}})
                        .to_string()
                        + "\n",
                );
            }
            Command::Cancel => {
                for id in std::mem::take(&mut self.perm_order) {
                    if let Some(p) = self.perms.remove(&id) {
                        self.answer(cx, p, PermKind::RejectOnce, Decider::User);
                    }
                }
                cx.sigint();
            }
            Command::PermissionResponse { id, option } => match self.perms.remove(&id) {
                Some(p) => {
                    self.perm_order.retain(|x| x != &id);
                    self.answer(cx, p, option, Decider::User)
                }
                None => cx.error(
                    ErrorKind::Protocol,
                    &format!("no pending permission request {id}"),
                    false,
                ),
            },
            Command::SetModel { model } => {
                self.next_ctl += 1;
                cx.write(
                    json!({"type": "control_request", "request_id": format!("muster-{}", self.next_ctl),
                        "request": {"subtype": "set_model", "model": model}})
                    .to_string()
                        + "\n",
                );
            }
            Command::ContextUsage => {
                let mid = self.outstanding > 0;
                self.request_context(cx, mid, None)
            }
            Command::ContextRequest { id } => {
                let mid = self.outstanding > 0;
                self.request_context(cx, mid, Some(id))
            }
            Command::Close => {}
        }
    }

    fn switch_model(&mut self, model: String, expect: Option<String>, cx: &mut Ctx) {
        if self.switching.is_some() {
            return cx.switch_done(Err(SwitchError::Refused(
                "a model switch is already in progress".into(),
            )));
        }
        // The switch completes when Claude answers this request, not when it is written.
        self.command(
            Command::SetModel {
                model: model.clone(),
            },
            cx,
        );
        self.switching = Some((format!("muster-{}", self.next_ctl), model, expect));
    }

    fn abandon_switch(&mut self) {
        self.switching = None;
    }

    fn abandon_control(&mut self) {
        self.ctl_waiting = None;
    }

    fn control(&mut self, req: Value, cx: &mut Ctx) {
        if self.drift.is_some() {
            return cx.control_done(Err("the session was stopped; nothing was sent".into()));
        }
        if let Err(e) = allowed_control(&req) {
            return cx.control_done(Err(e));
        }
        self.next_ctl += 1;
        let id = format!("muster-ctl-{}", self.next_ctl);
        cx.write(
            json!({"type": "control_request", "request_id": id, "request": req}).to_string() + "\n",
        );
        self.ctl_waiting = Some(id);
    }

    fn ready(&self) -> bool {
        true
    }

    fn fatal(&self) -> Option<String> {
        self.drift.clone()
    }

    fn in_turn(&self) -> bool {
        self.outstanding > 0
    }

    fn info(&self) -> SessionInfo {
        self.info.clone()
    }

    fn deadline(&self) -> Option<Instant> {
        match &self.pending_ctx {
            Some(p) => Some(p.deadline),
            None => self.ctx_due,
        }
    }

    fn on_deadline(&mut self, cx: &mut Ctx) {
        let Some(p) = &self.pending_ctx else {
            return self.ask_due(cx);
        };
        if p.deadline > Instant::now() {
            return;
        }
        if p.ctx.is_some() {
            // the MCP answer did not come in time: the snapshot goes out without it
            self.finish_context(cx);
        } else if p.tag.is_some() {
            // a request asked by id that got no answer: its asker learns that (no notice for the
            // session, and later breakdowns are still asked for)
            self.pending_ctx = None;
            self.ask_again(cx);
        } else {
            self.context_unavailable("no answer", cx);
        }
    }

    fn on_exit(&mut self, cx: &mut Ctx) {
        let mut open: Vec<_> = self.open.drain().collect();
        open.sort_by_key(|(i, _)| *i);
        for (_, role) in open {
            cx.emit(Body::MessageEnd { role });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(expect: Option<&str>) -> LaunchSpec {
        let mut s = LaunchSpec::new("claude", "standard", "s-1", std::env::temp_dir(), vec![]);
        s.expect_model = expect.map(str::to_string);
        s
    }

    #[test]
    fn compaction_evidence_uses_only_explicit_members_and_cleared_counts() {
        let spec = spec(None);
        let mut c = ClaudeStream::create(&spec);
        let mut cx = Ctx::new(&spec);
        let id = "00000001-0000-0000-0000-000000000000";
        c.turns = 3;
        c.outstanding = 1;
        c.frame(
            Frame::Other(json!({"type":"assistant","uuid":id,"message":{"id":"msg","content":[]}})),
            &mut cx,
        );
        c.frame(Frame::Other(json!({"type":"system","subtype":"compact_boundary","compact_metadata":{
            "pre_tokens":100,"post_tokens":40,"trigger":"auto","messages_summarized":2,
            "preserved_messages":{"uuids":[id],"all_uuids":[id,"unknown"]},"user_context":"secret"
        }})), &mut cx);
        let row = serde_json::to_value(&cx.events[0]).unwrap();
        assert_eq!(row["before"], 100);
        assert_eq!(row["after"], 40);
        assert_eq!(
            row["evidence"]["matched"],
            json!([{"turn":4,"kind":"assistant","count":1}])
        );
        assert_eq!(row["evidence"]["preserved_messages"], 2);
        assert!(!row.to_string().contains("secret") && !row.to_string().contains(id));
        let m = json!({"applied_edits":[{"type":"clear_tool_uses_20250919","cleared_tool_uses":2,"cleared_input_tokens":500},{"type":"other","secret":"secret"}]});
        for frame in [
            json!({"type":"stream_event","event":{"type":"message_start","message":{"id":"msg"}}}),
            json!({"type":"stream_event","event":{"type":"message_delta","context_management":m}}),
            json!({"type":"assistant","message":{"id":"msg","content":[],"context_management":m}}),
            json!({"type":"assistant","parent_tool_use_id":"subagent","message":{"id":"sub","content":[],"context_management":m}}),
        ] {
            c.frame(Frame::Other(frame), &mut cx);
        }
        assert_eq!(cx.events.len(), 2);
        let row = serde_json::to_value(&cx.events[1]).unwrap();
        assert_eq!(row["cleared"]["tool_uses"], 2);
        assert_eq!(row["cleared"]["tool_input_tokens"], 500);
        assert!(!row.to_string().contains("secret"));
    }

    /// An init that names no model (or an empty one) cannot be checked, so it is never accepted:
    /// the session ends, with or without a route, and it never counts as started.
    #[test]
    fn an_init_that_names_no_model_ends_the_session() {
        for expect in [None, Some("haiku-5.5")] {
            for init in [
                json!({"type": "system", "subtype": "init", "session_id": "x"}),
                json!({"type": "system", "subtype": "init", "session_id": "x", "model": " "}),
            ] {
                let sp = spec(expect);
                let mut p = ClaudeStream::create(&sp);
                let mut cx = Ctx::new(&sp);
                p.frame(Frame::Other(init.clone()), &mut cx);
                assert!(p.fatal().is_some(), "{expect:?} {init}");
                assert!(
                    !cx.events
                        .iter()
                        .any(|e| matches!(e.body, Body::SessionStarted { .. })),
                    "{expect:?} {init}: {:?}",
                    cx.events
                );
                assert!(
                    cx.events
                        .iter()
                        .any(|e| matches!(&e.body, Body::Error { message, .. }
                        if message.contains("names no model") && message.contains("stopped"))),
                    "{expect:?} {init}: {:?}",
                    cx.events
                );
            }
        }
    }

    /// A session on `haiku-5.5` whose first init (claude-haiku-5-5) was accepted, then `frames`.
    fn after_init(frames: &[Value]) -> (ClaudeStream, Ctx) {
        let sp = spec(Some("haiku-5.5"));
        let mut p = ClaudeStream::create(&sp);
        let mut cx = Ctx::new(&sp);
        let init = json!({"type": "system", "subtype": "init", "session_id": "x", "model": "claude-haiku-5-5"});
        p.frame(Frame::Other(init), &mut cx);
        assert!(p.fatal().is_none());
        for f in frames {
            p.frame(Frame::Other(f.clone()), &mut cx);
        }
        (p, cx)
    }

    /// claude's own messages name `<synthetic>` (an API error it writes itself): they are no model
    /// substitution, and the session goes on.
    #[test]
    fn claude_s_own_synthetic_messages_go_on() {
        let msg = json!({"type": "assistant", "parent_tool_use_id": null, "message": {"id": "m1",
            "model": SYNTHETIC, "content": [{"type": "text", "text": "API Error: 529 overloaded"}]}});
        let (p, cx) = after_init(&[msg]);
        assert!(p.fatal().is_none(), "{:?}", cx.events);
        assert!(cx
            .events
            .iter()
            .any(|e| matches!(&e.body, Body::Chunk { text, .. } if text.contains("529"))));
    }

    /// A main-agent message on another model is not let through by a `parent_tool_use_id` that
    /// names no tool call of the session; one that names a seen call is a subagent's and goes on.
    #[test]
    fn only_a_parent_the_session_saw_makes_a_subagent_message() {
        let tool = json!({"type": "assistant", "message": {"id": "m1", "model": "claude-haiku-5-5",
            "content": [{"type": "tool_use", "id": "toolu_9", "name": "Agent", "input": {}}]}});
        let msg = |parent: &str| {
            json!({"type": "assistant", "parent_tool_use_id": parent, "message": {"id": "m2",
                "model": "claude-sonnet-5-5", "content": [{"type": "text", "text": "x"}]}})
        };
        let (p, cx) = after_init(&[tool.clone(), msg("toolu_9")]);
        assert!(p.fatal().is_none(), "{:?}", cx.events);
        for bogus in ["toolu_unseen", " "] {
            let (p, _) = after_init(&[tool.clone(), msg(bogus)]);
            assert!(
                p.fatal()
                    .is_some_and(|m| m.contains("claude-sonnet-5-5") && m.contains("haiku-5.5")),
                "{bogus:?}"
            );
        }
    }

    /// Every fallback notice is checked: one that names no model ends the session, one back onto
    /// the session's own model goes on.
    #[test]
    fn fallback_notices_name_the_model_the_turn_must_keep() {
        for sub in [
            "model_fallback",
            "model_consent_fallback",
            "model_refusal_fallback",
        ] {
            let quiet =
                json!({"type": "system", "subtype": sub, "original_model": "claude-haiku-5-5"});
            let (p, cx) = after_init(&[quiet]);
            assert!(
                p.fatal().is_some_and(|m| m.contains("does not name")),
                "{sub}: {:?}",
                cx.events
            );
            let other =
                json!({"type": "system", "subtype": sub, "fallback_model": "claude-haiku-4-5"});
            let (p, _) = after_init(&[other]);
            assert!(
                p.fatal()
                    .is_some_and(|m| m.contains("claude-haiku-4-5") && m.contains("haiku-5.5")),
                "{sub}"
            );
            let back =
                json!({"type": "system", "subtype": sub, "fallback_model": "claude-haiku-5-5"});
            let (p, cx) = after_init(&[back]);
            assert!(p.fatal().is_none(), "{sub}: {:?}", cx.events);
        }
    }

    fn ctx_ok(id: &str, inner: Value) -> Value {
        json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": inner}})
    }

    fn writes_of(cx: &Ctx) -> Vec<Value> {
        cx.writes
            .iter()
            .map(|w| serde_json::from_str(w).unwrap())
            .collect()
    }

    /// muster's control requests: only `mcp_toggle {serverName, enabled}` is written; its answer (and
    /// only its own) resolves it; a refusal is a plain error and never fails the session.
    #[test]
    fn only_mcp_toggle_is_sent_and_its_own_answer_resolves_it() {
        let (mut p, mut cx) = after_init(&[]);
        for bad in [
            json!({"subtype": "set_permission_mode", "mode": "bypassPermissions"}),
            json!({"subtype": "mcp_toggle", "serverName": "openalex"}),
            json!({"subtype": "mcp_toggle", "serverName": "openalex", "enabled": true, "x": 1}),
            json!({"subtype": "mcp_toggle", "serverName": " ", "enabled": true}),
        ] {
            cx.writes.clear();
            p.control(bad.clone(), &mut cx);
            assert!(cx.writes.is_empty(), "{bad}");
            assert!(cx.control.take().is_some_and(|r| r.is_err()), "{bad}");
        }
        p.control(
            json!({"subtype": "mcp_toggle", "serverName": "openalex", "enabled": false}),
            &mut cx,
        );
        let w = writes_of(&cx);
        let id = w[0]["request_id"].as_str().unwrap().to_string();
        assert!(id.starts_with("muster-ctl-"));
        assert_eq!(w[0]["request"]["serverName"], "openalex");
        assert!(cx.control.is_none(), "waits for the answer");
        // another id's answer does not resolve it
        p.frame(Frame::Other(ctx_ok("muster-99", json!({}))), &mut cx);
        assert!(cx.control.is_none());
        p.frame(Frame::Other(ctx_ok(&id, json!({}))), &mut cx);
        assert_eq!(cx.control.take(), Some(Ok(json!({}))));
        p.control(
            json!({"subtype": "mcp_toggle", "serverName": "nope", "enabled": true}),
            &mut cx,
        );
        let id2 = writes_of(&cx).last().unwrap()["request_id"]
            .as_str()
            .unwrap()
            .to_string();
        let refused = json!({"type": "control_response", "response": {"subtype": "error",
            "request_id": id2, "error": "Server not found: nope"}});
        p.frame(Frame::Other(refused), &mut cx);
        assert!(cx
            .control
            .take()
            .is_some_and(|r| r.unwrap_err().contains("not found")));
        assert!(p.fatal().is_none());
    }

    /// A restart must resume its conversation: an init that names another conversation stops the
    /// session (the agent lost the history), the resumed one goes on.
    #[test]
    fn a_restart_that_starts_another_conversation_is_stopped() {
        let init = |sid: &str| json!({"type": "system", "subtype": "init", "model": "claude-haiku-5-5", "session_id": sid});
        let mut s = spec(Some("haiku-5.5"));
        s.resume_id = Some("aaaa".into());
        let mut p = ClaudeStream::create(&s);
        let mut cx = Ctx::new(&s);
        p.frame(Frame::Other(init("bbbb")), &mut cx);
        assert!(p.fatal().is_some_and(|m| m.contains("instead of resuming")));
        let mut p = ClaudeStream::create(&s);
        let mut cx = Ctx::new(&s);
        p.frame(Frame::Other(init("aaaa")), &mut cx);
        assert!(p.fatal().is_none());
    }

    /// A restarted process numbers its snapshots after the turns the session already ran.
    #[test]
    fn a_restart_numbers_snapshots_after_earlier_turns() {
        let mut s = spec(Some("haiku-5.5"));
        s.turns_before = 4;
        let p = ClaudeStream::create(&s);
        assert_eq!(p.turns, 4);
    }

    /// A context request never shares an id with a `set_model` switch being waited on: its
    /// answers (a refusal included) neither resolve the switch nor fail the session, and the
    /// switch's own answer still resolves it.
    #[test]
    fn context_ids_never_collide_with_a_pending_switch() {
        let (mut p, mut cx) = after_init(&[]);
        p.switch_model("sonnet".into(), None, &mut cx);
        p.command(Command::ContextUsage, &mut cx);
        let ids: Vec<String> = writes_of(&cx)
            .iter()
            .map(|w| w["request_id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(ids, ["muster-1", "muster-ctx-1", "muster-mcp-1"]);
        cx.events.clear();
        // claude refuses the context request: the switch is still waited on, nothing fails
        let refusal = json!({"type": "control_response", "response": {"subtype": "error",
            "request_id": "muster-ctx-1", "error": "Unsupported control request subtype: get_context_usage"}});
        p.frame(Frame::Other(refusal), &mut cx);
        assert!(cx.switch.is_none(), "the refusal resolved the switch");
        assert!(p.fatal().is_none());
        assert!(
            !cx.events
                .iter()
                .any(|e| matches!(e.body, Body::Error { .. })),
            "{:?}",
            cx.events
        );
        // a late answer to the other request of the pair is dropped quietly
        p.frame(
            Frame::Other(ctx_ok("muster-mcp-1", json!({"mcpServers": []}))),
            &mut cx,
        );
        assert!(cx.switch.is_none());
        // the switch's own answer still resolves it
        p.frame(
            Frame::Other(ctx_ok("muster-1", json!({"model": "claude-sonnet-5-5"}))),
            &mut cx,
        );
        assert!(matches!(cx.switch, Some(Ok(Some(ref m))) if m == "claude-sonnet-5-5"));
    }

    /// The `mcp_status` answer is waited for once the context answer is in, and no longer: at the
    /// deadline the snapshot goes out without it. An answer that never comes drops the request
    /// (one notice) and the next turn does not ask again.
    #[test]
    fn the_snapshot_waits_for_mcp_status_only_until_the_deadline() {
        let (mut p, mut cx) = after_init(&[]);
        p.command(Command::ContextUsage, &mut cx);
        cx.events.clear();
        let inner = json!({"categories": [{"name": "MCP tools (deferred)", "tokens": 9, "kind": "deferred"}],
            "totalTokens": 5, "maxTokens": 200000, "mcpTools": [], "messageBreakdown": {}});
        p.frame(Frame::Other(ctx_ok("muster-ctx-1", inner)), &mut cx);
        assert!(cx.events.is_empty(), "held for mcp_status");
        let at = p.deadline().expect("a deadline");
        assert!(at <= Instant::now() + MCP_WAIT, "the wait is at most 3 s");
        p.on_deadline(&mut cx); // not yet
        assert!(cx.events.is_empty());
        p.pending_ctx.as_mut().unwrap().deadline = Instant::now();
        p.on_deadline(&mut cx);
        let snap = cx
            .events
            .iter()
            .find_map(|e| match &e.body {
                Body::ContextUsage { snapshot } => Some(snapshot),
                _ => None,
            })
            .expect("the snapshot");
        // the id is derived from the name when claude gives none
        assert_eq!(snap.categories[0].id, "mcp_tools_deferred");
        assert_eq!(snap.mcp.tokens_deferred, 9);
        assert!(p.deadline().is_none());

        // never answered
        cx.events.clear();
        p.command(Command::ContextUsage, &mut cx);
        p.pending_ctx.as_mut().unwrap().deadline = Instant::now();
        p.on_deadline(&mut cx);
        assert_eq!(
            cx.events
                .iter()
                .filter(|e| matches!(e.body, Body::Notice { .. }))
                .count(),
            1
        );
        assert!(p.ctx_off && p.deadline().is_none() && p.fatal().is_none());
        let before = cx.writes.len();
        p.frame(
            Frame::Other(json!({"type": "result", "subtype": "success", "is_error": false, "stop_reason": "end_turn"})),
            &mut cx,
        );
        assert_eq!(
            cx.writes.len(),
            before,
            "no automatic request after a failure"
        );
    }

    /// A snapshot keeps the turn it was asked for. When another turn ends while the request of
    /// the one before still waits (here for `mcp_status`), that snapshot goes out as its own turn
    /// and a follow-up request is made for the later one: neither is dropped or mislabelled.
    #[test]
    fn a_pending_snapshot_keeps_its_turn_and_a_later_turn_is_asked_again() {
        let result = json!({"type": "result", "subtype": "success", "is_error": false, "stop_reason": "end_turn"});
        let inner = |total: u64| json!({"categories": [], "totalTokens": total, "maxTokens": 1000, "mcpTools": [], "messageBreakdown": {}});
        let (mut p, mut cx) = after_init(&[]);
        p.frame(Frame::Other(result.clone()), &mut cx); // turn 1: asks (muster-ctx-1)
        p.frame(Frame::Other(ctx_ok("muster-ctx-1", inner(10))), &mut cx); // waits for mcp_status
        p.frame(Frame::Other(result), &mut cx); // turn 2 ends while turn 1's request waits
        cx.events.clear();
        p.frame(
            Frame::Other(ctx_ok("muster-mcp-1", json!({"mcpServers": []}))),
            &mut cx,
        );
        let turns = |cx: &Ctx| -> Vec<(u32, u64)> {
            cx.events
                .iter()
                .filter_map(|e| match &e.body {
                    Body::ContextUsage { snapshot } => Some((snapshot.turn, snapshot.total)),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(
            turns(&cx),
            [(1, 10)],
            "turn 1's answer is turn 1's snapshot"
        );
        let ids: Vec<String> = writes_of(&cx)
            .iter()
            .filter_map(|w| w["request_id"].as_str().map(str::to_string))
            .collect();
        assert!(
            ids.contains(&"muster-ctx-2".to_string()),
            "a follow-up for turn 2: {ids:?}"
        );
        cx.events.clear();
        p.frame(Frame::Other(ctx_ok("muster-ctx-2", inner(20))), &mut cx);
        p.frame(
            Frame::Other(ctx_ok("muster-mcp-2", json!({"mcpServers": []}))),
            &mut cx,
        );
        assert_eq!(turns(&cx), [(2, 20)]);
    }

    fn ctx_asks(cx: &Ctx) -> Vec<String> {
        writes_of(cx)
            .iter()
            .filter(|w| w["request"]["subtype"] == "get_context_usage")
            .map(|w| w["request_id"].as_str().unwrap().to_string())
            .collect()
    }

    fn snapshots(cx: &Ctx) -> Vec<(u32, u64)> {
        cx.events
            .iter()
            .filter_map(|e| match &e.body {
                Body::ContextUsage { snapshot } => Some((snapshot.turn, snapshot.total)),
                _ => None,
            })
            .collect()
    }

    /// While a turn runs, the breakdown is asked for again after each API call that goes on to a
    /// tool and after each tool result (claude answers mid-turn with no model call, PROVEN 2.1.325),
    /// at most one request in flight and at most one per MID_TURN_GAP; a wish inside the gap waits
    /// for it (the deadline), a subagent's call asks nothing, and the turn's end still gets its own
    /// snapshot after the mid-turn one.
    #[test]
    fn a_running_turn_asks_for_the_breakdown_after_calls_and_tool_results_throttled() {
        let (mut p, mut cx) = after_init(&[]);
        p.command(Command::Prompt { text: "go".into() }, &mut cx);
        let call = |stop: &str| {
            [
                json!({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "m", "model": "claude-haiku-5-5",
                    "usage": {"input_tokens": 3, "cache_read_input_tokens": 1000}}}}),
                json!({"type": "stream_event", "event": {"type": "message_delta", "delta": {"stop_reason": stop},
                    "usage": {"input_tokens": 3, "cache_read_input_tokens": 1000, "output_tokens": 5}}}),
                json!({"type": "stream_event", "event": {"type": "message_stop"}}),
            ]
        };
        for f in call("tool_use") {
            p.frame(Frame::Other(f), &mut cx);
        }
        assert_eq!(
            ctx_asks(&cx),
            ["muster-ctx-1"],
            "asked after the call that goes on to a tool"
        );
        p.frame(
            Frame::Other(ctx_ok(
                "muster-ctx-1",
                json!({"totalTokens": 100, "maxTokens": 1000}),
            )),
            &mut cx,
        );
        p.frame(
            Frame::Other(ctx_ok("muster-mcp-1", json!({"mcpServers": []}))),
            &mut cx,
        );
        assert_eq!(
            snapshots(&cx),
            [(1, 100)],
            "a mid-turn snapshot is the running turn's"
        );
        // the tool result comes at once: inside the gap, so it waits for the deadline
        let result = json!({"type": "user", "parent_tool_use_id": null, "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "ok"}]}});
        p.frame(Frame::Other(result), &mut cx);
        assert_eq!(ctx_asks(&cx).len(), 1, "throttled");
        let due = p.deadline().expect("a later request is due");
        assert!(due > Instant::now() + MID_TURN_GAP / 2, "due after the gap");
        // a subagent's call asks nothing (its context is not the session's)
        p.frame(
            Frame::Other(json!({"type": "stream_event", "parent_tool_use_id": "t1",
            "event": {"type": "message_stop"}})),
            &mut cx,
        );
        p.ctx_due = Some(Instant::now());
        p.on_deadline(&mut cx);
        assert_eq!(ctx_asks(&cx), ["muster-ctx-1", "muster-ctx-2"]);
        // the turn ends while the mid-turn request waits: its answer is the turn's, then the
        // turn's end is asked for once more
        for f in call("end_turn") {
            p.frame(Frame::Other(f), &mut cx);
        }
        assert_eq!(
            ctx_asks(&cx).len(),
            2,
            "the last call (end_turn) does not ask: the result will"
        );
        p.frame(Frame::Other(json!({"type": "result", "subtype": "success", "is_error": false, "stop_reason": "end_turn"})), &mut cx);
        p.frame(
            Frame::Other(ctx_ok(
                "muster-ctx-2",
                json!({"totalTokens": 150, "maxTokens": 1000}),
            )),
            &mut cx,
        );
        p.frame(
            Frame::Other(ctx_ok("muster-mcp-2", json!({"mcpServers": []}))),
            &mut cx,
        );
        assert_eq!(
            ctx_asks(&cx),
            ["muster-ctx-1", "muster-ctx-2", "muster-ctx-3"],
            "the turn's end is asked for"
        );
        p.frame(
            Frame::Other(ctx_ok(
                "muster-ctx-3",
                json!({"totalTokens": 160, "maxTokens": 1000}),
            )),
            &mut cx,
        );
        p.frame(
            Frame::Other(ctx_ok("muster-mcp-3", json!({"mcpServers": []}))),
            &mut cx,
        );
        assert_eq!(snapshots(&cx), [(1, 100), (1, 150), (1, 160)]);
        // between turns nothing is due
        assert!(p.deadline().is_none());
        p.frame(
            Frame::Other(json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t9", "content": "late"}]}})),
            &mut cx,
        );
        assert_eq!(ctx_asks(&cx).len(), 3, "no mid-turn request outside a turn");
    }

    /// Astra's frame order: a mid-turn request of turn 1 is still unanswered when turn 1 ends (its
    /// end is deferred) and turn 2 starts; the answer then comes. The deferred request is written
    /// while turn 2 runs, so what Claude answers is turn 2's context: it is labelled turn 2 (asked
    /// mid-turn), never turn 1's end, and turn 2's own end is still asked for after its result.
    #[test]
    fn a_deferred_request_sent_during_the_next_turn_is_that_turns() {
        let (mut p, mut cx) = after_init(&[]);
        let result = json!({"type": "result", "subtype": "success", "is_error": false, "stop_reason": "end_turn"});
        let tool_call = [
            json!({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "m", "model": "claude-haiku-5-5",
                "usage": {"input_tokens": 3, "cache_read_input_tokens": 1000}}}}),
            json!({"type": "stream_event", "event": {"type": "message_delta", "delta": {"stop_reason": "tool_use"},
                "usage": {"output_tokens": 5}}}),
            json!({"type": "stream_event", "event": {"type": "message_stop"}}),
        ];
        let answer = |p: &mut ClaudeStream, cx: &mut Ctx, n: u32, total: u64| {
            p.frame(
                Frame::Other(ctx_ok(
                    &format!("muster-ctx-{n}"),
                    json!({"totalTokens": total, "maxTokens": 1000}),
                )),
                cx,
            );
            p.frame(
                Frame::Other(ctx_ok(
                    &format!("muster-mcp-{n}"),
                    json!({"mcpServers": []}),
                )),
                cx,
            );
        };
        p.command(Command::Prompt { text: "one".into() }, &mut cx);
        for f in &tool_call {
            p.frame(Frame::Other(f.clone()), &mut cx);
        }
        assert_eq!(ctx_asks(&cx), ["muster-ctx-1"], "turn 1, mid-turn");
        p.frame(Frame::Other(result.clone()), &mut cx); // turn 1 ends: its end is deferred
        p.command(Command::Prompt { text: "two".into() }, &mut cx); // turn 2 runs
        answer(&mut p, &mut cx, 1, 100); // the delayed mid-turn answer of turn 1
        assert_eq!(
            ctx_asks(&cx),
            ["muster-ctx-1", "muster-ctx-2"],
            "the deferred one"
        );
        answer(&mut p, &mut cx, 2, 150); // answered while turn 2 runs: turn 2's context
        assert_eq!(snapshots(&cx), [(1, 100), (2, 150)], "{:?}", cx.events);
        p.frame(Frame::Other(result), &mut cx); // turn 2 ends: its end is asked for
        assert_eq!(ctx_asks(&cx).len(), 3);
        answer(&mut p, &mut cx, 3, 160);
        assert_eq!(snapshots(&cx), [(1, 100), (2, 150), (2, 160)]);
    }

    /// A tool call's input streams (a file being written): its size reaches the live token count
    /// as `ToolInput` (every 64 bytes, the rest at the block's end), never as text, and all of it
    /// before the call's real usage replaces the estimate.
    #[test]
    fn streamed_tool_input_is_counted_in_bytes_before_the_call_usage() {
        let se =
            |ev: Value| json!({"type": "stream_event", "parent_tool_use_id": null, "event": ev});
        let parts = [
            "{\"file_path\": \"/w/a.rs\", ",
            "\"content\": \"",
            &"x".repeat(100),
            "\"}",
        ];
        let mut frames = vec![
            se(
                json!({"type": "message_start", "message": {"id": "m1", "model": "claude-haiku-5-5", "usage": {"input_tokens": 3, "output_tokens": 1}}}),
            ),
            se(
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "tool_use", "id": "toolu_1", "name": "Write", "input": {}}}),
            ),
        ];
        for p in parts {
            frames.push(se(json!({"type": "content_block_delta", "index": 0, "delta": {"type": "input_json_delta", "partial_json": p}})));
        }
        frames.push(se(json!({"type": "content_block_stop", "index": 0})));
        frames.push(json!({"type": "assistant", "message": {"id": "m1", "model": "claude-haiku-5-5",
            "content": [{"type": "tool_use", "id": "toolu_1", "name": "Write", "input": {"file_path": "/w/a.rs", "content": "x"}}]}}));
        frames.push(se(json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}, "usage": {"output_tokens": 61}})));
        let (_, cx) = after_init(&frames);
        let total: usize = parts.iter().map(|p| p.len()).sum();
        let sizes: Vec<u64> = cx
            .events
            .iter()
            .filter_map(|e| match e.body {
                Body::ToolInput { bytes } => Some(bytes),
                _ => None,
            })
            .collect();
        assert_eq!(sizes.iter().sum::<u64>(), total as u64, "{sizes:?}");
        assert!(sizes.len() >= 2 && sizes[0] >= TOOL_INPUT_STEP, "{sizes:?}");
        let pos = |f: &dyn Fn(&Body) -> bool| cx.events.iter().position(|e| f(&e.body));
        let last_input = cx
            .events
            .iter()
            .rposition(|e| matches!(e.body, Body::ToolInput { .. }))
            .unwrap();
        assert!(last_input < pos(&|b| matches!(b, Body::ToolCall { .. })).unwrap());
        assert!(
            last_input
                < pos(&|b| matches!(
                    b,
                    Body::Usage {
                        output: Some(61),
                        ..
                    }
                ))
                .unwrap()
        );
        assert!(!cx
            .events
            .iter()
            .any(|e| matches!(&e.body, Body::Chunk { text, .. } if text.contains("file_path"))));
    }

    /// Each API call's usage carries the call's own cache figures beside its context: the reads,
    /// the writes and, of the writes, the one-hour part (the `cache_creation` split, as Claude Code
    /// 2.1.332 sends it); a call without the split has an unknown TTL (`None`, not 0). The
    /// `result` carries the turn's sums and no per-call figure.
    #[test]
    fn a_calls_usage_carries_its_own_writes_and_their_ttl_split() {
        let se =
            |ev: Value| json!({"type": "stream_event", "parent_tool_use_id": null, "event": ev});
        let frames = [
            se(
                json!({"type": "message_start", "message": {"id": "m1", "model": "claude-haiku-5-5", "usage": {
                "input_tokens": 2, "cache_read_input_tokens": 16484, "cache_creation_input_tokens": 36939,
                "cache_creation": {"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": 36939},
                "output_tokens": 1}}}),
            ),
            se(
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 4}}),
            ),
            se(json!({"type": "message_stop"})),
            se(
                json!({"type": "message_start", "message": {"id": "m2", "model": "claude-haiku-5-5", "usage": {
                "input_tokens": 5, "cache_read_input_tokens": 9000, "cache_creation_input_tokens": 200,
                "output_tokens": 1}}}),
            ),
            se(
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 41}}),
            ),
            se(json!({"type": "message_stop"})),
            json!({"type": "result", "subtype": "success", "is_error": false, "stop_reason": "end_turn",
                "usage": {"input_tokens": 7, "cache_read_input_tokens": 25484,
                    "cache_creation_input_tokens": 37139, "output_tokens": 45}}),
        ];
        let (_, cx) = after_init(&frames);
        type Row = (
            Option<u64>,
            Option<u64>,
            Option<u64>,
            Option<u64>,
            Option<u64>,
            Option<u64>,
            Option<u64>,
        );
        let rows: Vec<Row> = cx
            .events
            .iter()
            .filter_map(|e| match &e.body {
                Body::Usage {
                    input,
                    cache_read,
                    cache_write,
                    cache_write_1h,
                    context_cache_read,
                    context_cache_write,
                    context_cache_write_1h,
                    ..
                } => Some((
                    *input,
                    *cache_read,
                    *cache_write,
                    *cache_write_1h,
                    *context_cache_read,
                    *context_cache_write,
                    *context_cache_write_1h,
                )),
                _ => None,
            })
            .collect();
        let s = Some;
        assert_eq!(
            rows,
            [
                (
                    s(2),
                    s(16484),
                    s(36939),
                    s(36939),
                    s(16484),
                    s(36939),
                    s(36939)
                ),
                (s(5), s(9000), s(200), None, s(9000), s(200), None),
                (s(7), s(25484), s(37139), None, None, None, None),
            ]
        );
    }

    /// A `result` without the split takes the sum of its calls' one-hour writes when the calls'
    /// writes add up to its own, and none when they do not (a subagent's writes are in it).
    #[test]
    fn a_turns_split_is_its_calls_when_the_result_carries_none() {
        let se =
            |ev: Value| json!({"type": "stream_event", "parent_tool_use_id": null, "event": ev});
        let call = |id: &str, w: u64, h1: u64| {
            [
                se(
                    json!({"type": "message_start", "message": {"id": id, "model": "claude-haiku-5-5", "usage": {
                    "input_tokens": 3, "cache_read_input_tokens": 100, "cache_creation_input_tokens": w,
                    "cache_creation": {"ephemeral_5m_input_tokens": w - h1, "ephemeral_1h_input_tokens": h1},
                    "output_tokens": 1}}}),
                ),
                se(
                    json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}, "usage": {"output_tokens": 2}}),
                ),
                se(json!({"type": "message_stop"})),
            ]
        };
        let result = |w: u64| {
            json!({"type": "result", "subtype": "success", "is_error": false, "stop_reason": "end_turn",
                "usage": {"input_tokens": 6, "cache_read_input_tokens": 200, "cache_creation_input_tokens": w,
                    "output_tokens": 4}})
        };
        let turn_split = |result_writes: u64| {
            let mut frames: Vec<Value> = call("m1", 1_000, 1_000).into();
            frames.extend(call("m2", 200, 0));
            frames.push(result(result_writes));
            let (_, cx) = after_init(&frames);
            cx.events.iter().rev().find_map(|e| match &e.body {
                Body::Usage {
                    cache_write,
                    cache_write_1h,
                    context_cache_write: None,
                    ..
                } => Some((*cache_write, *cache_write_1h)),
                _ => None,
            })
        };
        assert_eq!(turn_split(1_200), Some((Some(1_200), Some(1_000))));
        assert_eq!(turn_split(1_500), Some((Some(1_500), None)));
    }

    #[test]
    fn the_cache_split_is_read_and_bounded_by_the_writes() {
        let u = json!({"cache_creation_input_tokens": 248,
            "cache_creation": {"ephemeral_5m_input_tokens": 148, "ephemeral_1h_input_tokens": 100}});
        assert_eq!(cache_writes(&u), (Some(248), Some(100)));
        let only_split = json!({"cache_creation": {"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": 705}});
        assert_eq!(cache_writes(&only_split), (Some(705), Some(705)));
        let absurd = json!({"cache_creation_input_tokens": 10,
            "cache_creation": {"ephemeral_1h_input_tokens": 99}});
        assert_eq!(cache_writes(&absurd), (Some(10), Some(10)));
        assert_eq!(
            cache_writes(&json!({"cache_creation_input_tokens": 7})),
            (Some(7), None)
        );
        assert_eq!(cache_writes(&json!({})), (None, None));
    }
}
