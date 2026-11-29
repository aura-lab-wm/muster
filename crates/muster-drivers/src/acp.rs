//! Agent Client Protocol over stdio. Message shapes follow the ACP SDK schema
//! (`@agentclientprotocol/sdk` 1.4.0, `schema/schema.json`) and what grok actually sends.
//!
//! muster's client capabilities are all false: an agent that calls `fs/*` or `terminal/*` gets
//! JSON-RPC `-32601`.

use crate::acp_context::{self, AcpContext, Sched};
use crate::proto::{classify_error, rpc_error_text, Ctx, Proto, SwitchError};
use crate::{Command, LaunchSpec, Policy, SessionInfo};
use muster_core::event::*;
use muster_core::probe::acp_initialize_params;
use muster_core::rpc::{self, Frame};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::Instant;

enum Pending {
    Initialize,
    NewSession,
    Prompt,
    SetModel(String),
    /// A model switch the session asked for after ready (`true` = through a config option). The
    /// answer goes to whoever is waiting for it ([`Ctx::switch_done`]); nothing changes unless
    /// the agent confirms the model.
    Switch(String, bool),
    /// A plain model the agent offered, being selected while the session opens. `true` when it was
    /// asked through a config option (whose reply must show the new state), `false` through
    /// `session/set_model` (whose reply is empty by the protocol: success is the confirmation).
    SelectPlain(String, bool),
    /// The model the route asked for, being selected while the session opens (before any prompt).
    Select(String),
    /// The agent's own breakdown of its context window, asked for after this many turns ended.
    Context(u32),
}

struct PendingPerm {
    rpc_id: Value,
    /// (kind, optionId) as the agent offered them.
    options: Vec<(PermKind, String)>,
}

struct CompactionLifecycle {
    id: String,
    has_summary: bool,
    finished: bool,
}

pub struct Acp {
    agent: String,
    build: String,
    route: Option<String>,
    cwd: String,
    next_id: u64,
    pending: HashMap<u64, Pending>,
    session_id: Option<String>,
    info: SessionInfo,
    ready: bool,
    failed: Option<String>,
    model_ids: Vec<String>,
    model_option: Option<String>,
    /// Every value the model option offers (flattened across groups).
    model_values: Vec<String>,
    /// The display names the agent advertised, by model id or option value. A model whose id
    /// looks innocent but whose name is the denylisted family's is as banned as its id.
    model_names: HashMap<String, String>,
    /// Model ids (and their labels) the denylist rejected by id, by any display name the agent
    /// ever advertised for them, or by the endpoint they are sent to (the plan's
    /// `LaunchSpec::rejected_ids`, or an advertised `_meta.baseUrl`). Sticky: a later, innocent
    /// re-advertisement never clears one.
    rejected: HashSet<String>,
    /// Set when the agent reported a model other than the one this session was verified on; the
    /// host ends the session.
    drift: Option<String>,
    /// The agent's `thought_level` option value, when it has one. Some agents (agy) split a route
    /// `<model>-<level>` into a model option and a level option and report them separately.
    thought_level: Option<String>,
    /// No model was asked for (the Default route, or none): the agent's own live model is read
    /// before ready and the start fails closed when it is absent or not allowed.
    verify_default: bool,
    /// The model the route asked for. When set, the session is not ready until the agent has
    /// confirmed it; a failed or mismatched switch fails the start and no prompt is sent.
    want_model: Option<String>,
    /// A model the agent offered, selected by its plain id (see `LaunchSpec::select_model`).
    select_model: Option<String>,
    /// The model a switch in flight asks for: the agent may announce it before it answers.
    switching: Option<String>,
    turn: Option<(u64, Instant)>,
    queue: VecDeque<String>,
    open_role: Option<Role>,
    perms: HashMap<String, PendingPerm>,
    perm_order: Vec<String>,
    /// `usage_update` cost is cumulative for the session; a turn reports the part since it began.
    cost_cum: f64,
    cost_base: f64,
    /// The baseline of the turn before, and whether a trailing update for it may still arrive:
    /// a `usage_update` that comes before any other update of the new turn belongs to the old one.
    cost_base_prev: f64,
    late_open: bool,
    turns_started: u32,
    turns_ended: u32,
    /// What the agent reported about its context window, and when the next snapshot goes out.
    ctx: AcpContext,
    // ACP upserts one lifecycle per ID. Track summary presence without retaining its contents.
    compactions: VecDeque<CompactionLifecycle>,
    sched: Sched,
    home: String,
}

fn id_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn tool_kind(k: &str) -> ToolKind {
    match k {
        "read" => ToolKind::Read,
        "edit" | "delete" | "move" => ToolKind::Edit,
        "search" => ToolKind::Search,
        "execute" => ToolKind::Run,
        "fetch" => ToolKind::Fetch,
        "think" => ToolKind::Think,
        _ => ToolKind::Other,
    }
}

fn tool_status(s: &str) -> ToolStatus {
    match s {
        "pending" => ToolStatus::Pending,
        "completed" => ToolStatus::Ok,
        "failed" => ToolStatus::Failed,
        _ => ToolStatus::Running,
    }
}

fn perm_kind(s: &str) -> Option<PermKind> {
    Some(match s {
        "allow_once" => PermKind::AllowOnce,
        "allow_always" => PermKind::AllowAlways,
        "reject_once" => PermKind::RejectOnce,
        "reject_always" => PermKind::RejectAlways,
        _ => return None,
    })
}

