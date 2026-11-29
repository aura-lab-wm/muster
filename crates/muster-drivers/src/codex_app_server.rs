//! `codex app-server` (JSON-RPC over stdio). Method and field names come from
//! `codex app-server generate-json-schema` (codex-cli 0.167.2) and from a real run:
//! `initialize` -> `initialized` -> `thread/start` -> `turn/start`, then `item/*` notifications,
//! `thread/tokenUsage/updated`, `account/rateLimits/updated` and `turn/completed`.
//!
//! INFERRED (schema only, no live prompt reaches them): the approval requests
//! (`item/commandExecution/requestApproval`, `item/fileChange/requestApproval`, response
//! `{decision: accept|acceptForSession|decline}`), `turn/steer` and `turn/interrupt`.
//!
//! Context (see [`crate::codex_context`]): once the thread is open muster asks `config/read`,
//! `skills/list` and `mcpServerStatus/list` (no model call) and folds those answers, the startup
//! notices and every `thread/tokenUsage/updated` into `context_usage` snapshots: one when the
//! inventory is in, one within about a second of a change while a turn runs, one after every turn
//! end, and one on `Command::ContextUsage` (asked again first).

use crate::codex_context::CodexContext;
use crate::proto::{classify_error, rpc_error_text, Ctx, Proto};
use crate::{Command, LaunchSpec, Policy, SessionInfo};
use muster_core::event::*;
use muster_core::rpc::{self, Frame};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

/// A change Codex reports while a turn runs is a snapshot after this pause (so a burst of
/// notices, or a usage right before the turn end, makes one snapshot), and snapshots are at
/// least [`CTX_GAP`] apart. The turn end's snapshot goes out at once.
const CTX_SETTLE: Duration = Duration::from_millis(300);
const CTX_GAP: Duration = Duration::from_secs(1);
/// How long a turn end's snapshot waits for MCP status, skills or config answers still in flight
/// (they are asked with no model call and answer in milliseconds; a turn can end before them).
const TURN_CTX_WAIT: Duration = Duration::from_millis(1500);

enum Pending {
    Initialize,
    ThreadStart,
    TurnStart(u64),
    Steer,
    Interrupt,
    /// Context inventory, no model call: `config/read`, `skills/list`, one page of
    /// `mcpServerStatus/list` (its number).
    ConfigRead,
    SkillsList,
    McpStatus(u32),
}

struct PendingPerm {
    rpc_id: Value,
    kinds: Vec<PermKind>,
}

/// One token breakdown of `thread/tokenUsage/updated`: `total` (the thread's running sum) or `last`
/// (the latest model call's). A field Codex does not send is `None`, never 0: it is not reported.
/// Codex's `inputTokens` is the WHOLE input: OpenAI counts `cachedInputTokens` (read from the
/// cache) and `cacheWriteInputTokens` (written to it) inside it.
#[derive(Clone, Copy, Default)]
struct Totals {
    input: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
    cached: Option<u64>,
    cache_write: Option<u64>,
}

impl Totals {
    /// The uncached input (muster's `input`): `inputTokens` less the cache reads and the cache
    /// writes, saturating. `None` when the input or the reads are not reported: the cache part of
    /// the whole input is then unknown. Writes not reported count as none written.
    fn uncached(&self) -> Option<u64> {
        let rest = self.input?.saturating_sub(self.cached?);
        Some(rest.saturating_sub(self.cache_write.unwrap_or(0)))
    }

