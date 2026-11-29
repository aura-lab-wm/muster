//! What an ACP agent itself says about its context window, kept per session and turned into a
//! partial [`ContextSnapshot`] (contract C1): only the fields the agent really reports are filled;
//! every other one stays empty, `None` or 0 for muster's own fill-in (the server's view builder).
//! Nothing here invents a number: a total is the agent's own figure (or the sum of the agent's own
//! categories, marked as its estimate), a window is the size the agent advertised.
//!
//! What each agent reports (2026-11-16, this Mac; the raw shapes, with fake values, are the
//! `*ctx` modes of `tests/fixtures/agent_acp.py`):
//! * grok 1.0.88, PROVEN (zero-cost handshakes and three real plan turns through muster, wire
//!   traced): `session/new` lists every model with `_meta.totalContextTokens` (256000 for each
//!   grok-4.x; `_meta.contextWindows` [256000, 500000]), again in `_x.ai/models/update`;
//!   `available_commands_update` carries 22 to 31 commands and `_meta.tools` (its 27 built-in tool
//!   names); `_x.ai/mcp/servers_updated {mcpServers[{name, source, type}]}`,
//!   `_x.ai/mcp/server_status {name, status: ready|unavailable, reason, tools}`,
//!   `_x.ai/mcp/tools_changed {serverName, tools[]}` and `_x.ai/mcp_initialized {mcpToolCount}`
//!   say which MCP servers it loaded; after each model call `_x.ai/session_notification
//!   response_completed {usage{input_tokens, cache_read_input_tokens, cache_creation_input_tokens,
//!   output_tokens, reasoning_tokens}}` (input without the cache); the prompt result's `_meta`
//!   holds the LAST call flat (`inputTokens` 28509 = 26333 + 2176 cached, `outputTokens`,
//!   `totalTokens`) and the turn's sums under `_meta.usage` (57506 over two calls), which are the
//!   sums of the turn's `response_completed` usages (checked on all three turns). It sends no
//!   `usage_update` and no breakdown of the window.
//! * qwen 0.27.1, PROVEN (zero-cost handshake and the ext method, no prompt): `session/new`
//!   models carry `_meta.contextLimit` (1000000); `available_commands_update` has 114 commands and
//!   `_meta.availableSkills` (80); the ACP extension method `qwen/status/session/context_usage
//!   {sessionId, detail}` answers its own `/context` with no model call: `usage{modelName,
//!   totalTokens, contextWindowSize, breakdown{systemPrompt, builtinTools, mcpTools,
//!   instructionFiles, memoryFiles, skills, startupContext, messages, freeSpace, autocompactBuffer,
//!   thresholds{auto}}, builtinTools[], mcpTools[{name: "<server>__<tool>", tokens}],
//!   instructionFiles[], memoryFiles[], skills[], isEstimated}` (totalTokens is 0 until a reply).
//!   INFERRED from its source (no plan route to run a turn on): `usage_update {used:
//!   promptTokenCount, size}` per model call, and `tool_call._meta.toolName`
//!   (`mcp__<server>__<tool>` for an MCP tool).
//! * agy 1.5.9, PROVEN (handshake and one turn): `usage_update {used, size}` (0 of 1048576 at
//!   start, 30462 after "say ok"), 331 commands, `usage` in the prompt result.
//! * muse 1.4.20, PROVEN (handshake and one turn): `usage_update {used, size}` after each model
//!   call (42336 of 1007997), 271 commands; nothing in the prompt result.
//! * copilot 0.0.400, PROVEN (handshake and one turn): none of it (no usage, window or commands).
//! * kimi 2.5.2: not signed in on this Mac (`session/new` answers "Authentication required"). INFERRED
//!   from its binary's strings and the `late` fixture: `usage_update` (after the prompt result) and
//!   `available_commands_update`.
//! * DSH: INFERRED from its ACP bridge's source (never started for this: its shipped default model
//!   is not allowed): `usage_update {used, size}` after each model call, `tool_call {title: <tool
//!   name>, kind: "other"}`, nothing in the prompt result, no commands.

use crate::claude_context::{mcp_key, tilde};
use muster_core::event::*;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

/// Most entries kept in any list of a snapshot (servers, files): an agent cannot grow one without bound.
const MAX_ITEMS: usize = 256;
/// Most model windows remembered (an agent advertises a few dozen models).
const MAX_MODELS: usize = 512;
/// A snapshot that changed while no turn runs is sent this long after the last change...
pub(crate) const SETTLE: Duration = Duration::from_millis(300);
/// ...and never later than this after the first one (a long burst of MCP status updates).
pub(crate) const SETTLE_MAX: Duration = Duration::from_secs(2);
/// How long an agent's answer to a context request is waited for.
pub(crate) const ASK_WAIT: Duration = Duration::from_secs(15);

/// The extension method an agent answers with its own breakdown of the window (its `/context`),
/// by muster's agent name. Asking costs no model call.
pub(crate) fn context_method(agent: &str) -> Option<&'static str> {
    match agent {
        "qwen" => Some("qwen/status/session/context_usage"),
        _ => None,
    }
}

fn n(v: &Value, k: &str) -> Option<u64> {
    v.get(k).and_then(Value::as_u64)
}

fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// Qwen sends skill names in its command inventory. Newer versions attach paths and levels
/// in `availableSkillDetails`; its context report adds estimated listing tokens and loaded state.
/// Only extract allowlisted metadata. Its skill body and description can be large and private.
fn skill_item(v: &Value, home: &str, listing_estimate: bool) -> Option<ContextItem> {
    let name = v.as_str().or_else(|| v["name"].as_str())?.trim();
    if name.is_empty() {
        return None;
    }
    let tokens = n(v, "tokens");
    let field = |name: &str, limit| {
        muster_core::sanitize::mask_trunc(v[name].as_str().unwrap_or(""), limit)
    };
    Some(ContextItem {
        name: muster_core::sanitize::mask_trunc(name, 256),
        source: field("level", 128),
        path: tilde(&field("filePath", 4096), home),
        tokens,
        tokens_estimated: listing_estimate && tokens.is_some(),
        loaded: v["loaded"].as_bool(),
    })
}

#[derive(Debug, PartialEq)]
struct AvailableSkills {
    count: u64,
    items: Vec<ContextItem>,
}

/// The names array is the membership list; the separate optional details are joined by name.
fn available_skills(up: &Value, home: &str) -> Option<AvailableSkills> {
    let list = |k: &str| up["_meta"][k].as_array().or_else(|| up[k].as_array());
    let details = list("availableSkillDetails");
    let rows = list("availableSkills").or(details)?;
    let by_name: BTreeMap<_, _> = details
        .into_iter()
        .flatten()
        .take(MAX_ITEMS)
        .filter_map(|v| Some((v["name"].as_str()?, v)))
        .collect();
    let items = rows
        .iter()
        .take(MAX_ITEMS)
        .filter_map(|v| {
            let name = v.as_str().or_else(|| v["name"].as_str())?;
            skill_item(by_name.get(name).copied().unwrap_or(v), home, false)
        })
        .collect();
    Some(AvailableSkills {
        count: rows.len() as u64,
        items,
    })
}

/// The model id inside an agent's model value: `["provider","model"]` -> `model`.
fn model_label(v: &str) -> String {
    match serde_json::from_str::<Vec<String>>(v) {
        Ok(a) if !a.is_empty() => a[a.len() - 1].clone(),
        _ => v.to_string(),
    }
}

/// `<server>__<tool>` (how grok's `use_tool` and qwen's context report name an MCP tool) as muster
/// names MCP tools everywhere: `mcp__<server>__<tool>`. Already prefixed names stay.
fn mcp_tool(name: &str) -> Option<String> {
    if name.starts_with("mcp__") {
        return Some(name.to_string());
    }
    let (server, tool) = name.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then(|| format!("mcp__{server}__{tool}"))
}

/// A title that is a tool's name (`grep`, `read_file`, `mcp__x__y`), not a sentence.
fn is_tool_name(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 80
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/'))
}