fn u(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

/// What each ACP agent's token numbers mean. ACP leaves it open (its usage RFD defines
/// `inputTokens` only "according to the final accounting semantics"), and muster's `input` is the
/// UNCACHED input for every agent (see `Body::Usage`), so the mapping is per agent:
/// * grok 1.0.88 (PROVEN, wire traces 2026-11-16): no `usage` in the prompt result; `_meta` holds
///   the last model call flat and `_meta.usage` the turn's sums, and in both `inputTokens` is the
///   WHOLE prompt, the cache included (28509 = 26333 + 2176 read from the cache), so muster subtracts
///   `cachedReadTokens` and `cacheCreationTokens`. Its per-call `response_completed` usage
///   (`acp_context`) has `input_tokens` without the cache.
/// * agy 1.5.9 (a live turn, 2026-11-28, gemini-4-neon-high): `usage.inputTokens` is WITHOUT the
///   cache (48,925 beside 270,204 read from it); its `cachedWriteTokens` is 0 on every turn, as
///   Gemini reports no cache writes, so that 0 is "not reported" (`None`).
/// * muse 1.4.20, copilot 0.0.400 (PROVEN) and DSH (inferred): no token numbers in the prompt
///   result; kimi and qwen (inferred): only `usage_update` (a context size, no split).
/// * Any other agent, and grok's standard `usage` (which grok has not been seen to send): the
///   numbers as it sends them (its `inputTokens` taken as uncached; not checked against any agent).
///
/// `meta`: the figures are grok's `_meta` ones (flat or under `_meta.usage`).
fn input_holds_the_cache(agent: &str, meta: bool) -> bool {
    meta && agent == "grok"
}

/// See [`input_holds_the_cache`]: an agent whose cache-write figure is a placeholder (agy's 0).
fn writes_not_reported(agent: &str) -> bool {
    agent == "agy"
}

/// Token numbers from a `session/prompt` result of `agent` (see [`input_holds_the_cache`]). The
/// standard place is `result.usage`; grok puts them in `result._meta` (flat, and again under
/// `_meta.usage`).
pub fn usage_from_prompt_result(result: &Value, agent: &str) -> Option<Body> {
    let candidates = [
        (result.get("usage"), false),
        (result.pointer("/_meta/usage"), true),
        (result.get("_meta"), true),
    ];
    for (c, meta) in candidates {
        let Some(c) = c.filter(|c| c.is_object()) else {
            continue;
        };
        let first = |keys: &[&str]| keys.iter().find_map(|k| u(c, k));
        let (input, output) = (
            first(&["inputTokens", "input_tokens"]),
            first(&["outputTokens", "output_tokens"]),
        );
        if input.is_none() && output.is_none() {
            continue;
        }
        let cache_read = first(&["cachedReadTokens", "cache_read_input_tokens"]);
        let cache_write = first(&["cachedWriteTokens", "cacheCreationTokens"])
            .filter(|_| !writes_not_reported(agent));
        let input = if input_holds_the_cache(agent, meta) {
            // the whole prompt less its cache part; unknown when the cache part is
            input.and_then(|i| {
                let rest = i.saturating_sub(cache_read?);
                Some(rest.saturating_sub(cache_write.unwrap_or(0)))
            })
        } else {
            input
        };
        return Some(Body::Usage {
            input,
            output,
            thought: first(&["thoughtTokens", "reasoningTokens", "thought_tokens"]),
            cache_read,
            cache_write,
            cache_write_1h: None,
            context_used: None,
            context_input: None,
            context_cache_read: None,
            context_cache_write: None,
            context_cache_write_1h: None,
            context_size: None,
            cost_usd: None,
            source: UsageSource::Stream,
        });
    }
    None
}

fn content_text(c: &Value) -> Option<String> {
    (c.get("type").and_then(Value::as_str) == Some("text"))
        .then(|| c.get("text").and_then(Value::as_str).map(str::to_string))
        .flatten()
}

impl Acp {
    fn id(&mut self, p: Pending) -> u64 {
        self.next_id += 1;
        self.pending.insert(self.next_id, p);
        self.next_id
    }

    fn request(&mut self, cx: &mut Ctx, p: Pending, method: &str, params: Value) {
        let id = self.id(p);
        cx.write(rpc::request(id, method, params));
    }

    fn close_run(&mut self, cx: &mut Ctx) {
        if let Some(role) = self.open_role.take() {
            cx.emit(Body::MessageEnd { role });
        }
    }

    fn chunk(&mut self, cx: &mut Ctx, role: Role, text: String) {
        if self.open_role != Some(role) {
            self.close_run(cx);
            self.open_role = Some(role);
        }
        cx.emit(Body::Chunk { role, text });
    }

    fn fail(&mut self, cx: &mut Ctx, err: &Value, what: &str) {
        let code = err.get("code").and_then(Value::as_i64);
        let msg = &rpc_error_text(err, "error");
        let (kind, retry) = classify_error(code, msg);
        let full = format!("{what}: {msg}");
        cx.error(kind, &full, retry);
        self.failed = Some(muster_core::sanitize::mask_trunc(&full, 300));
    }

    /// Fail the start closed: say so, and let the host end the child before any prompt is sent.
    fn fail_start(&mut self, cx: &mut Ctx, why: &str) {
        let msg = format!(
            "{} could not switch to {}; nothing was sent ({why})",
            self.agent.to_uppercase(),
            self.want_model
                .as_deref()
                .or(self.select_model.as_deref())
                .unwrap_or("the route's model"),
        );
        cx.error(ErrorKind::Agent, &msg, false);
        self.failed = Some(muster_core::sanitize::mask_trunc(&msg, 300));
    }

    /// The handshake is complete: announce the session.
    fn become_ready(&mut self, cx: &mut Ctx) {
        self.ready = true;
        // what the handshake said goes out once the updates that follow it have settled
        self.ctx_changed();
        cx.emit(Body::SessionStarted {
            agent: self.agent.clone(),
            build: self.build.clone(),
            route: self.route.clone(),
            model_reported: self.info.model_reported.clone(),
            agent_session_id: self.info.agent_session_id.clone(),
            capabilities: self.info.capabilities.clone(),
        });
    }

    /// Is this model value banned by its id, by the display name the agent advertised for it, or
    /// because it was rejected earlier (rejections are sticky)?
    fn banned_model(&self, v: &str) -> bool {
        model_keys(v).iter().any(|k| {
            muster_core::denylist::is_banned(k)
                || self.rejected.contains(k)
                || self
                    .model_names
                    .get(k)
                    .is_some_and(|n| muster_core::denylist::is_banned(n))
        })
    }

    /// Take in the models, display names and endpoints a reply or update advertises. A name never
    /// replaces a rejected one: a banned name followed by an innocent duplicate stays banned, and
    /// a model the agent says it sends to the denylisted family's endpoint is rejected for good.
    fn ingest_models(&mut self, v: &Value) {
        if let Some(models) = available_models(v) {
            self.model_ids = models
                .iter()
                .filter_map(|m| m.get("modelId")?.as_str().map(str::to_string))
                .collect();
        }
        if let Some(options) = v.get("configOptions").and_then(Value::as_array) {
            // ACP sends the complete config option list, including an empty list when removed.
            let model = model_option(options);
            self.model_option = model.and_then(|o| o["id"].as_str()).map(str::to_string);
            self.model_values = model.map(option_values).unwrap_or_default();
        }
        for id in advertised_to_banned_endpoint(v) {
            self.rejected.extend(model_keys(&id));
        }
        for (id, name) in advertised_names(v) {
            let bad =
                muster_core::denylist::is_banned(&id) || muster_core::denylist::is_banned(&name);
            for k in model_keys(&id) {
                let was_bad = self
                    .model_names
                    .get(&k)
                    .is_some_and(|n| muster_core::denylist::is_banned(n));
                if bad || was_bad {
                    self.rejected.insert(k.clone());
                }
                // an innocent name never replaces a banned one
                if !was_bad {
                    self.model_names.insert(k, name.clone());
                }
            }
        }
    }

    /// Is this model value the one the session was verified on? `None` when the session is not
    /// pinned to a route (the agent's own default).
    fn is_pinned_model(&self, v: &str) -> Option<bool> {
        if let Some(want) = &self.want_model {
            return Some(model_value_is(v, want));
        }
        let split = |sel: &str| {
            plain_is(v, sel)
                // the agent's own split of `<model>-<level>`: the model option plus the level option
                || self.thought_level.as_ref().is_some_and(|l| {
                    unprefixed(sel) == format!("{}-{l}", unprefixed(&model_label(v)))
                })
        };
        self.select_model
            .as_ref()
            .map(|sel| split(sel) || self.switching.as_ref().is_some_and(|t| split(t)))
    }

    /// Does the reply to a plain model selection prove the agent runs `want`? A config option
    /// answers with its new state, which must be the model asked for; `session/set_model` has an
    /// empty result, so an explicit success is the answer unless the reply names a model, which
    /// must then be the one asked for. The model must not have been rejected by anything the
    /// reply said (the reply is ingested first).
    fn plain_confirmed(&self, by_option: bool, result: Option<&Value>, want: &str) -> bool {
        let state = result
            .and_then(|r| r.get("configOptions"))
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter()
                    .find(|o| o.get("category").and_then(Value::as_str) == Some("model"))
            })
            .and_then(|o| o.get("currentValue").and_then(Value::as_str));
        match (by_option, state) {
            (true, Some(got)) => !self.banned_model(got) && plain_is(got, want),
            (true, None) => false,
            (false, _) => {
                let named = result
                    .and_then(|r| r.pointer("/models/currentModelId"))
                    .and_then(Value::as_str);
                !self.banned_model(want)
                    && named.is_none_or(|got| !self.banned_model(got) && plain_is(got, want))
            }
        }
    }

    /// Does a reply to a switch show the agent still on the model the session was pinned to?
    fn reply_names_recorded_model(&self, by_option: bool, result: Option<&Value>) -> bool {
        let Some(cur) = self.select_model.as_deref() else {
            return false;
        };
        let named = if by_option {
            result
                .and_then(|r| r.get("configOptions"))
                .and_then(Value::as_array)
                .and_then(|a| {
                    a.iter()
                        .find(|o| o.get("category").and_then(Value::as_str) == Some("model"))
                })
                .and_then(|o| o.get("currentValue").and_then(Value::as_str))
        } else {
            result
                .and_then(|r| r.pointer("/models/currentModelId"))
                .and_then(Value::as_str)
        };
        named.is_some_and(|got| !self.banned_model(got) && plain_is(got, cur))
    }

    /// Remember the agent's thought level (`thought_level` config option) from a reply or update.
    fn note_level(&mut self, v: &Value) {
        for o in v
            .get("configOptions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|o| o.get("category").and_then(Value::as_str) == Some("thought_level"))
        {
            if let Some(l) = o.get("currentValue").and_then(Value::as_str) {
                self.thought_level = Some(l.to_string());
            }
        }
    }

    /// A model change the agent reported after ready: enforce the verified identity. A banned model,
    /// or any model but the route's, ends the session with an error.
    fn on_model_report(&mut self, cx: &mut Ctx, up: &Value) {
        self.ingest_models(up);
        self.note_level(up);
        if !self.ready || self.drift.is_some() {
            return;
        }
        let mut named: Vec<String> = ["currentModelId", "modelId", "model"]
            .iter()
            .filter_map(|k| up.get(*k).and_then(Value::as_str))
            .map(str::to_string)
            .collect();
        // what the update names as the current model (the others may name any model)
        let mut current: Option<String> = up
            .get("currentModelId")
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(m) = up.pointer("/models/currentModelId").and_then(Value::as_str) {
            named.push(m.to_string());
            current = Some(m.to_string());
        }
        for o in up
            .get("configOptions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|o| o.get("category").and_then(Value::as_str) == Some("model"))
        {
            if let Some(v) = o.get("currentValue").and_then(Value::as_str) {
                named.push(v.to_string());
                current = Some(v.to_string());
            }
        }
        for m in named {
            let off_route = self.is_pinned_model(&m) == Some(false);
            if self.banned_model(&m) || off_route {
                return self.drift_to(cx, &m);
            }
        }
        // Everything this update named is accepted: its current model is the one the session runs
        // now, and is the one every later metadata change is checked against.
        if let Some(c) = current {
            self.info.model_reported = Some(model_label(&c));
        }
        // Whatever this update said, the model the session is running is checked again against
        // everything now known: a name that arrives without a current id can reject it.
        if let Some(cur) = self.info.model_reported.clone() {
            if self.banned_model(&cur) {
                self.drift_to(cx, &cur);
            }
        }
    }

    /// Does a reply name a banned current model (by id or by any display name known)?
    fn confirmed_banned(&self, result: Option<&Value>) -> bool {
        let Some(r) = result else { return false };
        let mut named: Vec<&str> = Vec::new();
        named.extend(r.pointer("/models/currentModelId").and_then(Value::as_str));
        named.extend(
            r.get("configOptions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|o| o.get("category").and_then(Value::as_str) == Some("model"))
                .filter_map(|o| o.get("currentValue").and_then(Value::as_str)),
        );
        named.into_iter().any(|m| self.banned_model(m))
    }

    /// The session is on a model it must not be on: say so and let the host end it.
    fn drift_to(&mut self, cx: &mut Ctx, m: &str) {
        let shown = if self.banned_model(m) {
            muster_core::denylist::BANNED_PLACEHOLDER.to_string()
        } else {
            muster_core::sanitize::mask_trunc(&model_label(m), 80)
        };
        let msg = format!(
            "{} changed the model to {shown} mid-session; the session was stopped",
            self.agent.to_uppercase()
        );
        cx.error(ErrorKind::Agent, &msg, false);
        self.drift = Some(msg);
    }

    /// Fail the start closed with a plain reason about the agent's own model.
    fn fail_model(&mut self, cx: &mut Ctx, what: &str) {
        let msg = format!("{} {what}; nothing was sent", self.agent.to_uppercase());
        cx.error(ErrorKind::Agent, &msg, false);
        self.failed = Some(muster_core::sanitize::mask_trunc(&msg, 300));
    }

    /// Before ready: make the agent run the route's model, or fail closed. The agent's own
    /// default is never trusted; a banned model is never accepted, whatever was asked.
    fn settle_model(&mut self, cx: &mut Ctx) {
        let Some(want) = self.want_model.clone() else {
            return self.settle_plain(cx);
        };
        if self.banned_model(&want) {
            return self.fail_start(cx, "that model is not allowed");
        }
        let current = self.info.model_reported.clone().unwrap_or_default();
        if !self.banned_model(&current) && model_value_is(&current, &want) {
            self.info.model_reported = Some(model_label(&current));
            return self.become_ready(cx);
        }
        let sid = self.session_id.clone().unwrap_or_default();
        if let (Some(opt), Some(value)) = (
            self.model_option.clone(),
            self.model_values
                .iter()
                .find(|v| !self.banned_model(v) && model_value_is(v, &want))
                .cloned(),
        ) {
            self.request(
                cx,
                Pending::Select(want),
                "session/set_config_option",
                json!({"sessionId": sid, "configId": opt, "value": value}),
            );
        } else if let Some(id) = self
            .model_ids
            .iter()
            .find(|v| !self.banned_model(v) && model_value_is(v, &want))
            .cloned()
        {
            self.request(
                cx,
                Pending::Select(want),
                "session/set_model",
                json!({"sessionId": sid, "modelId": id}),
            );
        } else {
            self.fail_start(cx, "the agent does not offer it");
        }
    }

    /// A model the agent itself offered, selected by its plain id before the session is ready.
    /// Fails the start closed when the agent does not offer it or will not switch to it.
    fn settle_plain(&mut self, cx: &mut Ctx) {
        let Some(want) = self.select_model.clone() else {
            if !self.verify_default {
                return self.become_ready(cx);
            }
            // The agent's own default: never trusted, read from the live session.
            let live = self.info.model_reported.clone().unwrap_or_default();
            if live.trim().is_empty() {
                return self.fail_model(cx, "did not say which model it runs");
            }
            if self.banned_model(&live) {
                return self.fail_model(cx, "runs a model that is not allowed");
            }
            return self.become_ready(cx);
        };
        if self.banned_model(&want) {
            return self.fail_start(cx, "that model is not allowed");
        }
        let current = self.info.model_reported.clone().unwrap_or_default();
        if !self.banned_model(&current) && plain_is(&current, &want) {
            self.info.model_reported = Some(want);
            return self.become_ready(cx);
        }
        let sid = self.session_id.clone().unwrap_or_default();
        let by_option = self.model_option.clone().zip(
            self.model_values
                .iter()
                .find(|v| !self.banned_model(v) && plain_is(v, &want))
                .cloned(),
        );
        if let Some((opt, value)) = by_option {
            self.request(
                cx,
                Pending::SelectPlain(want, true),
                "session/set_config_option",
                json!({"sessionId": sid, "configId": opt, "value": value}),
            );
        } else if let Some(id) = self
            .model_ids
            .iter()
            .find(|v| !self.banned_model(v) && plain_is(v, &want))
            .cloned()
        {
            self.request(
                cx,
                Pending::SelectPlain(want.clone(), false),
                "session/set_model",
                json!({"sessionId": sid, "modelId": id}),
            );
        } else {
            self.fail_start(cx, "the agent does not offer it");
        }
    }

    /// Something the agent reported about its context changed. Outside a turn the snapshot goes
    /// out once the updates settle; in a turn, at its end.
    fn ctx_changed(&mut self) {
        if self.turn.is_none() {
            self.sched.changed(Instant::now());
        }
    }

    /// Send the snapshot now: ask the agent for its own breakdown when it has one (one request in
    /// flight; a later one is asked once it is answered), else build it from what it reported.
    fn ctx_emit(&mut self, cx: &mut Ctx) {
        self.sched.dirty = None;
        if !self.ready || self.drift.is_some() {
            return;
        }
        let turn = self.turns_ended;
        let ask = acp_context::context_method(&self.agent).filter(|_| !self.sched.ask_off);
        if let (Some(method), Some(sid)) = (ask, self.session_id.clone()) {
            if self.sched.asking.is_some() {
                self.sched.again = true;
                return;
            }
            let id = self.id(Pending::Context(turn));
            cx.write(rpc::request(
                id,
                method,
                json!({"sessionId": sid, "detail": true}),
            ));
            self.sched.asking = Some((id, turn, Instant::now() + acp_context::ASK_WAIT));
            return;
        }
        self.ctx_send(cx, turn);
    }

    /// Emit the snapshot of what the agent reported, unless it is the one sent last (a refresh
    /// sends it anyway).
    fn ctx_send(&mut self, cx: &mut Ctx, turn: u32) {
        let force = std::mem::take(&mut self.sched.force);
        // the route the session runs (agy reports a route `<model>-<level>` as its model option
        // and a level option): the name every other view of the session uses
        let label = self
            .select_model
            .clone()
            .or_else(|| self.want_model.as_deref().map(model_label));
        let Some(s) =
            self.ctx
                .snapshot(turn, self.info.model_reported.as_deref(), label.as_deref())
        else {
            return;
        };
        if !force && self.sched.last.as_ref() == Some(&s) {
            return;
        }
        let mut outgoing = s.clone();
        if let Some(last) = &self.sched.last {
            if last.details == s.details {
                outgoing.details = None;
            } else if s.details.is_none() {
                // On the wire an absent details field means reuse the last inventory.
                outgoing.details = Some(Default::default());
            }
        }
        self.sched.last = Some(s);
        cx.emit(Body::ContextUsage {
            snapshot: Box::new(outgoing),
        });
    }

    /// The answer to a context request (never an error event: a refusal or a late answer must not
    /// end or fail the session; an agent that refuses is not asked again).
    fn ctx_answer(
        &mut self,
        id: &Value,
        turn: u32,
        result: Option<&Value>,
        error: Option<&Value>,
        cx: &mut Ctx,
    ) {
        if self.sched.asking.is_some_and(|a| Some(a.0) == id.as_u64()) {
            self.sched.asking = None;
        }
        match (result, error) {
            (_, Some(_)) => self.sched.ask_off = true,
            (Some(r), None) => {
                self.ctx.report(r, &self.home);
            }
            _ => {}
        }
        self.ctx_send(cx, turn);
        if std::mem::take(&mut self.sched.again) {
            self.ctx_emit(cx);
        }
    }

    fn start_prompt(&mut self, cx: &mut Ctx, text: &str) {
        let Some(sid) = self.session_id.clone() else {
            cx.error(
                ErrorKind::Protocol,
                "prompt before the session is open",
                false,
            );
            return;
        };
        let id = self.id(Pending::Prompt);
        self.turn = Some((id, Instant::now()));
        self.cost_base_prev = self.cost_base;
        self.cost_base = self.cost_cum;
        self.late_open = self.turns_started > 0;
        self.turns_started += 1;
        self.ctx.turn_begins();
        cx.write(rpc::request(
            id,
            "session/prompt",
            json!({"sessionId": sid, "prompt": [{"type": "text", "text": text}]}),
        ));
    }

    fn next_queued(&mut self, cx: &mut Ctx) {
        if self.turn.is_none() {
            if let Some(t) = self.queue.pop_front() {
                self.start_prompt(cx, &t);
            }
        }
    }

    fn on_response(
        &mut self,
        id: &Value,
        result: Option<&Value>,
        error: Option<&Value>,
        cx: &mut Ctx,
    ) {
        let Some(p) = id.as_u64().and_then(|i| self.pending.remove(&i)) else {
            cx.unmapped("response_unknown_id", &json!({"id": id}));
            return;
        };
        match p {
            Pending::Initialize => {
                if let Some(e) = error {
                    return self.fail(cx, e, "initialize failed");
                }
                let r = result.cloned().unwrap_or(Value::Null);
                // masked before it is kept: a credential an agent echoes in its metadata is never
                // stored in the session info, whatever the later event masking does
                self.info.capabilities = muster_core::sanitize::mask_value(&json!({
                    "agentCapabilities": r.get("agentCapabilities").cloned().unwrap_or(Value::Null),
                    "agentInfo": r.get("agentInfo").cloned().unwrap_or(Value::Null),
                    "authMethods": r.get("authMethods").cloned().unwrap_or(Value::Null),
                    "protocolVersion": r.get("protocolVersion").cloned().unwrap_or(Value::Null),
                }));
                self.ctx.models(&r);
                self.request(
                    cx,
                    Pending::NewSession,
                    "session/new",
                    json!({"cwd": self.cwd, "mcpServers": []}),
                );
            }
            Pending::NewSession => {
                if let Some(e) = error {
                    return self.fail(cx, e, "session/new failed");
                }
                let r = result.cloned().unwrap_or(Value::Null);
                let Some(sid) = r.get("sessionId").and_then(Value::as_str) else {
                    self.failed = Some("session/new returned no sessionId".into());
                    cx.error(
                        ErrorKind::Protocol,
                        "session/new returned no sessionId",
                        false,
                    );
                    return;
                };
                self.session_id = Some(sid.to_string());
                self.info.agent_session_id = Some(sid.to_string());
                self.ingest_models(&r);
                self.info.model_reported = r
                    .pointer("/models/currentModelId")
                    .and_then(Value::as_str)
                    .or_else(|| {
                        let options = r.get("configOptions")?.as_array()?;
                        model_option(options)?.get("currentValue")?.as_str()
                    })
                    .map(str::to_string);
                if let Some(c) = self.info.capabilities.as_object_mut() {
                    c.insert(
                        "modes".into(),
                        muster_core::sanitize::mask_value(r.get("modes").unwrap_or(&Value::Null)),
                    );
                    c.insert("model_ids".into(), json!(self.model_ids));
                }
                self.note_level(&r);
                self.ctx.models(&r);
                self.settle_model(cx);
            }
            Pending::Select(want) => {
                if let Some(e) = error {
                    return self.fail_start(
                        cx,
                        &muster_core::sanitize::mask_trunc(&rpc_error_text(e, "rejected"), 120),
                    );
                }
                // What the reply advertises is taken in before its state is believed.
                if let Some(r) = result {
                    self.ingest_models(r);
                }
                // Only an explicit, valid confirmation of the exact route model makes the
                // session ready. A reply without model state (`{}`, an empty option list, a
                // malformed value) proves nothing: the agent may still run its old default.
                let reported = result
                    .and_then(|r| r.get("configOptions"))
                    .and_then(Value::as_array)
                    .and_then(|a| {
                        a.iter()
                            .find(|o| o.get("category").and_then(Value::as_str) == Some("model"))
                    })
                    .and_then(|o| o.get("currentValue").and_then(Value::as_str))
                    .map(str::to_string);
                let confirmed = reported
                    .as_deref()
                    .is_some_and(|got| !self.banned_model(got) && model_value_is(got, &want));
                if !confirmed {
                    return self.fail_start(cx, "the agent did not confirm that model");
                }
                self.info.model_reported = Some(model_label(&want));
                self.become_ready(cx);
            }
            Pending::SelectPlain(want, by_option) => {
                if let Some(e) = error {
                    return self.fail_start(
                        cx,
                        &muster_core::sanitize::mask_trunc(&rpc_error_text(e, "rejected"), 120),
                    );
                }
                if let Some(r) = result {
                    self.ingest_models(r);
                }
                let confirmed = self.plain_confirmed(by_option, result, &want);
                if !confirmed {
                    return self.fail_start(cx, "the agent did not confirm that model");
                }
                self.info.model_reported = Some(want);
                self.become_ready(cx);
            }
            Pending::Switch(want, by_option) => {
                self.switching = None;
                if let Some(e) = error {
                    // an explicit refusal: the agent stays on the model it had
                    return cx.switch_done(Err(SwitchError::Refused(format!(
                        "{} refused the model: {}",
                        self.agent.to_uppercase(),
                        muster_core::sanitize::mask_trunc(&rpc_error_text(e, "rejected"), 120)
                    ))));
                }
                // What the reply advertises is taken in, and checked, before it is believed.
                if let Some(r) = result {
                    self.ingest_models(r);
                    self.note_level(r);
                }
                if self.banned_model(&want) || self.confirmed_banned(result) {
                    // the agent may already run it: this session ends, it is not left on it
                    self.drift_to(cx, &want);
                    return cx.switch_done(Err(SwitchError::Refused(
                        "that model is not allowed".into(),
                    )));
                }
                if !self.plain_confirmed(by_option, result, &want) {
                    // Only a reply that names the model the session had says nothing changed;
                    // any other reply leaves the agent's model unknown.
                    let stays = self.reply_names_recorded_model(by_option, result);
                    let why = format!("{} did not confirm that model", self.agent.to_uppercase());
                    return cx.switch_done(Err(if stays {
                        SwitchError::Refused(format!("{why}; nothing was changed"))
                    } else {
                        SwitchError::Uncertain(format!(
                            "{why}, so the session was ended; start a new session"
                        ))
                    }));
                }
                // from here the verified model is the one the session is pinned to
                self.select_model = Some(want.clone());
                self.info.model_reported = Some(want.clone());
                cx.switch_done(Ok(Some(want)));
            }
            Pending::Prompt => {
                let started = self.turn.take().map(|(_, t)| t);
                self.close_run(cx);
                if let Some(e) = error {
                    let code = e.get("code").and_then(Value::as_i64);
                    let msg = &rpc_error_text(e, "prompt failed");
                    let (kind, retry) = classify_error(code, msg);
                    cx.error(kind, msg, retry);
                    // The prompt is over: say so, so a consumer never waits for a turn that is not running.
                    cx.emit(Body::TurnEnd {
                        stop_reason: "error".into(),
                        duration_ms: started.map(|t| t.elapsed().as_millis() as u64).unwrap_or(0),
                    });
                    self.queue.clear();
                    self.turns_ended += 1;
                    self.ctx_emit(cx);
                    return;
                }
                let r = result.cloned().unwrap_or(Value::Null);
                let mut usage = usage_from_prompt_result(&r, &self.agent);
                // grok: the last model call's prompt is the context the turn ended with (and its
                // own cache read is that call's, not the turn's sum the usage carries)
                if let Some((used, cache)) = self.ctx.prompt_result(&r) {
                    let size = self.ctx.window(self.info.model_reported.as_deref());
                    if let Some(Body::Usage {
                        context_used,
                        context_cache_read,
                        context_size,
                        ..
                    }) = &mut usage
                    {
                        *context_used = Some(used);
                        *context_cache_read = cache;
                        *context_size = size;
                    }
                }
                if let Some(u) = usage {
                    cx.emit(u);
                }
                cx.emit(Body::TurnEnd {
                    stop_reason: r
                        .get("stopReason")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                        .to_string(),
                    duration_ms: started.map(|t| t.elapsed().as_millis() as u64).unwrap_or(0),
                });
                self.turns_ended += 1;
                self.ctx_emit(cx);
                self.next_queued(cx);
            }
            Pending::Context(turn) => self.ctx_answer(id, turn, result, error, cx),
            Pending::SetModel(m) => match error {
                Some(e) => {
                    let msg = rpc_error_text(e, "rejected");
                    cx.error(ErrorKind::Agent, &format!("set model failed: {msg}"), false);
                }
                None => {
                    // What the reply says is taken in and checked before the change is believed.
                    if let Some(r) = result {
                        self.on_model_report(cx, r);
                    }
                    if self.drift.is_some() {
                        return;
                    }
                    if self.banned_model(&m) {
                        return self.drift_to(cx, &m);
                    }
                    self.info.model_reported = Some(m.clone());
                    cx.emit(Body::Notice {
                        level: "info".into(),
                        message: format!("model set to {m}"),
                    });
                }
            },
        }
    }

    fn on_permission(&mut self, id: &Value, params: &Value, cx: &mut Ctx) {
        let rid = id_string(id);
        let tc = params.get("toolCall").cloned().unwrap_or(Value::Null);
        let options: Vec<(PermKind, String)> = params
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|o| {
                Some((
                    perm_kind(o.get("kind")?.as_str()?)?,
                    o.get("optionId")?.as_str()?.to_string(),
                ))
            })
            .collect();
        let mut kinds: Vec<PermKind> = Vec::new();
        for (k, _) in &options {
            if !kinds.contains(k) {
                kinds.push(*k);
            }
        }
        let title = tc
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let tool = tc
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| acp_context::tool_name(&tc))
            .unwrap_or_else(|| "tool".into());
        cx.emit(Body::PermissionRequest {
            id: rid.clone(),
            tool,
            title,
            options: kinds,
        });
        match cx.policy {
            Policy::Bypass => {
                let pick = options
                    .iter()
                    .find(|(k, _)| *k == PermKind::AllowOnce)
                    .or_else(|| options.iter().find(|(k, _)| *k == PermKind::AllowAlways));
                match pick {
                    Some((k, oid)) => {
                        cx.write(rpc::response(
                            id,
                            json!({"outcome": {"outcome": "selected", "optionId": oid}}),
                        ));
                        cx.emit(Body::PermissionDecided {
                            id: rid,
                            option: *k,
                            by: Decider::Policy,
                        });
                    }
                    None => {
                        cx.write(rpc::response(
                            id,
                            json!({"outcome": {"outcome": "cancelled"}}),
                        ));
                        cx.error(
                            ErrorKind::Protocol,
                            "permission request offered no allow option; cancelled",
                            false,
                        );
                    }
                }
            }
            Policy::Ask => {
                self.perm_order.push(rid.clone());
                self.perms.insert(
                    rid,
                    PendingPerm {
                        rpc_id: id.clone(),
                        options,
                    },
                );
            }
        }
    }

    fn on_update(&mut self, params: &Value, cx: &mut Ctx) {
        let up = params.get("update").cloned().unwrap_or(Value::Null);
        let kind = up
            .get("sessionUpdate")
            .and_then(Value::as_str)
            .unwrap_or("");
        if kind != "usage_update" {
            self.late_open = false;
        }
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let role = if kind == "agent_message_chunk" {
                    Role::Agent
                } else {
                    Role::Thought
                };
                let content = up.get("content").cloned().unwrap_or(Value::Null);
                match content_text(&content) {
                    // qwen streams empty text chunks; they carry nothing and must not open a run.
                    Some(t) if t.is_empty() => {}
                    Some(t) => self.chunk(cx, role, t),
                    None => {
                        let ty = content
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("none");
                        cx.unmapped(&format!("content:{ty}"), &up);
                    }
                }
            }
            "tool_call" => {
                self.close_run(cx);
                let id = up.get("toolCallId").map(id_string).unwrap_or_default();
                let status = tool_status(
                    up.get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("pending"),
                );
                cx.emit(Body::ToolCall {
                    id: id.clone(),
                    kind: tool_kind(acp_context::tool_kind_of(&up)),
                    title: up
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    status,
                    locations: locations(&up),
                    // the most specific name the agent gives (its own tool name, an MCP tool as
                    // `mcp__<server>__<tool>`), else the ACP kind (read, edit, execute, ...)
                    tool: acp_context::tool_name(&up),
                });
                if has_output(&up) {
                    self.tool_update(cx, &id, status, &up);
                }
            }
            "tool_call_update" => {
                let id = up.get("toolCallId").map(id_string).unwrap_or_default();
                let status = tool_status(
                    up.get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("in_progress"),
                );
                self.tool_update(cx, &id, status, &up);
            }
            "plan" => {
                let entries = up
                    .get("entries")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|e| PlanEntry {
                        text: e
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        status: match e.get("status").and_then(Value::as_str) {
                            Some("completed") => PlanStatus::Done,
                            Some("in_progress") => PlanStatus::Running,
                            _ => PlanStatus::Pending,
                        },
                    })
                    .collect();
                cx.emit(Body::Plan { entries });
            }
            "usage_update" => {
                let cost = up
                    .pointer("/cost/amount")
                    .and_then(Value::as_f64)
                    .filter(|_| {
                        up.pointer("/cost/currency").and_then(Value::as_str) == Some("USD")
                    });
                let mut base = self.cost_base;
                if let Some(c) = cost {
                    self.cost_cum = c;
                    if self.late_open {
                        // trailing cumulative cost of the turn that just ended
                        base = self.cost_base_prev;
                        self.cost_base = c;
                    }
                }
                self.late_open = false;
                if self.ctx.usage_update(&up) {
                    self.ctx_changed();
                }
                cx.emit(Body::Usage {
                    input: None,
                    output: None,
                    thought: None,
                    cache_read: None,
                    cache_write: None,
                    cache_write_1h: None,
                    context_used: u(&up, "used"),
                    context_input: None,
                    context_cache_read: None,
                    context_cache_write: None,
                    context_cache_write_1h: None,
                    context_size: u(&up, "size"),
                    cost_usd: cost.map(|c| (c - base).max(0.0)),
                    source: UsageSource::Stream,
                });
            }
            "current_model_update" | "config_option_update" | "available_models_update" => {
                self.on_model_report(cx, &up);
                // the window follows the model
                self.ctx.models(&up);
                self.ctx_changed();
            }
            "available_commands_update" => {
                if self.ctx.commands(&up, &self.home) {
                    self.ctx_changed();
                }
            }
            "compaction_update" | "compaction_summary_chunk" => self.compaction(&up, kind, cx),
            other => cx.unmapped(&format!("session/update:{other}"), &up),
        }
    }

    fn compaction(&mut self, update: &Value, kind: &str, cx: &mut Ctx) {
        let status = update["status"].as_str();
        // A status-free notice is preserved for legacy agents. Its outcome is unknown.
        if status.is_none() && kind == "compaction_update" && update["compactionId"].is_null() {
            cx.emit(Body::Compaction {
                before: None,
                after: None,
                evidence: None,
            });
            return;
        }
        let Some(id) = update["compactionId"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 256)
        else {
            return;
        };
        let index = self.compactions.iter().position(|entry| entry.id == id);
        let row = match index {
            Some(i) => &mut self.compactions[i],
            None => {
                if self.compactions.len() >= 128 {
                    self.compactions.pop_front();
                }
                self.compactions.push_back(CompactionLifecycle {
                    id: id.to_owned(),
                    has_summary: false,
                    finished: false,
                });
                self.compactions.back_mut().unwrap()
            }
        };
        if row.finished {
            return;
        }
        if kind == "compaction_summary_chunk" {
            row.has_summary |= update["content"].is_object();
            return;
        }
        if let Some(summary) = update.get("summary") {
            row.has_summary = summary.as_array().is_some_and(|a| !a.is_empty());
        }
        match status {
            Some("completed") => {
                row.finished = true;
                let evidence = muster_core::compaction::Evidence {
                    retained_summary: row.has_summary,
                    ..Default::default()
                };
                cx.emit(Body::Compaction {
                    before: None,
                    after: None,
                    evidence: Some(Box::new(evidence)),
                });
            }
            Some("failed" | "cancelled") => row.finished = true,
            _ => {}
        }
    }

    fn tool_update(&mut self, cx: &mut Ctx, id: &str, status: ToolStatus, up: &Value) {
        let mut out = String::new();
        let mut diff = None;
        for c in up
            .get("content")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match c.get("type").and_then(Value::as_str) {
                Some("content") => {
                    if let Some(t) = c.get("content").and_then(content_text) {
                        out.push_str(&t);
                    }
                }
                Some("diff") => {
                    diff = Some(Diff {
                        path: c
                            .get("path")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        old: c.get("oldText").and_then(Value::as_str).map(str::to_string),
                        new: c
                            .get("newText")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        unified: None,
                    })
                }
                Some(other) => cx.unmapped(&format!("tool_content:{other}"), c),
                None => {}
            }
        }
        cx.emit(Body::ToolUpdate {
            id: id.to_string(),
            status,
            output_delta: (!out.is_empty()).then_some(out),
            diff,
        });
    }

    fn answer_pending(&mut self, cx: &mut Ctx, id: &str, option: PermKind, by: Decider) {
        let Some(p) = self.perms.remove(id) else {
            cx.error(
                ErrorKind::Protocol,
                &format!("no pending permission request {id}"),
                false,
            );
            return;
        };
        self.perm_order.retain(|x| x != id);
        match p.options.iter().find(|(k, _)| *k == option) {
            Some((k, oid)) => {
                cx.write(rpc::response(
                    &p.rpc_id,
                    json!({"outcome": {"outcome": "selected", "optionId": oid}}),
                ));
                cx.emit(Body::PermissionDecided {
                    id: id.to_string(),
                    option: *k,
                    by,
                });
            }
            None => {
                cx.write(rpc::response(
                    &p.rpc_id,
                    json!({"outcome": {"outcome": "cancelled"}}),
                ));
                cx.emit(Body::PermissionDecided {
                    id: id.to_string(),
                    option,
                    by,
                });
            }
        }
    }
}

