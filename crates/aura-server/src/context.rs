//! `GET /api/v1/sessions/{id}/context` and `POST /api/v1/sessions/{id}/context/refresh`: what
//! fills a session's context window. Claude Code reports a breakdown (the driver turns its
//! `get_context_usage` answer into `context_usage` events); every agent's `usage` events give the
//! growth series. Same auth, Origin and CSRF rules as the other session routes (the guard layer).

use crate::api::blocking;
use crate::live::lock;
use crate::util::{conflict, not_found, ApiResult};
use crate::{recent, AppState};
use aura_core::transcript;
use aura_drivers::Command;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use std::sync::Arc;

type St = State<Arc<AppState>>;

/// The one agent that reports a breakdown of its context window.
const CLAUDE: &str = "claude";
const ONLY_CLAUDE: &str = "only Claude Code reports a breakdown of its context window";

/// Events read from a stored transcript (all of them: usage and turn ends are anywhere in it).
const STORED_ROWS: usize = 5_000_000;

/// The document for one session, from its event rows in order (the live log or the stored
/// transcript). `latest` is the last `context_usage` row's snapshot; `series` has one point per
/// turn end. For an agent other than Claude, `supported` is false and `series` still fills.
pub(crate) fn view<'a>(
    rows: impl IntoIterator<Item = &'a Value>,
    id: &str,
    agent: &str,
    live: bool,
) -> Value {
    let supported = agent == CLAUDE;
    let mut latest: Option<Value> = None;
    let mut series: Vec<Value> = Vec::new();
    // the turn's last usage: (context_used, cache_read)
    let mut cur: (Option<u64>, Option<u64>) = (None, None);
    let mut turns = 0u64;
    let mut compacted = false;
    let mut open = false;
    let mut prev_total: Option<u64> = None;
    for e in rows {
        match e["type"].as_str().unwrap_or("") {
            "context_usage" => latest = Some(e["snapshot"].clone()),
            // anything of a turn that follows the last turn end opens the next turn
            "user_prompt" | "chunk" | "tool_call" | "tool_update" | "plan"
            | "permission_request" => open = true,
            "usage" => {
                let (used, cache) = (e["context_used"].as_u64(), e["cache_read"].as_u64());
                if !open && !series.is_empty() {
                    // usage that trails the turn end belongs to that turn
                    if let (Some(p), Some(u)) = (series.last_mut(), used) {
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
                turns += 1;
                open = false;
                let (used, cache) = std::mem::take(&mut cur);
                if let Some(total) = used {
                    let trimmed = !compacted && prev_total.is_some_and(|p| total < p);
                    series.push(json!({
                        "turn": turns, "t": e["t"].as_u64().unwrap_or(0), "total": total,
                        "cache_read": cache, "trimmed": trimmed,
                    }));
                    prev_total = Some(total);
                    compacted = false;
                }
            }
            _ => {}
        }
    }
    json!({
        "session": id,
        "agent": agent,
        "live": live,
        "supported": supported,
        "reason": (!supported).then_some(ONLY_CLAUDE),
        "latest": if supported { latest.unwrap_or(Value::Null) } else { Value::Null },
        "series": series,
    })
}

pub async fn context(State(st): St, Path(id): Path<String>) -> ApiResult {
    if let Some(l) = st.live(&id) {
        let s = lock(&l.state);
        let live = !s.closed && !s.exited;
        return Ok(Json(view(s.log.iter(), &id, &l.meta.agent, live)));
    }
    let home = st.home.clone();
    let doc = blocking(move || {
        let agent = recent::load(&home)
            .get(&id)
            .map(|r| r.launch["agent"].as_str().unwrap_or("").to_string())?;
        let rows = transcript::read(&home, &id, 0, STORED_ROWS)
            .map(|p| p.events)
            .unwrap_or_default();
        Some(view(rows.iter(), &id, &agent, false))
    })
    .await?;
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
        let v = view(rows.iter(), "s", "claude", true);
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
        let v = view(rows.iter(), "s", "grok", false);
        let p = v["series"].as_array().unwrap();
        assert_eq!(p.len(), 2, "{v}");
        assert_eq!((p[0]["turn"].clone(), p[0]["total"].clone(), p[0]["cache_read"].clone()), (json!(1), json!(25), json!(5)));
        assert_eq!((p[1]["turn"].clone(), p[1]["cache_read"].clone()), (json!(3), Value::Null));
        // not Claude: no breakdown, with the reason, and the series stays
        assert_eq!(v["supported"], false);
        assert!(v["reason"].is_string() && v["latest"].is_null());
        rows.push(json!({"type": "context_usage", "snapshot": {"turn": 1}}));
        // a Claude session reports the last snapshot
        let c = view(rows.iter(), "s", "claude", true);
        assert_eq!(c["latest"]["turn"], 1);
        assert!(c["reason"].is_null());
    }
}
