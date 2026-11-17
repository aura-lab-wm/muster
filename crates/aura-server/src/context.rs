//! `GET /api/v1/sessions/{id}/context` and `POST /api/v1/sessions/{id}/context/refresh`: what
//! fills a session's context window. Claude Code reports a breakdown (the driver turns its
//! `get_context_usage` answer into `context_usage` events); every agent's `usage` events give the
//! growth series. Same auth, Origin and CSRF rules as the other session routes (the guard layer).

use crate::api::blocking;
use crate::live::lock;
use crate::util::{conflict, not_found, ApiResult};
use crate::{recent, AppState};
use aura_core::registry::Registry;
use aura_core::transcript;
use aura_drivers::Command;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

type St = State<Arc<AppState>>;

const ONLY_CLAUDE: &str = "only Claude Code has a breakdown of its own to refresh";

/// The one agent that reports a breakdown of its own context window.
const CLAUDE: &str = "claude";

/// What an agent other than Claude does not report: the same sections stay in the UI and say so.
const NOT_REPORTED: [&str; 10] = [
    "system_prompt",
    "system_tools",
    "custom_agents",
    "memory_files",
    "skills",
    "slash_commands",
    "messages_split",
    "deferred",
    "autocompact",
    "mcp_tools",
];

/// Events read from a stored transcript (all of them: usage and turn ends are anywhere in it).
const STORED_ROWS: usize = 5_000_000;

/// Most distinct tool names kept per session; calls of any further name count under
/// [`OTHER_TOOLS`]. (A runaway agent cannot grow the aggregate without bound.)
const MAX_TOOLS: usize = 256;
const OTHER_TOOLS: &str = "(other tools)";
/// Most growth points kept per session: the oldest go first (their turn numbers stay on the rest).
const MAX_POINTS: usize = 5_000;

/// One point of the growth series: the context after a turn.
#[derive(Clone, Debug)]
struct Point {
    turn: u32,
    t: u64,
    total: u64,
    cache_read: Option<u64>,
    trimmed: bool,
    /// A compaction came between this point and the one before it.
    compacted: bool,
}

/// What a session's events say about its context window, kept per session and folded in as each
/// event arrives (`LState::apply`), so it does not depend on the bounded replay log: the log
/// evicts old events, these aggregates do not. Bounded by [`MAX_TOOLS`] and [`MAX_POINTS`].
#[derive(Default, Debug)]
pub(crate) struct ContextAgg {
    latest: Option<Value>,
    series: std::collections::VecDeque<Point>,
    /// tool name -> calls, from `tool_call` events (`tool`, else the `kind`)
    calls: BTreeMap<String, u64>,
    turns: u32,
    model: Option<String>,
    used: Option<u64>,
    size: Option<u64>,
    /// the running turn's last usage: (context_used, cache_read)
    cur: (Option<u64>, Option<u64>),
    compacted: bool,
    /// an event of the running turn was seen since the last turn end
    open: bool,
    /// the last turn ended with no context size yet: (turn, t); a late usage gives it its point
    pending: Option<(u32, u64)>,
}

impl ContextAgg {
    fn add_point(&mut self, turn: u32, t: u64, total: u64, cache_read: Option<u64>) {
        let trimmed = !self.compacted && self.series.back().is_some_and(|p| total < p.total);
        self.series.push_back(Point {
            turn,
            t,
            total,
            cache_read,
            trimmed,
            compacted: self.compacted,
        });
        self.compacted = false;
        while self.series.len() > MAX_POINTS {
            self.series.pop_front();
        }
    }

    /// The last point takes a corrected total; `trimmed` is recomputed against the point before.
    fn update_last(&mut self, total: u64, cache_read: Option<u64>) {
        let n = self.series.len();
        let prev = n.checked_sub(2).map(|i| self.series[i].total);
        if let Some(p) = self.series.back_mut() {
            p.total = total;
            p.cache_read = cache_read.or(p.cache_read);
            p.trimmed = !p.compacted && prev.is_some_and(|q| total < q);
        }
    }