fn locations(v: &Value) -> Vec<String> {
    v.get("locations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|l| {
            let p = l.get("path")?.as_str()?;
            Some(match l.get("line").and_then(Value::as_u64) {
                Some(n) => format!("{p}:{n}"),
                None => p.to_string(),
            })
        })
        .collect()
}

/// Every selectable value of a config option, whether it lists options directly or in groups.
fn option_values(o: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for x in o
        .get("options")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(v) = x.get("value").and_then(Value::as_str) {
            out.push(v.to_string());
        }
        for y in x
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(v) = y.get("value").and_then(Value::as_str) {
                out.push(v.to_string());
            }
        }
    }
    out
}

/// The provider DSH is pinned to: the per-session overlay defines this one provider and nothing else.
const PINNED_PROVIDER: &str = "rocco-gateway";

/// The model id inside an agent's model value: some agents encode it as a JSON array
/// `["provider","model"]`; the id is the last element. Anything else is the id itself.
fn model_label(v: &str) -> String {
    match serde_json::from_str::<Vec<String>>(v) {
        Ok(a) if !a.is_empty() => a[a.len() - 1].clone(),
        _ => v.to_string(),
    }
}

/// Is this agent model value exactly the pinned provider and the model the route asked for?
/// The identity is the exact pair `["rocco-gateway", <route>]`: another provider's alias, a
/// bare id and arrays of any other length all differ.
fn model_value_is(value: &str, want: &str) -> bool {
    matches!(
        serde_json::from_str::<Vec<String>>(value),
        Ok(a) if a.len() == 2 && a[0] == PINNED_PROVIDER && a[1] == want && !want.is_empty()
    )
}