/// The most specific name an ACP agent gives a tool call: grok's `_meta["x.ai/tool"].name` (an
/// MCP call through its `use_tool` as `mcp__<server>__<tool>`), qwen's `_meta.toolName`, a title
/// that is a tool name when the kind says nothing (DSH, grok), else the ACP kind. `None` when the
/// agent names nothing at all.
pub(crate) fn tool_name(up: &Value) -> Option<String> {
    let meta = up.get("_meta");
    if let Some(name) = meta
        .and_then(|m| m.pointer("/x.ai~1tool/name"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        if name == "use_tool" {
            if let Some(t) = up
                .pointer("/rawInput/tool_name")
                .and_then(Value::as_str)
                .and_then(mcp_tool)
            {
                return Some(t);
            }
        }
        return Some(name.to_string());
    }
    if let Some(name) = meta
        .and_then(|m| m.get("toolName"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        return Some(name.to_string());
    }
    let kind = up.get("kind").and_then(Value::as_str);
    if matches!(kind, None | Some("other")) {
        if let Some(t) = up
            .get("title")
            .and_then(Value::as_str)
            .filter(|t| is_tool_name(t))
        {
            return Some(t.to_string());
        }
    }
    kind.map(str::to_string)
}

/// The ACP kind of a tool call, or the agent's own kind when the call has none (grok puts it in
/// `_meta["x.ai/tool"].kind`).
pub(crate) fn tool_kind_of(up: &Value) -> &str {
    up.get("kind")
        .and_then(Value::as_str)
        .or_else(|| up.pointer("/_meta/x.ai~1tool/kind").and_then(Value::as_str))
        .unwrap_or("other")
}

/// One MCP server as the agent reported it.
#[derive(Debug, Clone, PartialEq)]
struct Server {
    name: String,
    status: String,
    tools: Option<u64>,
}

/// The sums of a turn's model calls so far (grok reports each call; the prompt result has the same
/// sums at the end). `input` is the uncached input (grok's `input_tokens` has no cache in it). A
/// field no call of the turn reported stays `None`.
#[derive(Debug, Default, Clone, Copy)]
struct Sums {
    input: Option<u64>,
    output: Option<u64>,
    thought: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
}

/// `sum + v` when the call reported `v` (agent-sent numbers saturate: an absurd one never panics).
fn add(sum: &mut Option<u64>, v: Option<u64>) {
    if let Some(v) = v {
        *sum = Some(sum.unwrap_or(0).saturating_add(v));
    }
}

/// What the agent has said so far.
#[derive(Debug, Default)]
pub(crate) struct AcpContext {
    /// The window of each model the agent advertised, by model id.
    windows: HashMap<String, u64>,
    /// The last `usage_update`: tokens in context and the window.
    used: Option<u64>,
    size: Option<u64>,
    /// grok: the last model call's prompt (input with the cache) and its total with the reply.
    last_prompt: Option<u64>,
    last_total: Option<u64>,
    commands: Option<u64>,
    skills: Option<AvailableSkills>,
    /// By the server's tool-name key ([`mcp_key`]).
    mcp: BTreeMap<String, Server>,
    /// The agent said which MCP servers it loaded (an empty list included: then it runs none).
    mcp_reported: bool,
    /// The agent's own breakdown (qwen's context report), mapped.
    report: Option<ContextSnapshot>,
    /// The calls the numbers came from.
    sources: BTreeSet<&'static str>,
    sums: Sums,
}

impl AcpContext {
    /// Take in the windows of the models a reply or update advertises (`models.availableModels`,
    /// `availableModels`, grok's initialize `_meta.modelState`). True when something changed.
    pub(crate) fn models(&mut self, v: &Value) -> bool {
        let lists = [
            v.pointer("/models/availableModels"),
            v.get("availableModels"),
            v.pointer("/_meta/modelState/availableModels"),
        ];
        let mut changed = false;
        for m in lists
            .into_iter()
            .flatten()
            .filter_map(Value::as_array)
            .flatten()
        {
            let Some(id) = m.get("modelId").and_then(Value::as_str) else {
                continue;
            };
            let meta = m.get("_meta").unwrap_or(&Value::Null);
            let w = ["totalContextTokens", "contextLimit", "contextWindow"]
                .iter()
                .find_map(|k| n(meta, k))
                .filter(|w| *w > 0);
            if let Some(w) = w {
                if self.windows.len() >= MAX_MODELS && !self.windows.contains_key(id) {
                    continue;
                }
                if self.windows.insert(id.to_string(), w) != Some(w) {
                    changed = true;
                    self.sources.insert("models _meta");
                }
            }
        }
        changed
    }

    /// `usage_update {used, size}`.
    pub(crate) fn usage_update(&mut self, up: &Value) -> bool {
        let (used, size) = (n(up, "used"), n(up, "size"));
        if used.is_none() && size.is_none() {
            return false;
        }
        let before = (self.used, self.size);
        self.used = used.or(self.used);
        self.size = size.filter(|s| *s > 0).or(self.size);
        // a usage_update is the agent's own current figure: it replaces a per-call one
        if used.is_some() {
            self.last_prompt = None;
            self.last_total = None;
        }
        self.sources.insert("usage_update");
        before != (self.used, self.size)
    }

    /// `available_commands_update`: the commands, and the skills qwen lists beside them.
    pub(crate) fn commands(&mut self, up: &Value, home: &str) -> bool {
        let before = self.commands;
        if let Some(a) = up.get("availableCommands").and_then(Value::as_array) {
            self.commands = Some(a.len() as u64);
        }
        let mut changed = self.commands != before;
        if let Some(skills) = available_skills(up, home) {
            if self.skills.as_ref() != Some(&skills) {
                // A replacement inventory can arrive before the next full report.
                if let Some(report) = self.report.as_mut().filter(|_| self.skills.is_some()) {
                    report.skills = None;
                    if let Some(details) = &mut report.details {
                        details.skills = None;
                    }
                }
                self.skills = Some(skills);
                changed = true;
            }
        }
        self.sources.insert("available_commands_update");
        changed
    }

    /// grok's `_x.ai/mcp/*` notifications. True when the method is one of them and changed something.
    pub(crate) fn mcp_notification(&mut self, method: &str, p: &Value) -> Option<bool> {
        let before = self.mcp.clone();
        match method {
            "_x.ai/mcp/servers_updated" => {
                let names: Vec<&str> = arr(p, "mcpServers")
                    .iter()
                    .filter_map(|s| s.get("name").and_then(Value::as_str))
                    .collect();
                // the list is the whole configuration: a server no longer in it is gone
                self.mcp.retain(|_, s| names.contains(&s.name.as_str()));
                for name in names {
                    self.server(name);
                }
                if !self.mcp_reported {
                    self.mcp_reported = true;
                    self.sources.insert("_x.ai/mcp");
                    return Some(true);
                }
            }
            "_x.ai/mcp/server_status" => {
                let Some(name) = p.get("name").and_then(Value::as_str) else {
                    return Some(false);
                };
                let status = grok_status(
                    p.get("status").and_then(Value::as_str).unwrap_or(""),
                    p.get("reason").and_then(Value::as_str).unwrap_or(""),
                );
                let tools = match p.get("tools") {
                    Some(Value::Array(a)) => Some(a.len() as u64),
                    Some(v) => v.as_u64(),
                    None => None,
                };
                if let Some(s) = self.server(name) {
                    s.status = status;
                    if tools.is_some() {
                        s.tools = tools;
                    }
                }
            }
            "_x.ai/mcp/tools_changed" => {
                let Some(name) = p.get("serverName").and_then(Value::as_str) else {
                    return Some(false);
                };
                let count = arr(p, "tools")
                    .iter()
                    .filter(|t| t.get("enabled").and_then(Value::as_bool) != Some(false))
                    .count() as u64;
                if let Some(s) = self.server(name) {
                    s.tools = Some(count);
                }
            }
            "_x.ai/mcp_initialized" => {}
            _ => return None,
        }
        self.sources.insert("_x.ai/mcp");
        Some(before != self.mcp)
    }

    fn server(&mut self, name: &str) -> Option<&mut Server> {
        let key = mcp_key(name);
        if !self.mcp.contains_key(&key) && self.mcp.len() >= MAX_ITEMS {
            return None;
        }
        Some(self.mcp.entry(key).or_insert_with(|| Server {
            name: name.to_string(),
            status: "pending".into(),
            tools: None,
        }))
    }

    /// A prompt was sent: the turn's sums start again.
    pub(crate) fn turn_begins(&mut self) {
        self.sums = Sums::default();
    }

    /// grok's `response_completed` usage of one model call: the turn's sums so far, and the
    /// context the call ran with, as one usage event (each field replaces the turn's earlier one;
    /// the prompt result carries the same sums at the end). Its `input_tokens` is the uncached
    /// input (the cache reads and writes are apart), so the sums' `input` is too; the call's
    /// context is the three together. The call's own cache figures go beside its context
    /// (`context_cache_read`, `context_cache_write`): `cache_read` and `cache_write` are the
    /// turn's sums, as the turn's other figures are, and no part of the one call's context.
    pub(crate) fn call_completed(&mut self, u: &Value, model: Option<&str>) -> Option<Body> {
        let input = n(u, "input_tokens");
        let output = n(u, "output_tokens");
        if input.is_none() && output.is_none() {
            return None;
        }
        let (cr, cw) = (
            n(u, "cache_read_input_tokens"),
            n(u, "cache_creation_input_tokens"),
        );
        // agent-sent numbers: every sum saturates (an absurd figure never panics the session)
        let prompt = input
            .unwrap_or(0)
            .saturating_add(cr.unwrap_or(0))
            .saturating_add(cw.unwrap_or(0));
        let s = &mut self.sums;
        add(&mut s.input, input);
        add(&mut s.output, output);
        add(&mut s.thought, n(u, "reasoning_tokens"));
        add(&mut s.cache_read, cr);
        add(&mut s.cache_write, cw);
        let s = *s;
        self.last_prompt = Some(prompt);
        self.last_total = Some(prompt.saturating_add(output.unwrap_or(0)));
        self.sources.insert("response_completed");
        Some(Body::Usage {
            input: s.input,
            output: s.output,
            thought: s.thought,
            cache_read: s.cache_read,
            cache_write: s.cache_write,
            // grok reports no TTL of its writes
            cache_write_1h: None,
            context_used: Some(prompt),
            context_input: input,
            context_cache_read: cr,
            context_cache_write: cw,
            context_cache_write_1h: None,
            context_size: self.window(model),
            cost_usd: None,
            source: UsageSource::Stream,
        })
    }

    /// The prompt result: grok's `_meta` holds the last model call flat (`inputTokens`, with the
    /// cache) next to the turn's sums (`_meta.usage`). Returns that call's prompt, the context the
    /// turn ended with, and that call's own cache read when the flat figures carry it
    /// (`cachedReadTokens`; `_meta.usage` has the turn's sum, which is no call's).
    pub(crate) fn prompt_result(&mut self, r: &Value) -> Option<(u64, Option<u64>)> {
        let meta = r.get("_meta")?;
        if !meta.get("usage").is_some_and(Value::is_object) {
            return None;
        }
        let prompt = n(meta, "inputTokens")?;
        let cache = n(meta, "cachedReadTokens").filter(|c| *c <= prompt);
        self.last_prompt = Some(prompt);
        self.last_total = n(meta, "totalTokens")
            .or_else(|| n(meta, "outputTokens").map(|o| prompt.saturating_add(o)))
            .or(Some(prompt));
        self.sources.insert("session/prompt _meta");
        Some((prompt, cache))
    }

    /// qwen's answer to its context request (`None`: not a report).
    pub(crate) fn report(&mut self, r: &Value, home: &str) -> bool {
        match qwen_report(r, home) {
            Some(s) => {
                let changed = self.report.as_ref() != Some(&s);
                self.report = Some(s);
                changed
            }
            None => false,
        }
    }

    /// The window of the session's model: the size the agent reports with its usage, else the
    /// window it advertised for the model.
    pub(crate) fn window(&self, model: Option<&str>) -> Option<u64> {
        self.size.or_else(|| {
            let m = model?;
            self.windows
                .get(m)
                .or_else(|| self.windows.get(&model_label(m)))
                .copied()
        })
    }

    /// The snapshot of everything the agent has said; `None` while it has said nothing about its
    /// context (no total, window, commands, servers or breakdown). `model` is the agent's own id of
    /// the model it runs (its window is looked up by it), `label` the route the session was
    /// started on (the name the snapshot shows).
    pub(crate) fn snapshot(
        &self,
        turn: u32,
        model: Option<&str>,
        label: Option<&str>,
    ) -> Option<ContextSnapshot> {
        let window = self.window(model).or_else(|| self.window(label));
        let total = self.last_total.or(self.used);
        if self.report.is_none()
            && total.is_none()
            && window.is_none()
            && self.commands.is_none()
            && self.skills.is_none()
            && !self.mcp_reported
            && self.mcp.is_empty()
        {
            return None;
        }
        let mut s = self.report.clone().unwrap_or_default();
        s.turn = turn;
        if s.model.is_none() {
            s.model = label.or(model).map(model_label);
        }
        if s.total == 0 {
            s.total = total.unwrap_or(0);
        }
        if s.max == 0 {
            s.max = window.unwrap_or(0);
        }
        if s.slash_commands.is_none() {
            s.slash_commands = self.commands.map(|count| ContextCount { count, tokens: 0 });
        }
        if let Some(available) = &self.skills {
            if s.skills.is_none() {
                s.skills = Some(ContextCount {
                    count: available.count,
                    tokens: 0,
                });
                if available.count == 0 || !available.items.is_empty() {
                    s.details.get_or_insert_with(ContextDetails::default).skills =
                        Some(available.items.clone());
                }
            } else if let Some(skills) = s.details.as_mut().and_then(|d| d.skills.as_mut()) {
                let by_name: BTreeMap<_, _> = available
                    .items
                    .iter()
                    .map(|i| (i.name.as_str(), i))
                    .collect();
                for item in skills {
                    if let Some(info) = by_name.get(item.name.as_str()) {
                        if item.path.is_empty() {
                            item.path.clone_from(&info.path);
                        }
                        if item.source.is_empty() {
                            item.source.clone_from(&info.source);
                        }
                    }
                }
            }
        }
        // servers the agent reported a state for (grok) join the ones its breakdown lists (qwen)
        for (key, sv) in &self.mcp {
            let servers = &mut s.mcp.servers;
            if let Some(x) = servers.iter_mut().find(|x| mcp_key(&x.name) == *key) {
                x.status = sv.status.clone();
                if x.tools == 0 {
                    x.tools = sv.tools.unwrap_or(0);
                }
            } else if servers.len() < MAX_ITEMS {
                servers.push(McpServerState {
                    name: sv.name.clone(),
                    status: sv.status.clone(),
                    tools: sv.tools.unwrap_or(0),
                    tokens: 0,
                    observed: false,
                });
            }
        }
        let mut src: Vec<&str> = Vec::new();
        if !s.source.is_empty() {
            src.push(&s.source);
        }
        src.extend(self.sources.iter().copied());
        s.source = format!("acp: {}", src.join(" + "));
        Some(s)
    }
}

/// grok's server status in the words muster uses for MCP state (Claude Code's).
fn grok_status(status: &str, reason: &str) -> String {
    let r = reason.to_lowercase();
    match status {
        "ready" | "connected" => "connected".into(),
        _ if r.contains("auth") => "needs-auth".into(),
        "unavailable" | "failed" | "error" => "failed".into(),
        "disabled" => "disabled".into(),
        "" | "starting" | "pending" | "connecting" => "pending".into(),
        other => muster_core::sanitize::clean_trunc(other, 20),
    }
}

/// qwen's `qwen/status/session/context_usage` answer as a snapshot: its categories, files, MCP
/// tools and skills. A total of 0 (no reply yet) becomes the sum of its own categories, and the
/// source says the figures are its estimate.
fn qwen_report(r: &Value, home: &str) -> Option<ContextSnapshot> {
    let u = r.get("usage").filter(|u| u.is_object())?;
    let b = u.get("breakdown").unwrap_or(&Value::Null);
    let mut categories = Vec::new();
    let mut cat = |id: &str, name: &str, tokens: Option<u64>, kind: &str| {
        if let Some(tokens) = tokens {
            categories.push(ContextCategory {
                id: id.into(),
                name: name.into(),
                tokens,
                kind: kind.into(),
            });
        }
    };
    let files = match (n(b, "instructionFiles"), n(b, "memoryFiles")) {
        (None, None) => None,
        (a, m) => Some(a.unwrap_or(0).saturating_add(m.unwrap_or(0))),
    };
    cat(
        "system_prompt",
        "System prompt",
        n(b, "systemPrompt"),
        "used",
    );
    cat("system_tools", "System tools", n(b, "builtinTools"), "used");
    cat("mcp_tools", "MCP tools", n(b, "mcpTools"), "used");
    cat("memory_files", "Memory files", files, "used");
    cat("skills", "Skills", n(b, "skills"), "used");
    cat(
        "startup_context",
        "Startup context",
        n(b, "startupContext"),
        "used",
    );
    cat("messages", "Messages", n(b, "messages"), "used");
    cat("free_space", "Free space", n(b, "freeSpace"), "free");
    cat(
        "autocompact_buffer",
        "Autocompact buffer",
        n(b, "autocompactBuffer"),
        "buffer",
    );
    let file = |f: &Value, kind: &str| ContextFile {
        path: tilde(f.get("path").and_then(Value::as_str).unwrap_or(""), home),
        kind: kind.into(),
        tokens: n(f, "tokens").unwrap_or(0),
    };
    let memory_files: Vec<ContextFile> = arr(u, "instructionFiles")
        .iter()
        .map(|f| file(f, "Instructions"))
        .chain(arr(u, "memoryFiles").iter().map(|f| file(f, "Memory")))
        .take(MAX_ITEMS)
        .collect();
    let mut servers: BTreeMap<String, McpServerState> = BTreeMap::new();
    for t in arr(u, "mcpTools") {
        let name = t.get("name").and_then(Value::as_str).unwrap_or("");
        let Some((server, _)) = name.strip_prefix("mcp__").unwrap_or(name).split_once("__") else {
            continue;
        };
        if !servers.contains_key(server) && servers.len() >= MAX_ITEMS {
            continue;
        }
        let e = servers
            .entry(server.to_string())
            .or_insert_with(|| McpServerState {
                name: server.to_string(),
                status: "connected".into(),
                tools: 0,
                tokens: 0,
                observed: false,
            });
        e.tools += 1;
        e.tokens = e.tokens.saturating_add(n(t, "tokens").unwrap_or(0));
    }
    let mut servers: Vec<McpServerState> = servers.into_values().collect();
    servers.sort_by(|a, b| b.tokens.cmp(&a.tokens).then_with(|| a.name.cmp(&b.name)));
    let used = categories
        .iter()
        .filter(|c| c.kind == "used")
        .fold(0u64, |a, c| a.saturating_add(c.tokens));
    let reported = n(u, "totalTokens").unwrap_or(0);
    let estimated = u.get("isEstimated").and_then(Value::as_bool) == Some(true);
    Some(ContextSnapshot {
        details: u["skills"].as_array().and_then(|raw| {
            let skills: Vec<_> = raw
                .iter()
                .take(MAX_ITEMS)
                .filter_map(|v| skill_item(v, home, true))
                .collect();
            (raw.is_empty() || !skills.is_empty()).then_some(ContextDetails {
                skills: Some(skills),
                ..Default::default()
            })
        }),
        request: None,
        mcp_answered: false,
        turn: 0,
        source: format!(
            "qwen/status/session/context_usage{}",
            if estimated { " (qwen's estimate)" } else { "" }
        ),
        model: u
            .get("modelName")
            .and_then(Value::as_str)
            .filter(|m| !m.is_empty() && *m != "unknown")
            .map(str::to_string),
        total: if reported > 0 { reported } else { used },
        max: n(u, "contextWindowSize").unwrap_or(0),
        autocompact_threshold: b.pointer("/thresholds/auto").and_then(Value::as_u64),
        autocompact_enabled: None,
        categories,
        memory_files,
        mcp: ContextMcp {
            servers,
            tokens_loaded: n(b, "mcpTools").unwrap_or(0),
            tokens_instructions: 0,
            tokens_deferred: 0,
        },
        agents: None,
        skills: u
            .get("skills")
            .and_then(Value::as_array)
            .map(|a| ContextCount {
                count: a.len() as u64,
                tokens: n(b, "skills").unwrap_or(0),
            }),
        slash_commands: None,
        messages: ContextMessages::default(),
        tool_calls: Vec::new(),
    })
}

/// When the next snapshot goes out, and the request for the agent's own breakdown in flight.
#[derive(Debug, Default)]
pub(crate) struct Sched {
    /// A snapshot changed while no turn ran: (first change, last change).
    pub(crate) dirty: Option<(Instant, Instant)>,
    /// The last snapshot sent (an unchanged one is not sent again unless asked for).
    pub(crate) last: Option<ContextSnapshot>,
    /// The context request in flight: (its rpc id, the turn it was asked for, give up at).
    pub(crate) asking: Option<(u64, u32, Instant)>,
    /// Ask again once the request in flight is answered (a later turn ended meanwhile).
    pub(crate) again: bool,
    /// The agent refused the request: it is not asked again this session.
    pub(crate) ask_off: bool,
    /// The snapshot asked for by `Command::ContextUsage` goes out even when unchanged.
    pub(crate) force: bool,
}

impl Sched {
    pub(crate) fn changed(&mut self, now: Instant) {
        let first = self.dirty.map_or(now, |(f, _)| f);
        self.dirty = Some((first, now));
    }

    /// When a settled snapshot is due.
    pub(crate) fn due(&self) -> Option<Instant> {
        self.dirty
            .map(|(first, last)| (last + SETTLE).min(first + SETTLE_MAX))
    }

    pub(crate) fn deadline(&self) -> Option<Instant> {
        match (self.due(), self.asking.map(|a| a.2)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_names_are_the_most_specific_the_agent_gives() {
        // grok: `_meta["x.ai/tool"].name`; an MCP tool through its `use_tool`
        let grep =
            json!({"title": "grep", "_meta": {"x.ai/tool": {"name": "grep", "kind": "search"}}});
        assert_eq!(tool_name(&grep).as_deref(), Some("grep"));
        assert_eq!(tool_kind_of(&grep), "search");
        let mcp = json!({"title": "use_tool", "rawInput": {"tool_name": "fakeecho__echo"},
                         "_meta": {"x.ai/tool": {"name": "use_tool", "kind": "use_tool"}}});
        assert_eq!(tool_name(&mcp).as_deref(), Some("mcp__fakeecho__echo"));
        // qwen: `_meta.toolName`
        let q =
            json!({"title": "Read a.txt", "kind": "read", "_meta": {"toolName": "mcp__srv__look"}});
        assert_eq!(tool_name(&q).as_deref(), Some("mcp__srv__look"));
        // DSH: a title that is a name, with kind other
        let d = json!({"title": "read_file", "kind": "other"});
        assert_eq!(tool_name(&d).as_deref(), Some("read_file"));
        // a sentence title keeps the kind
        let s = json!({"title": "ls -la", "kind": "execute"});
        assert_eq!(tool_name(&s).as_deref(), Some("execute"));
        let o = json!({"title": "Search the web for x", "kind": "other"});
        assert_eq!(tool_name(&o).as_deref(), Some("other"));
        assert_eq!(tool_name(&json!({})), None);
    }

    #[test]
    fn grok_call_sums_match_its_prompt_result() {
        // the two calls of the PROVEN turn 2 (numbers as grok sent them)
        let mut c = AcpContext::default();
        c.models(&json!({"models": {"availableModels": [
            {"modelId": "grok-4.7", "_meta": {"totalContextTokens": 256000}}]}}));
        c.turn_begins();
        let first = c.call_completed(&json!({"input_tokens": 26340, "output_tokens": 110,
            "cache_read_input_tokens": 2176, "cache_creation_input_tokens": 0, "reasoning_tokens": 22}), Some("grok-4.7"));
        assert!(
            matches!(
                first,
                Some(Body::Usage {
                    cache_read: Some(2176),
                    context_used: Some(28516),
                    context_input: Some(26340),
                    context_cache_read: Some(2176),
                    ..
                })
            ),
            "{first:?}"
        );
        let last = c.call_completed(&json!({"input_tokens": 26814, "output_tokens": 73,
            "cache_read_input_tokens": 2176, "cache_creation_input_tokens": 0, "reasoning_tokens": 72}), Some("grok-4.7"));
        match last {
            Some(Body::Usage {
                input,
                output,
                thought,
                cache_read,
                context_used,
                context_cache_read,
                context_size,
                ..
            }) => {
                // `_meta.usage` of the prompt result is 57506 / 183 / 94 / 4352: its inputTokens
                // holds the cache, muster's `input` is the uncached rest (26340 + 26814 = 57506 - 4352)
                assert_eq!(
                    (input, output, thought, cache_read),
                    (Some(53154), Some(183), Some(94), Some(4352))
                );
                // = the flat `_meta.inputTokens` of the prompt result
                assert_eq!((context_used, context_size), (Some(28990), Some(256000)));
                // the call's own cache read, not the turn's 4352 (a point would show double)
                assert_eq!(context_cache_read, Some(2176));
            }
            other => panic!("{other:?}"),
        }
        let r = json!({"stopReason": "end_turn", "_meta": {"inputTokens": 28990, "outputTokens": 73,
            "totalTokens": 29070, "usage": {"inputTokens": 57506, "modelCalls": 2}}});
        assert_eq!(c.prompt_result(&r), Some((28990, None)));
        // the flat figures with the call's own cache read (the fixture's shape); a figure larger
        // than the prompt it is part of is no call's own
        let flat = |cached: u64| {
            json!({"_meta": {"inputTokens": 28990, "cachedReadTokens": cached,
                "usage": {"inputTokens": 57506, "cachedReadTokens": 4352}}})
        };
        assert_eq!(c.prompt_result(&flat(2176)), Some((28990, Some(2176))));
        assert_eq!(c.prompt_result(&flat(30000)), Some((28990, None)));
        c.prompt_result(&r);
        let s = c.snapshot(2, Some("grok-4.7"), None).unwrap();
        assert_eq!((s.turn, s.total, s.max), (2, 29070, 256000));
    }

    #[test]
    fn nothing_reported_is_no_snapshot() {
        let c = AcpContext::default();
        assert!(c.snapshot(0, Some("m"), None).is_none());
    }

    #[test]
    fn mcp_state_follows_the_agent() {
        let mut c = AcpContext::default();
        assert_eq!(
            c.mcp_notification(
                "_x.ai/mcp/servers_updated",
                &json!({"mcpServers": [
                {"name": "a", "source": "local", "type": "stdio", "command": "FAKE"},
                {"name": "b.c", "source": "local", "type": "stdio"}]})
            ),
            Some(true)
        );
        c.mcp_notification(
            "_x.ai/mcp/server_status",
            &json!({"name": "a", "status": "ready", "reason": "initialized", "tools": null}),
        );
        c.mcp_notification(
            "_x.ai/mcp/server_status",
            &json!({"name": "b.c", "status": "unavailable", "reason": "handshake_failed"}),
        );
        c.mcp_notification("_x.ai/mcp/tools_changed", &json!({"serverName": "a", "tools": [{"name": "x"}, {"name": "y", "enabled": false}, {"name": "z"}]}));
        assert_eq!(c.mcp_notification("_x.ai/other", &json!({})), None);
        let s = c.snapshot(0, None, None).unwrap();
        let got: Vec<(&str, &str, u64)> = s
            .mcp
            .servers
            .iter()
            .map(|x| (x.name.as_str(), x.status.as_str(), x.tools))
            .collect();
        assert_eq!(got, [("a", "connected", 2), ("b.c", "failed", 0)]);
        // a server dropped from the configuration is gone
        c.mcp_notification(
            "_x.ai/mcp/servers_updated",
            &json!({"mcpServers": [{"name": "a"}]}),
        );
        assert_eq!(c.snapshot(0, None, None).unwrap().mcp.servers.len(), 1);
        // no server at all is a report too (the lean grok build runs none)
        let mut e = AcpContext::default();
        e.mcp_notification("_x.ai/mcp/servers_updated", &json!({"mcpServers": []}));
        let s = e.snapshot(0, None, None).unwrap();
        assert!(s.mcp.servers.is_empty() && s.source.contains("_x.ai/mcp"));
    }

    #[test]
    fn qwen_report_maps_its_own_breakdown() {
        let r = json!({"v": 1, "usage": {"modelName": "fake-model-1", "totalTokens": 0, "contextWindowSize": 1000000,
            "breakdown": {"systemPrompt": 4176, "builtinTools": 6181, "mcpTools": 30, "instructionFiles": 211,
                "memoryFiles": 1452, "skills": 8347, "startupContext": 1046, "messages": 0, "cachedTokens": 0,
                "freeSpace": 828557, "autocompactBuffer": 150000, "thresholds": {"auto": 850000}},
            "builtinTools": [{"name": "read_file", "tokens": 762}],
            "mcpTools": [{"name": "srv__look", "tokens": 20}, {"name": "srv__find", "tokens": 10}],
            "instructionFiles": [{"path": "/h/proj/QWEN.md", "tokens": 211}],
            "memoryFiles": [{"path": "auto memory", "tokens": 1452}],
            "skills": [{"name": "a", "tokens": 5, "loaded": false}, {"name": "b", "tokens": 7, "loaded": true}],
            "isEstimated": true}});
        let s = qwen_report(&r, "/h").unwrap();
        // before any reply the total is the sum of qwen's own categories (its estimate)
        assert_eq!(s.total, 4176 + 6181 + 30 + 211 + 1452 + 8347 + 1046);
        assert_eq!((s.max, s.autocompact_threshold), (1000000, Some(850000)));
        assert!(s.source.contains("estimate"));
        let ids: Vec<&str> = s.categories.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "system_prompt",
                "system_tools",
                "mcp_tools",
                "memory_files",
                "skills",
                "startup_context",
                "messages",
                "free_space",
                "autocompact_buffer"
            ]
        );
        assert_eq!(s.categories[3].tokens, 211 + 1452);
        assert_eq!(s.memory_files[0].path, "~/proj/QWEN.md");
        assert_eq!(s.mcp.servers[0].name, "srv");
        assert_eq!(
            (
                s.mcp.servers[0].tools,
                s.mcp.servers[0].tokens,
                s.mcp.tokens_loaded
            ),
            (2, 30, 30)
        );
        assert_eq!(
            s.skills.as_ref().map(|k| (k.count, k.tokens)),
            Some((2, 8347))
        );
        assert!(qwen_report(&json!({"error": 1}), "/h").is_none());
    }

    #[test]
    fn skill_names_and_load_state_follow_only_native_evidence() {
        let mut c = AcpContext::default();
        c.commands(&json!({"availableCommands":[{"name":"skills"}]}), "/h");
        assert!(c.snapshot(0, None, None).unwrap().skills.is_none());
        let commands = json!({"_meta":{"availableSkills":["alpha","beta"],"availableSkillDetails":[
            {"name":"beta","body":"private content","description":"private description",
             "filePath":"/h/.qwen/skills/beta/SKILL.md","level":"user","modelInvocable":true}
        ]}});
        assert!(c.commands(&commands, "/h"));
        assert!(!c.commands(&commands, "/h"));
        let snap = c.snapshot(0, None, None).unwrap();
        assert_eq!(
            serde_json::to_value(snap.details.unwrap()).unwrap(),
            json!({
                "skills": [{"name":"alpha","path":"","source":""},{"name":"beta","path":"~/.qwen/skills/beta/SKILL.md","source":"user"}]
            })
        );

        let report = json!({"usage":{"breakdown":{},"skills":[
            {"name":"beta","loaded":true,"tokens":12},{"name":"alpha","loaded":false},{"name":"gamma"}
        ]}});
        assert!(c.report(&report, "/h"));
        let skills = c
            .snapshot(1, None, None)
            .unwrap()
            .details
            .unwrap()
            .skills
            .unwrap();
        assert_eq!(skills[0].path, "~/.qwen/skills/beta/SKILL.md");
        assert_eq!(
            (
                skills[0].loaded,
                skills[0].tokens,
                skills[0].tokens_estimated
            ),
            (Some(true), Some(12), true)
        );
        assert_eq!((skills[1].loaded, skills[1].tokens), (Some(false), None));
        assert_eq!(skills[2].loaded, None);

        // The name count stayed the same, but the available skills changed.
        assert!(c.commands(
            &json!({"_meta":{"availableSkills":["alpha","gamma"]}}),
            "/h"
        ));
        let skills = c
            .snapshot(1, None, None)
            .unwrap()
            .details
            .unwrap()
            .skills
            .unwrap();
        assert_eq!(skills[1].name, "gamma");
        assert!(skills.iter().all(|i| i.loaded.is_none()));
        c.commands(&json!({"_meta":{"availableSkills":[]}}), "/h");
        assert_eq!(
            c.snapshot(2, None, None).unwrap().details.unwrap().skills,
            Some(vec![])
        );

        let mut c = AcpContext::default();
        assert!(c.report(&report, "/h"));
        assert!(c.commands(&commands, "/h")); // the detailed catalog can arrive after the snapshot
        assert_eq!(
            c.snapshot(1, None, None)
                .unwrap()
                .details
                .unwrap()
                .skills
                .unwrap()[0]
                .loaded,
            Some(true)
        );
    }

    #[test]
    fn native_skill_rows_are_bounded_and_masked() {
        let mut raw: Vec<_> = (0..MAX_ITEMS + 30)
            .map(|i| json!({"name":format!("skill{i}")}))
            .collect();
        raw[0] =
            json!({"name":"A\u{202e}B","filePath":"/h/token=private-value", "body":"private body"});
        raw[1] = json!({"name":"x".repeat(5000)});
        let r = qwen_report(&json!({"usage":{"breakdown":{},"skills":raw}}), "/h").unwrap();
        assert_eq!(r.skills.unwrap().count, (MAX_ITEMS + 30) as u64);
        let rows = r.details.unwrap().skills.unwrap();
        assert_eq!(rows.len(), MAX_ITEMS);
        assert_eq!(rows[0].name, "AB");
        assert!(!rows[0].path.contains("private-value"));
        assert!(rows[1].name.chars().count() <= 257);
    }

    /// A hostile agent's numbers never panic the session (sums saturate) and never grow a list
    /// without bound.
    #[test]
    fn hostile_numbers_and_lists_are_bounded() {
        let big = u64::MAX;
        let mut c = AcpContext::default();
        c.models(&json!({"models": {"availableModels": [{"modelId": "m", "_meta": {"totalContextTokens": big}}]}}));
        for _ in 0..3 {
            c.call_completed(
                &json!({"input_tokens": big, "output_tokens": big, "cache_read_input_tokens": big,
                "cache_creation_input_tokens": big, "reasoning_tokens": big}),
                Some("m"),
            );
        }
        c.prompt_result(&json!({"_meta": {"inputTokens": big, "outputTokens": big, "usage": {}}}));
        let s = c.snapshot(1, Some("m"), None).unwrap();
        assert_eq!((s.total, s.max), (big, big));
        let r = json!({"usage": {"totalTokens": 0, "contextWindowSize": big,
            "breakdown": {"systemPrompt": big, "builtinTools": big, "instructionFiles": big, "memoryFiles": big},
            "mcpTools": [{"name": "a__x", "tokens": big}, {"name": "a__y", "tokens": big}]}});
        let q = qwen_report(&r, "/h").unwrap();
        assert_eq!((q.total, q.mcp.servers[0].tokens), (big, big));
        let many: Vec<Value> = (0..2000)
            .map(|i| json!({"name": format!("s{i}")}))
            .collect();
        c.mcp_notification("_x.ai/mcp/servers_updated", &json!({"mcpServers": many}));
        assert!(c.snapshot(1, Some("m"), None).unwrap().mcp.servers.len() <= MAX_ITEMS);
    }

    #[test]
    fn settling_waits_for_quiet_but_not_forever() {
        let mut s = Sched::default();
        let t0 = Instant::now();
        s.changed(t0);
        assert_eq!(s.due(), Some(t0 + SETTLE));
        s.changed(t0 + Duration::from_millis(1900));
        assert_eq!(s.due(), Some(t0 + SETTLE_MAX));
    }
}