    /// Fold one event row in.
    pub(crate) fn feed(&mut self, e: &Value) {
        match e["type"].as_str().unwrap_or("") {
            "context_usage" => self.latest = Some(e["snapshot"].clone()),
            "session_started" => {
                self.model = e["model_reported"]
                    .as_str()
                    .and_then(aura_core::mcpconfig::safe_name)
            }
            "tool_call" => {
                self.begin_turn_events();
                let raw = e["tool"]
                    .as_str()
                    .or_else(|| e["kind"].as_str())
                    .unwrap_or("");
                let name = aura_core::mcpconfig::safe_name(raw).unwrap_or_else(|| "other".into());
                let key = if self.calls.contains_key(&name) || self.calls.len() < MAX_TOOLS {
                    name
                } else {
                    OTHER_TOOLS.to_string()
                };
                *self.calls.entry(key).or_insert(0) += 1;
            }
            // anything of a turn that follows the last turn end opens the next turn
            "user_prompt" | "chunk" | "tool_update" | "plan" | "permission_request" => {
                self.begin_turn_events()
            }
            "usage" => {
                let (used, cache) = (e["context_used"].as_u64(), e["cache_read"].as_u64());
                if used.is_some() {
                    self.used = used;
                }
                if let Some(z) = e["context_size"].as_u64() {
                    self.size = Some(z);
                }
                if self.open {
                    self.cur = (used.or(self.cur.0), cache.or(self.cur.1));
                } else if let Some(u) = used {
                    // usage that trails a turn end belongs to that turn
                    if let Some((turn, t)) = self.pending.take() {
                        self.add_point(turn, t, u, cache);
                    } else if self.series.back().is_some_and(|p| p.turn == self.turns) {
                        self.update_last(u, cache);
                    } else {
                        self.cur = (used, cache);
                    }
                }
            }
            "compaction" => self.compacted = true,
            "turn_end" => {
                self.turns += 1;
                self.open = false;
                let t = e["t"].as_u64().unwrap_or(0);
                let (used, cache) = std::mem::take(&mut self.cur);
                self.pending = None;
                match used {
                    Some(total) => self.add_point(self.turns, t, total, cache),
                    None => self.pending = Some((self.turns, t)),
                }
            }
            _ => {}
        }
    }

    fn begin_turn_events(&mut self) {
        self.open = true;
        self.pending = None;
    }

    fn series_json(&self) -> Vec<Value> {
        self.series
            .iter()
            .map(|p| {
                json!({
                    "turn": p.turn, "t": p.t, "total": p.total,
                    "cache_read": p.cache_read, "trimmed": p.trimmed,
                })
            })
            .collect()
    }
}

fn calls_json(calls: &BTreeMap<String, u64>) -> Vec<Value> {
    let mut v: Vec<(&String, &u64)> = calls.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    v.into_iter()
        .map(|(n, c)| json!({"name": n, "calls": c}))
        .collect()
}

/// `mcp__<server>__<tool>` -> the server's key (as Claude and Codex write it in tool names).
fn mcp_server_of(tool: &str) -> Option<&str> {
    let rest = tool.strip_prefix("mcp__")?;
    let (server, t) = rest.split_once("__")?;
    (!server.is_empty() && !t.is_empty()).then_some(server)
}

/// MCP servers of an aura-built snapshot: the agent's configured ones (names only, status
/// `configured`) and the ones whose tools were called (status `used`).
fn mcp_of(calls: &BTreeMap<String, u64>, configured: &[String]) -> Value {
    // key -> (display name, status, distinct tools)
    let mut m: BTreeMap<String, (String, &str, u64)> = BTreeMap::new();
    for name in configured {
        m.insert(
            aura_drivers::claude_context::mcp_key(name),
            (name.clone(), "configured", 0),
        );
    }
    for tool in calls.keys() {
        if let Some(server) = mcp_server_of(tool).and_then(aura_core::mcpconfig::safe_name) {
            let server = server.as_str();
            let e = m
                .entry(server.to_string())
                .or_insert_with(|| (server.to_string(), "used", 0));
            e.1 = "used";
            e.2 += 1;
        }
    }
    let mut servers: Vec<(String, &str, u64)> = m.into_values().collect();
    // used first, then by name
    servers.sort_by(|a, b| {
        (a.1 != "used")
            .cmp(&(b.1 != "used"))
            .then_with(|| a.0.cmp(&b.0))
    });
    json!({
        "servers": servers.iter().map(|(n, st, t)| json!({"name": n, "status": st, "tools": t, "tokens": 0})).collect::<Vec<_>>(),
        "tokens_loaded": 0, "tokens_instructions": 0, "tokens_deferred": 0,
    })
}