/// The gateway's provider prefix on a model id (`rocco/<route id>`): the one documented
/// normalisation between a route id and the id a gateway ACP agent reports for it.
const GATEWAY_PREFIX: &str = "rocco/";

fn unprefixed(id: &str) -> &str {
    id.strip_prefix(GATEWAY_PREFIX).unwrap_or(id)
}

/// Is this agent model value the plain model id asked for? The value is the id itself or a
/// `["provider","model"]` pair whose model is that id; the gateway's `rocco/` prefix on either
/// side is the only difference allowed. Never a substring or prefix match.
fn plain_is(value: &str, want: &str) -> bool {
    if want.is_empty() {
        return false;
    }
    let same = |v: &str| v == want || unprefixed(v) == unprefixed(want);
    same(value) || same(&model_label(value))
}

/// Every spelling a model id may be keyed under: itself, its label, and each without or with the
/// gateway prefix, so a rejection of one is a rejection of all.
fn model_keys(v: &str) -> Vec<String> {
    let label = model_label(v);
    let mut out = vec![v.to_string(), label.clone()];
    for x in [v, label.as_str()] {
        out.push(unprefixed(x).to_string());
        out.push(format!("{GATEWAY_PREFIX}{}", unprefixed(x)));
    }
    out.sort();
    out.dedup();
    out
}