    /// This running sum less the one at the turn's start, field by field (saturating).
    fn since(&self, base: &Totals) -> Totals {
        let d = |t: Option<u64>, b: Option<u64>| t.map(|t| t.saturating_sub(b.unwrap_or(0)));
        Totals {
            input: d(self.input, base.input),
            output: d(self.output, base.output),
            reasoning: d(self.reasoning, base.reasoning),
            cached: d(self.cached, base.cached),
            cache_write: d(self.cache_write, base.cache_write),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CancelState {
    None,
    WaitingForId,
    Sent,
}

pub struct CodexAppServer {
    agent: String,
    build: String,
    route: Option<String>,
    cwd: String,
    model: Option<String>,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    thread_id: Option<String>,
    user_agent: Value,
    ready: bool,
    failed: Option<String>,
    info: SessionInfo,
    turn_id: Option<String>,
    turn_active: bool,
    turn_generation: u64,
    cancel: CancelState,
    turn_started: Option<Instant>,
    queue: VecDeque<String>,
    open: Option<(String, Role)>,
    deltas: HashSet<String>,
    tools: HashSet<String>,
    base: Totals,
    last: Totals,
    perms: HashMap<String, PendingPerm>,
    perm_order: Vec<String>,
    /// Set when the session must end (a turn rerouted to a model the session does not run): the
    /// host kills the agent before it reads another line.
    drift: Option<String>,
    /// What Codex said about the context window, and when the next snapshot of it is due.
    ctx: CodexContext,
    ctx_turns: u32,
    ctx_due: Option<Instant>,
    ctx_last: Option<Instant>,
    /// Inventory requests in flight (a snapshot waits until none is).
    asking: Asking,
    /// The turn end's snapshot waits for the answers in flight (see [`TURN_CTX_WAIT`]).
    turn_ctx_waiting: bool,
}

#[derive(Default)]
struct Asking {
    config: bool,
    skills: bool,
    mcp: bool,
}

impl Asking {
    fn any(&self) -> bool {
        self.config || self.skills || self.mcp
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn n(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(Value::as_u64)
}

fn totals(v: &Value) -> Totals {
    Totals {
        input: n(v, "inputTokens"),
        output: n(v, "outputTokens"),
        reasoning: n(v, "reasoningOutputTokens"),
        cached: n(v, "cachedInputTokens"),
        cache_write: n(v, "cacheWriteInputTokens"),
    }
}

fn window_name(mins: Option<u64>) -> String {
    match mins {
        Some(300) => "5h".into(),
        Some(10080) => "week".into(),
        Some(m) if m % 1440 == 0 => format!("{}d", m / 1440),
        Some(m) if m % 60 == 0 => format!("{}h", m / 60),
        Some(m) => format!("{m}m"),
        None => "limit".into(),
    }
}

/// The tool-like items of Codex's `ThreadItem` (read from the schema `codex app-server
/// generate-json-schema` writes, codex-cli 0.167.2): `mcpToolCall {server, tool, status, ..}`,
/// `dynamicToolCall {tool, namespace, ..}`, `collabAgentToolCall {tool, ..}`, `webSearch {query}`,
/// `imageView {path}`, `imageGeneration`. Returns the kind, title, the tool name muster counts by
/// (`mcp__<server>__<tool>` for an MCP tool, as Claude names them) and the locations.
fn tool_item(ty: &str, item: &Value) -> Option<(ToolKind, String, String, Vec<String>)> {
    let name = |k: &str| s(item, k).filter(|v| !v.is_empty());
    Some(match ty {
        "mcpToolCall" => {
            let (server, tool) = (name("server")?, name("tool")?);
            (
                ToolKind::Other,
                format!("{server}: {tool}"),
                format!("mcp__{}__{tool}", crate::claude_context::mcp_key(server)),
                vec![],
            )
        }
        "dynamicToolCall" => {
            let tool = name("tool")?;
            let full = match name("namespace") {
                Some(ns) => format!("{ns}__{tool}"),
                None => tool.to_string(),
            };
            (ToolKind::Other, full.clone(), full, vec![])
        }
        "collabAgentToolCall" => {
            let tool = name("tool").unwrap_or("agent");
            (
                ToolKind::Think,
                format!("agent: {tool}"),
                format!("collab_{tool}"),
                vec![],
            )
        }
        "webSearch" => (
            ToolKind::Fetch,
            format!("web search: {}", name("query").unwrap_or("")),
            "web_search".into(),
            vec![],
        ),
        "imageView" => (
            ToolKind::Read,
            format!("view image: {}", name("path").unwrap_or("")),
            "image_view".into(),
            name("path")
                .map(|p| vec![p.to_string()])
                .unwrap_or_default(),
        ),
        "imageGeneration" => (
            ToolKind::Other,
            "generate image".into(),
            "image_generation".into(),
            vec![],
        ),
        _ => return None,
    })
}

impl CodexAppServer {
    /// `model/rerouted` (codex 0.167.2: `{threadId, turnId, fromModel, toModel, reason}`): the turn
    /// goes on on `toModel`. Unless that is the model this session runs (the one it sends with
    /// every turn, else the one `thread/start` reported), the session is ended before anything
    /// more of the turn is read, and later prompts are refused.
    fn rerouted(&mut self, p: &Value, cx: &mut Ctx) {
        let want = self
            .model
            .clone()
            .or_else(|| self.info.model_reported.clone());
        let to = s(p, "toModel").map(str::trim).filter(|t| !t.is_empty());
        let ok = match (&want, to) {
            (Some(want), Some(to)) => {
                !muster_core::denylist::is_banned(to) && crate::launch::model_matches(want, to)
            }
            _ => false,
        };
        if ok {
            cx.emit(Body::Notice {
                level: "info".into(),
                message: "codex rerouted the turn to the model it already runs".into(),
            });
            return;
        }
        let shown = match to {
            Some(t) if muster_core::denylist::is_banned(t) => {
                muster_core::denylist::BANNED_PLACEHOLDER.to_string()
            }
            Some(t) => muster_core::sanitize::mask_trunc(t, 80),
            None => "a model it does not name".into(),
        };
        let asked = want
            .as_deref()
            .map(|w| muster_core::sanitize::clean_trunc(w, 80))
            .unwrap_or_else(|| "the model it started on".into());
        let msg = format!(
            "codex rerouted the turn to {shown}, not {asked}; the session was stopped, nothing more was sent"
        );
        cx.error(ErrorKind::Agent, &msg, false);
        self.drift = Some(msg);
    }

    fn request(&mut self, cx: &mut Ctx, p: Pending, method: &str, params: Value) {
        self.next_id += 1;
        self.pending.insert(self.next_id, p);
        cx.write(rpc::request(self.next_id, method, params));
    }

    /// Ask Codex what fills the context, with no model call: the config (only at the start) and,
    /// each time, the skills and the thread's MCP status. Requests already in flight are not
    /// sent again.
    fn inventory(&mut self, cx: &mut Ctx, config: bool) {
        let Some(tid) = self.thread_id.clone() else {
            return;
        };
        if config && !self.asking.config {
            self.asking.config = true;
            let p = json!({"cwd": self.cwd});
            self.request(cx, Pending::ConfigRead, "config/read", p);
        }
        self.ask_skills(cx);
        if !self.asking.mcp {
            self.asking.mcp = true;
            self.ask_mcp(cx, &tid, 0, None);
        }
    }

    fn ask_skills(&mut self, cx: &mut Ctx) {
        if !self.asking.skills {
            self.asking.skills = true;
            let p = json!({"cwds": [self.cwd]});
            self.request(cx, Pending::SkillsList, "skills/list", p);
        }
    }

    fn ask_mcp(&mut self, cx: &mut Ctx, tid: &str, page: u32, cursor: Option<String>) {
        let mut p = json!({"threadId": tid, "detail": "toolsAndAuthOnly"});
        if let Some(c) = cursor {
            p["cursor"] = json!(c);
        }
        self.request(cx, Pending::McpStatus(page), "mcpServerStatus/list", p);
    }

    /// An inventory answer (or refusal: an older Codex, nothing is shown for it) is in.
    fn inventory_answer(&mut self, p: Pending, result: Option<&Value>, cx: &mut Ctx) {
        let ok = result.filter(|r| r.is_object());
        match p {
            Pending::ConfigRead => {
                self.asking.config = false;
                if let Some(r) = ok {
                    self.ctx.config(r);
                }
            }
            Pending::SkillsList => {
                self.asking.skills = false;
                if let Some(r) = ok {
                    self.ctx.skills(r);
                }
            }
            Pending::McpStatus(page) => {
                let next = ok.and_then(|r| self.ctx.mcp_page(r, page));
                match (next, self.thread_id.clone()) {
                    (Some(cursor), Some(tid)) => {
                        return self.ask_mcp(cx, &tid, page + 1, Some(cursor));
                    }
                    _ => self.asking.mcp = false,
                }
            }
            _ => return,
        }
        if !self.asking.any() {
            if std::mem::take(&mut self.turn_ctx_waiting) {
                // the turn end's snapshot, now complete
                self.emit_ctx(cx);
            } else {
                self.ctx_changed();
            }
        }
    }

    /// Codex reported something new: a snapshot is due soon (see [`CTX_SETTLE`]).
    fn ctx_changed(&mut self) {
        if self.ctx_due.is_none() {
            let now = Instant::now();
            let gap = self.ctx_last.map_or(now, |l| l + CTX_GAP);
            self.ctx_due = Some((now + CTX_SETTLE).max(gap));
        }
    }

    fn emit_ctx(&mut self, cx: &mut Ctx) {
        self.ctx_due = None;
        self.turn_ctx_waiting = false;
        if !self.ctx.any() {
            return;
        }
        let home = muster_core::paths::home().to_string_lossy().into_owned();
        let snapshot = self
            .ctx
            .snapshot(self.ctx_turns, self.model.as_deref(), &home);
        cx.emit(Body::ContextUsage {
            snapshot: Box::new(snapshot),
        });
        self.ctx_last = Some(Instant::now());
    }

    /// Every turn end: the event, then the snapshot of the turns ended so far.
    fn turn_end(&mut self, cx: &mut Ctx, stop_reason: String, duration_ms: u64) {
        cx.emit(Body::TurnEnd {
            stop_reason,
            duration_ms,
        });
        self.ctx_turns += 1;
        if self.asking.any() {
            // MCP status, skills or config answers are still in flight: the snapshot follows them
            // (at most TURN_CTX_WAIT later; on the agent's exit at once)
            self.turn_ctx_waiting = true;
            self.ctx_due = Some(Instant::now() + TURN_CTX_WAIT);
        } else {
            self.emit_ctx(cx);
        }
    }

    fn close_run(&mut self, cx: &mut Ctx) {
        if let Some((_, role)) = self.open.take() {
            cx.emit(Body::MessageEnd { role });
        }
    }

    fn chunk(&mut self, cx: &mut Ctx, item: &str, role: Role, text: &str) {
        if self.open.as_ref().map(|(i, _)| i.as_str()) != Some(item) {
            self.close_run(cx);
            self.open = Some((item.to_string(), role));
        }
        self.deltas.insert(item.to_string());
        cx.emit(Body::Chunk {
            role,
            text: text.to_string(),
        });
    }

    fn start_turn(&mut self, cx: &mut Ctx, text: &str) {
        let Some(tid) = self.thread_id.clone() else {
            return cx.error(
                ErrorKind::Protocol,
                "prompt before the thread is open",
                false,
            );
        };
        self.turn_active = true;
        self.turn_id = None;
        self.turn_generation += 1;
        self.cancel = CancelState::None;
        self.turn_started = Some(Instant::now());
        self.base = self.last;
        let mut params = json!({
            "threadId": tid,
            "input": [{"type": "text", "text": text, "text_elements": []}],
        });
        if let Some(m) = &self.model {
            params["model"] = json!(m);
        }
        self.request(
            cx,
            Pending::TurnStart(self.turn_generation),
            "turn/start",
            params,
        );
    }

    fn accept_turn_id(&mut self, id: &str, cx: &mut Ctx) {
        if self.turn_active && self.turn_id.is_none() {
            self.turn_id = Some(id.to_owned());
            self.interrupt_if_ready(cx);
        }
    }

    fn interrupt_if_ready(&mut self, cx: &mut Ctx) {
        if self.cancel == CancelState::WaitingForId {
            if let (Some(thread), Some(turn)) = (&self.thread_id, &self.turn_id) {
                let params = json!({"threadId": thread, "turnId": turn});
                self.cancel = CancelState::Sent;
                self.request(cx, Pending::Interrupt, "turn/interrupt", params);
            }
        }
    }

    fn fail(&mut self, cx: &mut Ctx, err: &Value, what: &str) {
        let code = err.get("code").and_then(Value::as_i64);
        let msg = &rpc_error_text(err, "error");
        let (kind, retry) = classify_error(code, msg);
        let full = format!("{what}: {msg}");
        cx.error(kind, &full, retry);
        self.failed = Some(muster_core::sanitize::clean_trunc(&full, 300));
    }

    fn on_response(
        &mut self,
        id: &Value,
        result: Option<&Value>,
        error: Option<&Value>,
        cx: &mut Ctx,
    ) {
        let Some(p) = id.as_u64().and_then(|i| self.pending.remove(&i)) else {
            return cx.unmapped("response_unknown_id", &json!({"id": id}));
        };
        match p {
            Pending::Initialize => {
                if let Some(e) = error {
                    return self.fail(cx, e, "initialize failed");
                }
                self.user_agent = result
                    .and_then(|r| r.get("userAgent"))
                    .cloned()
                    .unwrap_or(Value::Null);
                self.ctx.initialized(result);
                cx.write(rpc::notification("initialized", json!({})));
                let mut params = json!({
                    "cwd": self.cwd,
                    // on-request for both policies: every approval then flows through muster,
                    // which answers it itself under `bypass`.
                    "approvalPolicy": "on-request",
                });
                if let Some(m) = &self.model {
                    params["model"] = json!(m);
                }
                self.request(cx, Pending::ThreadStart, "thread/start", params);
            }
            Pending::ThreadStart => {
                if let Some(e) = error {
                    return self.fail(cx, e, "thread/start failed");
                }
                let r = result.cloned().unwrap_or(Value::Null);
                let Some(tid) = r.pointer("/thread/id").and_then(Value::as_str) else {
                    self.failed = Some("thread/start returned no thread id".into());
                    return cx.error(
                        ErrorKind::Protocol,
                        "thread/start returned no thread id",
                        false,
                    );
                };
                self.thread_id = Some(tid.to_string());
                self.info.agent_session_id = Some(tid.to_string());
                self.info.model_reported = s(&r, "model").map(str::to_string);
                self.info.capabilities = json!({
                    "user_agent": self.user_agent,
                    "model_provider": r.get("modelProvider"),
                    "approval_policy": r.get("approvalPolicy"),
                    "sandbox": r.get("sandbox"),
                    "reasoning_effort": r.get("reasoningEffort"),
                });
                self.ready = true;
                cx.emit(Body::SessionStarted {
                    agent: self.agent.clone(),
                    build: self.build.clone(),
                    route: self.route.clone(),
                    model_reported: self.info.model_reported.clone(),
                    agent_session_id: self.info.agent_session_id.clone(),
                    capabilities: self.info.capabilities.clone(),
                });
                self.ctx.thread(&r);
                self.inventory(cx, true);
            }
            Pending::TurnStart(generation)
                if generation != self.turn_generation || !self.turn_active => {}
            Pending::TurnStart(_) => match error {
                Some(e) => {
                    self.turn_active = false;
                    self.turn_started = None;
                    let msg = &rpc_error_text(e, "turn/start failed");
                    let (kind, retry) = classify_error(e.get("code").and_then(Value::as_i64), msg);
                    cx.error(kind, msg, retry);
                    self.turn_end(cx, "error".into(), 0);
                    self.queue.clear();
                }
                None => {
                    if let Some(t) = result
                        .and_then(|r| r.pointer("/turn/id"))
                        .and_then(Value::as_str)
                    {
                        self.accept_turn_id(t, cx);
                    }
                }
            },
            Pending::Steer | Pending::Interrupt => {
                if let Some(e) = error {
                    cx.error(
                        ErrorKind::Agent,
                        &format!("request refused: {}", s(e, "message").unwrap_or("?")),
                        false,
                    );
                }
            }
            p @ (Pending::ConfigRead | Pending::SkillsList | Pending::McpStatus(_)) => {
                self.inventory_answer(p, result, cx)
            }
        }
    }

    /// The `ToolCall` of a tool-like item (once per item id).
    fn tool_item_call(&mut self, cx: &mut Ctx, ty: &str, item: &Value, status: ToolStatus) {
        let id = s(item, "id").unwrap_or("").to_string();
        let Some((kind, title, tool, locations)) = tool_item(ty, item) else {
            return;
        };
        if self.tools.insert(id.clone()) {
            cx.emit(Body::ToolCall {
                id,
                kind,
                title,
                status,
                locations,
                tool: Some(tool),
            });
        }
    }

    fn item_started(&mut self, item: &Value, cx: &mut Ctx) {
        let id = s(item, "id").unwrap_or("").to_string();
        match s(item, "type") {
            Some("agentMessage") => {
                self.close_run(cx);
                self.open = Some((id, Role::Agent));
            }
            Some("reasoning") => {
                self.close_run(cx);
                self.open = Some((id, Role::Thought));
            }
            Some("commandExecution") => {
                self.close_run(cx);
                if self.tools.insert(id.clone()) {
                    cx.emit(Body::ToolCall {
                        id,
                        kind: ToolKind::Run,
                        title: s(item, "command").unwrap_or("").to_string(),
                        status: ToolStatus::Running,
                        locations: s(item, "cwd")
                            .map(|c| vec![c.to_string()])
                            .unwrap_or_default(),
                        tool: Some("shell".into()),
                    });
                }
            }
            Some("fileChange") => {
                self.close_run(cx);
                if self.tools.insert(id.clone()) {
                    let paths: Vec<String> = item
                        .get("changes")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|c| s(c, "path").map(str::to_string))
                        .collect();
                    cx.emit(Body::ToolCall {
                        id,
                        kind: ToolKind::Edit,
                        title: format!("apply patch: {}", paths.join(", ")),
                        status: ToolStatus::Running,
                        locations: paths,
                        tool: Some("apply_patch".into()),
                    });
                }
            }
            Some("plan") | Some("userMessage") | Some("hookPrompt") | Some("contextCompaction") => {
            }
            Some(t) if tool_item(t, item).is_some() => {
                self.close_run(cx);
                self.tool_item_call(cx, t, item, ToolStatus::Running);
            }
            other => cx.unmapped(&format!("item/started:{}", other.unwrap_or("?")), item),
        }
    }

    fn item_completed(&mut self, item: &Value, cx: &mut Ctx) {
        let id = s(item, "id").unwrap_or("").to_string();
        let status_ok = |st: Option<&str>| match st {
            Some("completed") | None => ToolStatus::Ok,
            Some("inProgress") => ToolStatus::Running,
            _ => ToolStatus::Failed,
        };
        match s(item, "type") {
            Some("agentMessage") => {
                if !self.deltas.contains(&id) {
                    if let Some(t) = s(item, "text").filter(|t| !t.is_empty()) {
                        self.chunk(cx, &id, Role::Agent, t);
                    }
                }
                self.close_run(cx);
            }
            Some("reasoning") => {
                if !self.deltas.contains(&id) {
                    let summary = item["summary"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .filter(|p| !p.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n\n");
                    if !summary.is_empty() {
                        self.chunk(cx, &id, Role::Thought, &summary);
                    }
                }
                self.close_run(cx);
            }
            Some("commandExecution") => {
                let ok = status_ok(s(item, "status"));
                let failed_code = item
                    .get("exitCode")
                    .and_then(Value::as_i64)
                    .is_some_and(|c| c != 0);
                let out = if self.deltas.contains(&id) {
                    None
                } else {
                    s(item, "aggregatedOutput")
                };
                cx.emit(Body::ToolUpdate {
                    id,
                    status: if failed_code { ToolStatus::Failed } else { ok },
                    output_delta: out.filter(|o| !o.is_empty()).map(str::to_string),
                    diff: None,
                });
            }
            Some("fileChange") => {
                let ok = status_ok(s(item, "status"));
                let changes: Vec<&Value> = item
                    .get("changes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .collect();
                if changes.is_empty() {
                    cx.emit(Body::ToolUpdate {
                        id: id.clone(),
                        status: ok,
                        output_delta: None,
                        diff: None,
                    });
                }
                let last = changes.len().saturating_sub(1);
                for (i, c) in changes.iter().enumerate() {
                    cx.emit(Body::ToolUpdate {
                        id: id.clone(),
                        status: if i == last { ok } else { ToolStatus::Running },
                        output_delta: None,
                        diff: Some(Diff {
                            path: s(c, "path").unwrap_or("").to_string(),
                            old: None,
                            new: String::new(),
                            unified: s(c, "diff").map(str::to_string),
                        }),
                    });
                }
            }
            Some("plan") | Some("userMessage") | Some("hookPrompt") => {}
            // codex 0.167.2 tells v2 clients about a compaction only this way (its
            // `thread/compacted` notice is deprecated and not sent to them); it says no sizes
            Some("contextCompaction") => {
                self.close_run(cx);
                cx.emit(Body::Compaction {
                    before: None,
                    after: None,
                    evidence: None,
                });
            }
            Some(t) if tool_item(t, item).is_some() => {
                // an item that arrives only complete is announced first
                self.tool_item_call(cx, t, item, ToolStatus::Running);
                cx.emit(Body::ToolUpdate {
                    id,
                    status: status_ok(s(item, "status")),
                    output_delta: None,
                    diff: None,
                });
            }
            other => cx.unmapped(&format!("item/completed:{}", other.unwrap_or("?")), item),
        }
    }

    fn notification(&mut self, method: &str, p: &Value, cx: &mut Ctx) {
        match method {
            "item/started" => self.item_started(p.get("item").unwrap_or(&Value::Null), cx),
            "item/completed" => self.item_completed(p.get("item").unwrap_or(&Value::Null), cx),
            "item/agentMessage/delta" => {
                let (i, d) = (s(p, "itemId").unwrap_or(""), s(p, "delta").unwrap_or(""));
                if !d.is_empty() {
                    self.chunk(cx, i, Role::Agent, d);
                }
            }
            "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => {
                let (i, d) = (s(p, "itemId").unwrap_or(""), s(p, "delta").unwrap_or(""));
                if !d.is_empty() {
                    self.chunk(cx, i, Role::Thought, d);
                }
            }
            "item/commandExecution/outputDelta" | "item/fileChange/outputDelta" => {
                let id = s(p, "itemId").unwrap_or("").to_string();
                self.deltas.insert(id.clone());
                cx.emit(Body::ToolUpdate {
                    id,
                    status: ToolStatus::Running,
                    output_delta: s(p, "delta").map(str::to_string),
                    diff: None,
                });
            }
            "turn/plan/updated" => {
                let entries = p
                    .get("plan")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|e| PlanEntry {
                        text: s(e, "step").unwrap_or("").to_string(),
                        status: match s(e, "status") {
                            Some("completed") => PlanStatus::Done,
                            Some("inProgress") => PlanStatus::Running,
                            _ => PlanStatus::Pending,
                        },
                    })
                    .collect();
                cx.emit(Body::Plan { entries });
            }
            "thread/tokenUsage/updated" => {
                let tu = p.get("tokenUsage").cloned().unwrap_or(Value::Null);
                let total = tu.get("total").map(totals).unwrap_or_default();
                let last = tu.get("last").map(totals).unwrap_or_default();
                self.last = total;
                // the turn's figures: the thread's running sum less the turn's start
                let turn = total.since(&self.base);
                cx.emit(Body::Usage {
                    input: turn.uncached(),
                    output: turn.output,
                    thought: turn.reasoning,
                    cache_read: turn.cached,
                    cache_write: turn.cache_write,
                    // Codex reports no TTL of its writes
                    cache_write_1h: None,
                    // the call's whole input (cache included) and output: the context it ran with
                    context_used: last
                        .input
                        .map(|i| i.saturating_add(last.output.unwrap_or(0))),
                    // `cache_read` above is the turn's; the call's own figures are in `last`, as
                    // its context is
                    context_input: last.uncached(),
                    context_cache_read: last.cached,
                    context_cache_write: last.cache_write,
                    context_cache_write_1h: None,
                    context_size: tu.get("modelContextWindow").and_then(Value::as_u64),
                    cost_usd: None,
                    source: UsageSource::Stream,
                });
                if self.ctx.usage(&tu) {
                    self.ctx_changed();
                }
            }
            "mcpServer/startupStatus/updated" => {
                // while the list is being asked for, its answer carries the change
                if self.ctx.mcp_startup(p, self.thread_id.as_deref()) && !self.asking.any() {
                    self.ctx_changed();
                }
            }
            "skills/changed" => self.ask_skills(cx),
            "account/rateLimits/updated" => {
                let r = p.get("rateLimits").cloned().unwrap_or(Value::Null);
                for key in ["primary", "secondary"] {
                    if let Some(w) = r.get(key).filter(|w| w.is_object()) {
                        cx.emit(Body::RateLimit {
                            window: window_name(
                                w.get("windowDurationMins").and_then(Value::as_u64),
                            ),
                            used_pct: w.get("usedPercent").and_then(Value::as_f64).unwrap_or(0.0),
                            resets_at: w.get("resetsAt").and_then(Value::as_u64),
                        });
                    }
                }
            }
            "thread/compacted" => cx.emit(Body::Compaction {
                before: None,
                after: None,
                evidence: None,
            }),
            "error" => {
                let e = p.get("error").cloned().unwrap_or(Value::Null);
                let msg = s(&e, "message").unwrap_or("error");
                let (kind, _) = classify_error(None, msg);
                cx.error(
                    kind,
                    msg,
                    p.get("willRetry").and_then(Value::as_bool).unwrap_or(false),
                );
            }
            "model/rerouted" => self.rerouted(p, cx),
            "turn/started" => {
                if let Some(t) = p.pointer("/turn/id").and_then(Value::as_str) {
                    self.accept_turn_id(t, cx);
                }
            }
            "turn/completed" => {
                self.close_run(cx);
                let t = p.get("turn").cloned().unwrap_or(Value::Null);
                let measured = self
                    .turn_started
                    .take()
                    .map(|t| t.elapsed().as_millis() as u64);
                self.turn_active = false;
                self.turn_id = None;
                match s(&t, "status") {
                    Some("failed") => {
                        let msg = t
                            .pointer("/error/message")
                            .and_then(Value::as_str)
                            .unwrap_or("turn failed");
                        let (kind, retry) = classify_error(None, msg);
                        cx.error(kind, msg, retry);
                        let ms = t.get("durationMs").and_then(Value::as_u64).or(measured);
                        self.turn_end(cx, "error".into(), ms.unwrap_or(0));
                        self.queue.clear();
                    }
                    st => {
                        let ms = t.get("durationMs").and_then(Value::as_u64).or(measured);
                        let stop = st.unwrap_or("completed").to_string();
                        self.turn_end(cx, stop, ms.unwrap_or(0));
                        if let Some(next) = self.queue.pop_front() {
                            self.start_turn(cx, &next);
                        }
                    }
                }
            }
            // Bookkeeping the model has no use for (counted, so nothing vanishes).
            other => cx.unmapped(other, p),
        }
    }

    fn approval(&mut self, id: &Value, method: &str, p: &Value, cx: &mut Ctx) {
        let rid = match id {
            Value::String(x) => x.clone(),
            o => o.to_string(),
        };
        let (tool, title) = if method == "item/commandExecution/requestApproval" {
            (
                "command",
                s(p, "command")
                    .or_else(|| s(p, "reason"))
                    .unwrap_or("command"),
            )
        } else {
            (
                "file_change",
                s(p, "reason")
                    .or_else(|| s(p, "grantRoot"))
                    .unwrap_or("file change"),
            )
        };
        let kinds = vec![
            PermKind::AllowOnce,
            PermKind::AllowAlways,
            PermKind::RejectOnce,
        ];
        cx.emit(Body::PermissionRequest {
            id: rid.clone(),
            tool: tool.into(),
            title: title.into(),
            options: kinds.clone(),
        });
        let pp = PendingPerm {
            rpc_id: id.clone(),
            kinds,
        };
        match cx.policy {
            Policy::Bypass => self.answer(cx, &rid, pp, PermKind::AllowOnce, Decider::Policy),
            Policy::Ask => {
                self.perm_order.push(rid.clone());
                self.perms.insert(rid, pp);
            }
        }
    }

    fn answer(&mut self, cx: &mut Ctx, rid: &str, p: PendingPerm, option: PermKind, by: Decider) {
        let decision = match option {
            PermKind::AllowOnce => "accept",
            PermKind::AllowAlways => "acceptForSession",
            PermKind::RejectOnce => "decline",
            PermKind::RejectAlways => "cancel",
        };
        let _ = &p.kinds;
        cx.write(rpc::response(&p.rpc_id, json!({"decision": decision})));
        cx.emit(Body::PermissionDecided {
            id: rid.to_string(),
            option,
            by,
        });
    }
}

impl Proto for CodexAppServer {
    fn create(spec: &LaunchSpec) -> Self {
        CodexAppServer {
            agent: spec.agent.clone(),
            build: spec.build.clone(),
            route: spec.route.clone(),
            cwd: spec.cwd.to_string_lossy().into_owned(),
            model: spec.model.clone(),
            next_id: 0,
            pending: HashMap::new(),
            thread_id: None,
            user_agent: Value::Null,
            ready: false,
            failed: None,
            info: SessionInfo::default(),
            turn_id: None,
            turn_active: false,
            turn_generation: 0,
            cancel: CancelState::None,
            turn_started: None,
            queue: VecDeque::new(),
            open: None,
            deltas: HashSet::new(),
            tools: HashSet::new(),
            base: Totals::default(),
            last: Totals::default(),
            perms: HashMap::new(),
            perm_order: Vec::new(),
            drift: None,
            ctx: CodexContext::default(),
            ctx_turns: 0,
            ctx_due: None,
            ctx_last: None,
            asking: Asking::default(),
            turn_ctx_waiting: false,
        }
    }

    fn begin(&mut self, cx: &mut Ctx) {
        let info = muster_core::probe::client_info();
        self.request(
            cx,
            Pending::Initialize,
            "initialize",
            json!({"clientInfo": info, "capabilities": {}}),
        );
    }

    fn frame(&mut self, f: Frame, cx: &mut Ctx) {
        // After a reroute the session is over: whatever codex had already written for the
        // rerouted turn (read while the host drains stdout) is dropped, not shown or counted.
        if self.drift.is_some() {
            return;
        }
        match f {
            Frame::Response { id, result, error } => {
                self.on_response(&id, result.as_ref(), error.as_ref(), cx)
            }
            Frame::Notification { method, params } => self.notification(&method, &params, cx),
            Frame::Request { id, method, params } => match method.as_str() {
                "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
                    self.approval(&id, &method, &params, cx)
                }
                _ => {
                    cx.write(rpc::error_response(
                        &id,
                        rpc::METHOD_NOT_FOUND,
                        "method not found",
                    ));
                    cx.unmapped(&format!("server_request:{method}"), &params);
                }
            },
            Frame::Other(v) => cx.unmapped("non_jsonrpc_object", &v),
        }
    }

    fn command(&mut self, c: Command, cx: &mut Ctx) {
        match c {
            Command::Prompt { text } => {
                if self.turn_active {
                    self.queue.push_back(text);
                } else {
                    self.start_turn(cx, &text);
                }
            }
            Command::Steer { text } => match (
                self.turn_active,
                self.thread_id.clone(),
                self.turn_id.clone(),
            ) {
                (true, Some(tid), Some(turn)) => self.request(
                    cx,
                    Pending::Steer,
                    "turn/steer",
                    json!({"threadId": tid, "expectedTurnId": turn,
                           "input": [{"type": "text", "text": text, "text_elements": []}]}),
                ),
                (false, ..) => self.start_turn(cx, &text),
                _ => self.queue.push_back(text),
            },
            Command::Cancel => {
                if self.turn_active && self.cancel == CancelState::None {
                    self.cancel = CancelState::WaitingForId;
                    self.interrupt_if_ready(cx);
                }
                for rid in std::mem::take(&mut self.perm_order) {
                    if let Some(p) = self.perms.remove(&rid) {
                        self.answer(cx, &rid, p, PermKind::RejectAlways, Decider::User);
                    }
                }
                self.queue.clear();
            }
            Command::PermissionResponse { id, option } => match self.perms.remove(&id) {
                Some(p) => {
                    self.perm_order.retain(|x| x != &id);
                    self.answer(cx, &id, p, option, Decider::User)
                }
                None => cx.error(
                    ErrorKind::Protocol,
                    &format!("no pending permission request {id}"),
                    false,
                ),
            },
            // app-server takes the model per turn: it applies from the next prompt.
            Command::SetModel { model } => {
                self.model = Some(model.clone());
                cx.emit(Body::Notice {
                    level: "info".into(),
                    message: format!("model {model} applies from the next prompt"),
                });
            }
            // Ask again (MCP status and skills, no model call); the answers make the snapshot. Before
            // the thread is open there is nothing to ask: what is known goes out as it is.
            Command::ContextUsage | Command::ContextRequest { .. } => {
                if self.thread_id.is_some() {
                    self.inventory(cx, false);
                } else {
                    self.emit_ctx(cx);
                }
            }
            Command::Close => {}
        }
    }

    fn ready(&self) -> bool {
        self.ready
    }

    fn in_turn(&self) -> bool {
        self.turn_active
    }

    fn failed(&self) -> Option<String> {
        self.failed.clone()
    }

    fn fatal(&self) -> Option<String> {
        self.drift.clone()
    }

    fn info(&self) -> SessionInfo {
        self.info.clone()
    }

    fn deadline(&self) -> Option<Instant> {
        if self.drift.is_some() {
            return None;
        }
        self.ctx_due
    }

    fn on_deadline(&mut self, cx: &mut Ctx) {
        if self.drift.is_none() && self.ctx_due.is_some_and(|d| d <= Instant::now()) {
            self.emit_ctx(cx);
        }
    }

    fn on_exit(&mut self, cx: &mut Ctx) {
        self.close_run(cx);
        // a change still waiting for its pause is not lost
        if self.drift.is_none() && self.ctx_due.is_some() {
            self.emit_ctx(cx);
        }
    }
}