/// The snapshot aura builds for an agent that reports none: the agent's own context total and
/// window from its latest `usage` event, the tool calls counted, and MCP from the calls and the
/// agent's config. `None` until a usage event carries a context size.
fn aura_snapshot(sc: &ContextAgg, configured: &[String], config_hint: &str) -> Option<Value> {
    let total = sc.used?;
    let max = sc.size.unwrap_or(0);
    let mut cats = vec![
        json!({"id": "in_context", "name": "In context (agent total)", "tokens": total, "kind": "used"}),
    ];
    if max > total {
        cats.push(json!({"id": "free_space", "name": "Free space", "tokens": max - total, "kind": "free"}));
    }
    let mut source = String::from("aura: usage events + tool calls");
    if !configured.is_empty() {
        source.push_str(" + ");
        source.push_str(config_hint);
    }
    Some(json!({
        "turn": sc.turns, "source": source, "model": sc.model, "total": total, "max": max,
        "autocompact_threshold": null, "autocompact_enabled": null,
        "categories": cats, "memory_files": [],
        "mcp": mcp_of(&sc.calls, configured),
        "agents": null, "skills": null, "slash_commands": null,
        "messages": {"tool_calls": 0, "tool_results": 0, "attachments": 0, "assistant": 0, "user": 0,
                     "other": 0, "tools_by_type": [], "attachments_by_type": []},
        "tool_calls": calls_json(&sc.calls),
    }))
}

/// The document for one session, from its event rows in order (the live log or the stored
/// transcript). Every agent gets the same shape. Claude: `latest` is its own last `context_usage`
/// snapshot (`origin: "agent"`). Any other agent: aura builds `latest` from the usage events, the
/// tool calls and the agent's MCP config (`origin: "aura"`), and `not_reported` names what the
/// agent does not say. The tool calls are always the server's own count, from `tool_call` events.
/// `configured`: MCP server names from the agent's config files.
pub(crate) fn view(
    sc: &ContextAgg,
    id: &str,
    agent: &str,
    live: bool,
    configured: &[String],
) -> Value {
    let (origin, latest, not_reported) = if agent == CLAUDE {
        let mut l = sc.latest.clone().unwrap_or(Value::Null);
        if let Some(o) = l.as_object_mut() {
            o.insert("tool_calls".into(), json!(calls_json(&sc.calls)));
        }
        ("agent", l, Vec::new())
    } else {
        let l = aura_snapshot(sc, configured, "its MCP config").unwrap_or(Value::Null);
        let mut nr = NOT_REPORTED.to_vec();
        // the agent's own partial snapshot (an ACP driver's `context_usage`) wins field by field
        match sc.latest.as_ref().filter(|a| a.is_object()) {
            Some(a) => {
                let (o, l) = crate::context_agent::overlay(a, l, calls_json(&sc.calls), &mut nr);
                (o, l, nr)
            }
            None => ("aura", l, nr),
        }
    };
    json!({
        "session": id,
        "agent": agent,
        "live": live,
        "supported": true,
        "origin": origin,
        "not_reported": not_reported,
        "reason": null,
        "latest": latest,
        "series": sc.series_json(),
    })
}

/// The document of a session of an earlier process, from its records and transcript (the CLI
/// prints the same). `None` = no such session.
pub(crate) fn stored(reg: &Registry, home: &std::path::Path, id: &str) -> Option<Value> {
    let agent = recent::load(home)
        .get(id)
        .map(|r| r.launch["agent"].as_str().unwrap_or("").to_string())?;
    let rows = transcript::read(home, id, 0, STORED_ROWS)
        .map(|p| p.events)
        .unwrap_or_default();
    let conf = configured(reg, &agent);
    let mut agg = ContextAgg::default();
    rows.iter().for_each(|r| agg.feed(r));
    Some(view(&agg, id, &agent, false, &conf))
}

/// MCP server names the agent's config files list (names only).
fn configured(reg: &Registry, agent: &str) -> Vec<String> {
    reg.get(agent)
        .map(|m| aura_core::mcpconfig::server_names(&m.mcp_config))
        .unwrap_or_default()
}

#[cfg(test)]
fn from_state(
    st: &crate::live::LState,
    id: &str,
    agent: &str,
    live: bool,
    conf: &[String],
) -> Value {
    view(&st.ctx, id, agent, live, conf)
}