fn model_option(options: &[Value]) -> Option<&Value> {
    options.iter().find(|o| o["category"] == "model")
}

fn available_models(v: &Value) -> Option<&[Value]> {
    v.pointer("/models/availableModels")
        .or_else(|| v.get("availableModels"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
}

/// Every model entry a reply or update advertises, with its id: `models.availableModels` (or a
/// bare `availableModels`) by model id, and a `model` config option's values, flat or grouped.
fn advertised_entries(r: &Value) -> Vec<(&str, &Value)> {
    let mut out = Vec::new();
    for m in available_models(r).into_iter().flatten() {
        out.extend(m.get("modelId").and_then(Value::as_str).map(|id| (id, m)));
    }
    for o in r
        .get("configOptions")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|o| o.get("category").and_then(Value::as_str) == Some("model"))
    {
        for x in o
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            out.extend(x.get("value").and_then(Value::as_str).map(|id| (id, x)));
            for y in x
                .get("options")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                out.extend(y.get("value").and_then(Value::as_str).map(|id| (id, y)));
            }
        }
    }
    out
}

/// Every (id, display name) pair a reply or update advertises (see [`advertised_entries`]).
fn advertised_names(r: &Value) -> Vec<(String, String)> {
    advertised_entries(r)
        .into_iter()
        .filter_map(|(id, e)| {
            let name = e.get("name").and_then(Value::as_str)?;
            Some((id.to_string(), name.to_string()))
        })
        .collect()
}

