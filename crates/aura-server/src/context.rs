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

/// What the session's own events say, in one pass.
#[derive(Default)]
struct Scan {
    latest: Option<Value>,
    series: Vec<Value>,
    /// tool name -> calls, from `tool_call` events (`tool`, else the `kind`)
    calls: BTreeMap<String, u64>,
    turns: u32,
    model: Option<String>,
    used: Option<u64>,
    size: Option<u64>,
}

fn scan<'a>(rows: impl IntoIterator<Item = &'a Value>) -> Scan {
    let mut sc = Scan::default();
    // the turn's last usage: (context_used, cache_read)
    let mut cur: (Option<u64>, Option<u64>) = (None, None);
    let mut compacted = false;
    let mut open = false;
    let mut prev_total: Option<u64> = None;
    for e in rows {
        match e["type"].as_str().unwrap_or("") {
            "context_usage" => sc.latest = Some(e["snapshot"].clone()),
            "session_started" => sc.model = e["model_reported"].as_str().map(str::to_string),
            "tool_call" => {
                open = true;
                let name = e["tool"]
                    .as_str()
                    .or_else(|| e["kind"].as_str())
                    .filter(|n| !n.is_empty())
                    .unwrap_or("other");
                *sc.calls.entry(name.to_string()).or_insert(0) += 1;
            }
            // anything of a turn that follows the last turn end opens the next turn
            "user_prompt" | "chunk" | "tool_update" | "plan" | "permission_request" => open = true,
            "usage" => {
                let (used, cache) = (e["context_used"].as_u64(), e["cache_read"].as_u64());
                if used.is_some() {
                    sc.used = used;
                }
                if e["context_size"].as_u64().is_some() {
                    sc.size = e["context_size"].as_u64();
                }
                if !open && !sc.series.is_empty() {
                    // usage that trails the turn end belongs to that turn
                    if let (Some(p), Some(u)) = (sc.series.last_mut(), used) {
                        p["total"] = json!(u);
                        p["cache_read"] = json!(cache.or(p["cache_read"].as_u64()));
                        prev_total = Some(u);
                    }
                } else {
                    cur = (used.or(cur.0), cache.or(cur.1));
                }
            }
            "compaction" => compacted = true,
            "turn_end" => {
                sc.turns += 1;
                open = false;
                let (used, cache) = std::mem::take(&mut cur);
                if let Some(total) = used {
                    let trimmed = !compacted && prev_total.is_some_and(|p| total < p);
                    sc.series.push(json!({
                        "turn": sc.turns, "t": e["t"].as_u64().unwrap_or(0), "total": total,
                        "cache_read": cache, "trimmed": trimmed,
                    }));
                    prev_total = Some(total);
                    compacted = false;
                }
            }
            _ => {}
        }
    }
    sc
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
        if let Some(server) = mcp_server_of(tool) {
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
fn aura_snapshot(sc: &Scan, configured: &[String], config_hint: &str) -> Option<Value> {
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
pub(crate) fn view<'a>(
    rows: impl IntoIterator<Item = &'a Value>,
    id: &str,
    agent: &str,
    live: bool,
    configured: &[String],
) -> Value {
    let sc = scan(rows);
    let (origin, latest, not_reported) = if agent == CLAUDE {
        let mut l = sc.latest.clone().unwrap_or(Value::Null);
        if let Some(o) = l.as_object_mut() {
            o.insert("tool_calls".into(), json!(calls_json(&sc.calls)));
        }
        ("agent", l, Vec::new())
    } else {
        let l = aura_snapshot(&sc, configured, "its MCP config").unwrap_or(Value::Null);
        ("aura", l, NOT_REPORTED.to_vec())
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
        "series": sc.series,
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
    Some(view(rows.iter(), id, &agent, false, &conf))
}

/// MCP server names the agent's config files list (names only).
fn configured(reg: &Registry, agent: &str) -> Vec<String> {
    reg.get(agent)
        .map(|m| aura_core::mcpconfig::server_names(&m.mcp_config))
        .unwrap_or_default()
}

pub async fn context(State(st): St, Path(id): Path<String>) -> ApiResult {
    if let Some(l) = st.live(&id) {
        let s = lock(&l.state);
        let live = !s.closed && !s.exited;
        let conf = configured(&st.reg, &l.meta.agent);
        return Ok(Json(view(s.log.iter(), &id, &l.meta.agent, live, &conf)));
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
        let v = view(rows.iter(), "s", "claude", true, &[]);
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
        let v = view(rows.iter(), "s", "grok", false, &[]);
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
        let c = view(rows.iter(), "s", "claude", true, &[]);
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
}