pub async fn context(State(st): St, Path(id): Path<String>) -> ApiResult {
    if let Some(l) = st.live(&id) {
        let s = lock(&l.state);
        let live = !s.closed && !s.exited;
        let conf = configured(&st.reg, &l.meta.agent);
        return Ok(Json(view(&s.ctx, &id, &l.meta.agent, live, &conf)));
    }
    let (home, st2) = (st.home.clone(), st.clone());
    let doc = blocking(move || stored(&st2.reg, &home, &id)).await?;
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
    if lv.meta.agent != CLAUDE {
        return Err(conflict(ONLY_CLAUDE));
    }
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
    use super::*;

    fn tview<'a>(
        rows: impl Iterator<Item = &'a Value>,
        id: &str,
        agent: &str,
        live: bool,
        conf: &[String],
    ) -> Value {
        let mut agg = ContextAgg::default();
        rows.for_each(|r| agg.feed(r));
        view(&agg, id, agent, live, conf)
    }

    fn turn(rows: &mut Vec<Value>, used: u64, cache: u64, t: u64) {
        rows.push(json!({"type": "user_prompt", "text": "x"}));
        rows.push(json!({"type": "chunk", "text": "x"}));
        rows.push(json!({"type": "usage", "context_used": used, "cache_read": cache}));
        rows.push(json!({"type": "turn_end", "t": t}));
    }

    /// `trimmed` marks a total that fell with no `compaction` event in between.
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
        assert_eq!(p[3]["t"], 40);
    }

    /// The last usage of a turn is the point; usage that trails the turn end belongs to that turn
    /// and does not start the next one; a turn with no context size gets no point, but is counted.
    #[test]
    fn the_turns_last_usage_makes_the_point() {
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
        assert_eq!(p.len(), 2, "{v}");
        assert_eq!(
            (
                p[0]["turn"].clone(),
                p[0]["total"].clone(),
                p[0]["cache_read"].clone()
            ),
            (json!(1), json!(25), json!(5))
        );
        assert_eq!(
            (p[1]["turn"].clone(), p[1]["cache_read"].clone()),
            (json!(3), Value::Null)
        );
        // not Claude: aura builds the view, and says what the agent does not report
        assert_eq!(
            (v["supported"].clone(), v["origin"].clone()),
            (json!(true), json!("aura"))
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
        let calls = BTreeMap::from([
            ("mcp__claude_ai_Fake__a".to_string(), 3),
            ("mcp__claude_ai_Fake__b".to_string(), 1),
            ("mcp__other__x".to_string(), 2),
            ("shell".to_string(), 9),
            ("mcp__broken".to_string(), 1),
        ]);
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
        use aura_core::event::{Body, Event, ToolKind, ToolStatus, UsageSource};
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
                    context_used: Some(1000 * turn),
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
        let v = from_state(&st, "s", "grok", true, &[]);
        assert_eq!(
            v["series"].as_array().unwrap().len(),
            30,
            "the growth history stays"
        );
        assert_eq!(v["series"][0]["turn"], 1);
        assert_eq!(v["latest"]["turn"], 30, "turn numbers do not restart");
        assert_eq!(
            v["latest"]["tool_calls"],
            json!([{"name": "Bash", "calls": 150}])
        );
    }

    /// Names the server builds into a snapshot (tool names, the MCP servers read from them) are
    /// cleaned, masked and denylist-filtered, and the distinct names are bounded.
    #[test]
    fn names_built_into_a_snapshot_are_safe_and_bounded() {
        let banned = format!("mcp__{}__x", aura_core::denylist::BANNED_FAMILY);
        let mut rows = vec![
            json!({"type": "tool_call", "tool": "mcp__a\u{1b}]0;x\u{7}b__t"}),
            json!({"type": "tool_call", "tool": banned}),
            json!({"type": "usage", "context_used": 5, "context_size": 10}),
        ];
        for i in 0..(MAX_TOOLS + 40) {
            rows.push(json!({"type": "tool_call", "tool": format!("t{i}")}));
        }
        let v = tview(rows.iter(), "s", "grok", true, &[]);
        let text = v.to_string();
        assert!(
            !text.contains("\\u001b") && !text.contains(aura_core::denylist::BANNED_FAMILY),
            "{text}"
        );
        let calls = v["latest"]["tool_calls"].as_array().unwrap();
        assert!(calls.len() <= MAX_TOOLS + 1, "{}", calls.len());
        assert!(calls
            .iter()
            .any(|c| c["name"] == OTHER_TOOLS && c["calls"].as_u64().unwrap() >= 40));
    }
}