/// The ids a reply or update says the agent sends to an endpoint of the denylisted family (the
/// entry's `_meta.baseUrl`, as Qwen Code advertises it): that family's models, whatever their
/// id and name say.
fn advertised_to_banned_endpoint(r: &Value) -> Vec<String> {
    advertised_entries(r)
        .into_iter()
        .filter(|(_, e)| {
            e.pointer("/_meta/baseUrl")
                .and_then(Value::as_str)
                .is_some_and(muster_core::denylist::is_banned)
        })
        .map(|(id, _)| id.to_string())
        .collect()
}

fn has_output(v: &Value) -> bool {
    v.get("content")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
}

impl Proto for Acp {
    fn create(spec: &LaunchSpec) -> Self {
        Acp {
            agent: spec.agent.clone(),
            build: spec.build.clone(),
            route: spec.route.clone(),
            cwd: spec.cwd.to_string_lossy().into_owned(),
            next_id: 0,
            pending: HashMap::new(),
            session_id: None,
            info: SessionInfo::default(),
            ready: false,
            failed: None,
            model_ids: Vec::new(),
            model_option: None,
            model_values: Vec::new(),
            model_names: HashMap::new(),
            // the plan's endpoint rejections (the agent's own config sends these ids to the
            // denylisted family): sticky from the first frame, so no Default, selection or switch
            // ever runs them
            rejected: spec
                .rejected_ids
                .iter()
                .flat_map(|i| model_keys(i))
                .collect(),
            drift: None,
            thought_level: None,
            verify_default: spec.verify_default,
            want_model: spec.model.clone(),
            select_model: spec.select_model.clone(),
            switching: None,
            turn: None,
            queue: VecDeque::new(),
            open_role: None,
            perms: HashMap::new(),
            perm_order: Vec::new(),
            cost_cum: 0.0,
            cost_base: 0.0,
            cost_base_prev: 0.0,
            late_open: false,
            turns_started: 0,
            turns_ended: 0,
            ctx: AcpContext::default(),
            compactions: VecDeque::new(),
            sched: Sched::default(),
            home: muster_core::paths::home().to_string_lossy().into_owned(),
        }
    }

    fn begin(&mut self, cx: &mut Ctx) {
        let mut params = acp_initialize_params();
        params["clientCapabilities"]["session"] = json!({"compaction": {}});
        self.request(cx, Pending::Initialize, "initialize", params);
    }

    fn frame(&mut self, f: Frame, cx: &mut Ctx) {
        // After a drift the session is over: whatever the agent had already buffered is dropped,
        // so nothing it says on the wrong model reaches the consumer.
        if self.drift.is_some() {
            return;
        }
        match f {
            Frame::Response { id, result, error } => {
                self.on_response(&id, result.as_ref(), error.as_ref(), cx)
            }
            Frame::Request { id, method, params } => {
                if method == "session/request_permission" {
                    self.on_permission(&id, &params, cx);
                } else {
                    cx.write(rpc::error_response(
                        &id,
                        rpc::METHOD_NOT_FOUND,
                        "method not found",
                    ));
                    cx.unmapped(&format!("agent_request:{method}"), &params);
                }
            }
            Frame::Notification { method, params } => {
                if method == "session/update" {
                    self.on_update(&params, cx);
                } else if method == "_x.ai/session_notification"
                    && params
                        .pointer("/update/sessionUpdate")
                        .and_then(Value::as_str)
                        == Some("response_completed")
                {
                    // grok: the model's reply is complete. The prompt result can follow much later
                    // (its stop hook and MCP server restarts run first), so the reply reads as done now.
                    self.close_run(cx);
                    // one model call ended: its usage is live (the turn's sums so far)
                    if let (Some(u), true) = (params.pointer("/update/usage"), self.turn.is_some())
                    {
                        let model = self.info.model_reported.clone();
                        if let Some(b) = self.ctx.call_completed(u, model.as_deref()) {
                            cx.emit(b);
                        }
                    }
                } else if let Some(changed) = self.ctx.mcp_notification(&method, &params) {
                    // grok: the MCP servers it loaded and their state
                    if changed {
                        self.ctx_changed();
                    }
                } else if method == "_x.ai/models/update" {
                    if self.ctx.models(&params) {
                        self.ctx_changed();
                    }
                } else {
                    cx.unmapped(&format!("notification:{method}"), &params);
                }
            }
            Frame::Other(v) => cx.unmapped("non_jsonrpc_object", &v),
        }
    }

    fn command(&mut self, c: Command, cx: &mut Ctx) {
        match c {
            Command::Prompt { text } | Command::Steer { text } => {
                if self.turn.is_some() {
                    self.queue.push_back(text);
                } else {
                    self.start_prompt(cx, &text);
                }
            }
            Command::Cancel => {
                if let Some(sid) = &self.session_id {
                    cx.write(rpc::notification(
                        "session/cancel",
                        json!({"sessionId": sid}),
                    ));
                }
                for id in std::mem::take(&mut self.perm_order) {
                    if let Some(p) = self.perms.remove(&id) {
                        cx.write(rpc::response(
                            &p.rpc_id,
                            json!({"outcome": {"outcome": "cancelled"}}),
                        ));
                    }
                }
                self.queue.clear();
            }
            Command::PermissionResponse { id, option } => {
                self.answer_pending(cx, &id, option, Decider::User)
            }
            Command::SetModel { model } => {
                if self.banned_model(&model) {
                    return cx.error(ErrorKind::Agent, "that model is not allowed", false);
                }
                let Some(sid) = self.session_id.clone() else {
                    return cx.error(ErrorKind::Agent, "no session to set a model on", false);
                };
                // A pinned session runs its route's model only: changing the route is a new
                // launch (new overlay, new confirmation), never a protocol call mid-session.
                let pinned = self.want_model.clone();
                if let Some(sel) = &self.select_model {
                    // A route the driver selected and verified is the route for the whole session.
                    if !plain_is(&model, sel) {
                        return cx.error(
                            ErrorKind::Agent,
                            "this session is pinned to its route's model; start a new session to change it",
                            false,
                        );
                    }
                    return cx.emit(Body::Notice {
                        level: "info".into(),
                        message: "the session already runs that model".into(),
                    });
                }
                if let Some(want) = &pinned {
                    if model != *want && !model_value_is(&model, want) {
                        return cx.error(
                            ErrorKind::Agent,
                            "this session is pinned to its route's model; start a new session to change it",
                            false,
                        );
                    }
                }
                if pinned.is_none() {
                    // Agents that are not pinned to a route keep the plain behavior.
                    if let Some(opt) = self
                        .model_option
                        .clone()
                        .filter(|_| self.model_values.contains(&model))
                    {
                        return self.request(
                            cx,
                            Pending::SetModel(model.clone()),
                            "session/set_config_option",
                            json!({"sessionId": sid, "configId": opt, "value": model}),
                        );
                    } else if self.model_ids.contains(&model) {
                        return self.request(
                            cx,
                            Pending::SetModel(model.clone()),
                            "session/set_model",
                            json!({"sessionId": sid, "modelId": model}),
                        );
                    }
                    return cx.error(
                        ErrorKind::Agent,
                        "this agent does not advertise a way to change the model",
                        false,
                    );
                }
                let want = pinned.unwrap_or_default();
                let ok = |v: &str| !muster_core::denylist::is_banned(v) && model_value_is(v, &want);
                if let (Some(opt), Some(value)) = (
                    self.model_option.clone(),
                    self.model_values.iter().find(|v| ok(v)).cloned(),
                ) {
                    self.request(
                        cx,
                        Pending::SetModel(model_label(&value)),
                        "session/set_config_option",
                        json!({"sessionId": sid, "configId": opt, "value": value}),
                    );
                } else if let Some(id) = self.model_ids.iter().find(|v| ok(v)).cloned() {
                    self.request(
                        cx,
                        Pending::SetModel(model_label(&id)),
                        "session/set_model",
                        json!({"sessionId": sid, "modelId": id}),
                    );
                } else {
                    cx.error(
                        ErrorKind::Agent,
                        "this agent does not advertise a way to change the model",
                        false,
                    );
                }
            }
            Command::ContextUsage | Command::ContextRequest { .. } => {
                // a refresh: the snapshot goes out even when nothing changed
                if self.ready {
                    self.sched.force = true;
                    self.ctx_emit(cx);
                }
            }
            Command::Close => {}
        }
    }

    // PROVEN through `muster web` on grok 1.0.77 (2026-11-16 UTC, real turns on grok-4.7, then
    // `POST /sessions/{id}/model {"model":"grok-4.7-build-fast"}`, then a turn). session/new
    // offers the model both ways (`models.currentModelId` + 62 `availableModels`, and a
    // `configOptions` entry `{"id":"model","category":"model","currentValue":"grok-4.7"}` next
    // to `{"id":"reasoning_effort","category":"thought_level","currentValue":"xhigh"}`), so the
    // switch goes through the config option. muster writes `session/set_config_option
    // {"sessionId":..,"configId":"model","value":"grok-4.7-build-fast"}`; within 100 ms grok sends,
    // BEFORE its reply, `_x.ai/session_notification {"update":{"sessionUpdate":"model_changed",
    // "model_id":"grok-4.7-build-fast","reasoning_effort":"xhigh"}}` (unmapped) and `session/update
    // {"sessionUpdate":"config_option_update","configOptions":[model = grok-4.7-build-fast,
    // reasoning_effort = xhigh]}` (checked against `switching`, so it is not a drift), then answers
    // `{"result":{"configOptions":[{"id":"model","category":"model","currentValue":
    // "grok-4.7-build-fast",..},{"id":"reasoning_effort",..,"currentValue":"xhigh"}]}}`. The next
    // turn runs it: its prompt result carries `_meta.modelId: "grok-4.7-build-fast"` and
    // `_x.ai/session_notification turn_completed` keys `usage.modelUsage` by it.
    // an ACP route id is concrete: the id switched to is its own expectation
    fn switch_model(&mut self, model: String, _expect: Option<String>, cx: &mut Ctx) {
        let no =
            |cx: &mut Ctx, why: &str| cx.switch_done(Err(SwitchError::Refused(why.to_string())));
        if self.want_model.is_some() {
            return no(
                cx,
                "this session's model is pinned by its route; start a new session on that model",
            );
        }
        if self.banned_model(&model) {
            return no(cx, "that model is not allowed");
        }
        if self.switching.is_some() {
            return no(cx, "a model switch is already in progress");
        }
        let Some(sid) = self.session_id.clone() else {
            return no(cx, "no session to set a model on");
        };
        let by_option = self.model_option.clone().zip(
            self.model_values
                .iter()
                .find(|v| !self.banned_model(v) && plain_is(v, &model))
                .cloned(),
        );
        if let Some((opt, value)) = by_option {
            self.switching = Some(model.clone());
            self.request(
                cx,
                Pending::Switch(model, true),
                "session/set_config_option",
                json!({"sessionId": sid, "configId": opt, "value": value}),
            );
        } else if let Some(id) = self
            .model_ids
            .iter()
            .find(|v| !self.banned_model(v) && plain_is(v, &model))
            .cloned()
        {
            self.switching = Some(model.clone());
            self.request(
                cx,
                Pending::Switch(model, false),
                "session/set_model",
                json!({"sessionId": sid, "modelId": id}),
            );
        } else {
            no(cx, "the agent does not offer that model");
        }
    }

    fn abandon_switch(&mut self) {
        self.switching = None;
        self.pending
            .retain(|_, p| !matches!(p, Pending::Switch(..)));
    }

    fn ready(&self) -> bool {
        self.ready
    }

    fn in_turn(&self) -> bool {
        self.turn.is_some()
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

    fn on_exit(&mut self, cx: &mut Ctx) {
        self.close_run(cx);
    }

    fn deadline(&self) -> Option<Instant> {
        if !self.ready || self.drift.is_some() {
            return None;
        }
        self.sched.deadline()
    }

    fn on_deadline(&mut self, cx: &mut Ctx) {
        let now = Instant::now();
        if let Some((id, turn, at)) = self.sched.asking {
            if at <= now {
                // no answer in time: what the agent reported otherwise goes out, and a late
                // answer is dropped
                self.sched.asking = None;
                self.pending.remove(&id);
                self.ctx_send(cx, turn);
            }
        }
        if self.sched.due().is_some_and(|d| d <= now) {
            self.ctx_emit(cx);
        }
    }
}

#[cfg(test)]
mod compaction_tests {
    use super::*;

    #[test]
    fn compaction_lifecycle_emits_one_completed_boundary_without_summary_text() {
        let spec = LaunchSpec::new("test", "test", "test", std::env::temp_dir(), Vec::new());
        let mut acp = Acp::create(&spec);
        let mut cx = Ctx::new(&spec);
        for (id, status) in [("f", "failed"), ("c", "cancelled"), ("ok", "in_progress")] {
            acp.compaction(
                &json!({"compactionId":id,"status":status}),
                "compaction_update",
                &mut cx,
            );
        }
        acp.compaction(
            &json!({"compactionId":"ok","content":{"type":"text","text":"secret"}}),
            "compaction_summary_chunk",
            &mut cx,
        );
        for _ in 0..2 {
            acp.compaction(
                &json!({"compactionId":"ok","status":"completed"}),
                "compaction_update",
                &mut cx,
            );
        }
        assert_eq!(cx.events.len(), 1);
        let row = serde_json::to_value(&cx.events[0]).unwrap();
        assert_eq!(row["evidence"]["retained_summary"], true);
        assert!(!row.to_string().contains("secret"));
    }
}

#[cfg(test)]
mod usage_tests {
    use super::*;

    fn counts(b: Option<Body>) -> (Option<u64>, Option<u64>, Option<u64>) {
        match b {
            Some(Body::Usage {
                input,
                cache_read,
                cache_write,
                ..
            }) => (input, cache_read, cache_write),
            other => panic!("{other:?}"),
        }
    }

    /// agy's live turn (2026-11-28, gemini-4-neon-high): its input is already without the cache
    /// (48,925 beside 270,204 read from it), and its `cachedWriteTokens: 0` is a placeholder
    /// (Gemini reports no cache writes): not reported, not 0.
    #[test]
    fn agy_input_is_uncached_and_its_zero_writes_are_not_reported() {
        let r = json!({"stopReason": "end_turn", "usage": {"inputTokens": 48925,
            "outputTokens": 812, "totalTokens": 319941, "cachedReadTokens": 270204,
            "cachedWriteTokens": 0}});
        assert_eq!(
            counts(usage_from_prompt_result(&r, "agy")),
            (Some(48925), Some(270204), None)
        );
    }

    /// grok's prompt result counts the cache inside `inputTokens` (the PROVEN turn: 57,506 over
    /// two calls, 4,352 of them read from the cache): muster's `input` is the uncached rest, and it
    /// is unknown when the cache part is.
    #[test]
    fn grok_input_less_its_cache_is_the_uncached_input() {
        let r = json!({"stopReason": "end_turn", "_meta": {"inputTokens": 28990,
            "outputTokens": 73, "usage": {"inputTokens": 57506, "outputTokens": 183,
            "cachedReadTokens": 4352, "cacheCreationTokens": 0}}});
        assert_eq!(
            counts(usage_from_prompt_result(&r, "grok")),
            (Some(53154), Some(4352), Some(0))
        );
        let no_cache = json!({"_meta": {"usage": {"inputTokens": 57506, "outputTokens": 183}}});
        assert_eq!(
            counts(usage_from_prompt_result(&no_cache, "grok")),
            (None, None, None)
        );
    }

    /// Any other agent: its numbers as it sends them (a 0 it sends is its own 0).
    #[test]
    fn another_agents_numbers_are_kept_as_sent() {
        let r = json!({"usage": {"inputTokens": 100, "outputTokens": 7, "cachedReadTokens": 40,
            "cachedWriteTokens": 0}});
        assert_eq!(
            counts(usage_from_prompt_result(&r, "fake")),
            (Some(100), Some(40), Some(0))
        );
    }
}
