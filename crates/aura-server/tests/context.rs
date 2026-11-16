//! `GET /sessions/{id}/context` and `POST /sessions/{id}/context/refresh` against a real bound
//! server and the fixture agents (the Claude fixture's `ctx` mode answers `get_context_usage` and
//! `mcp_status` with the shapes the real claude 2.1.325 writes).

mod common;
use common::*;
use serde_json::{json, Value};

const HOSTILE: &str = "https://evil.example";

async fn claude() -> (Srv, String, Ws) {
    let s = Srv::new(&[("claude", fake("agent_claude.py", "ctx"))]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    (s, id, ws)
}

async fn prompt(s: &Srv, id: &str, text: &str) {
    s.post_json(&format!("/api/v1/sessions/{id}/prompt"), json!({"text": text}))
        .await;
}

#[tokio::test]
async fn a_claude_session_serves_the_latest_breakdown_live_and_after_it_ended() {
    let (s, id, mut ws) = claude().await;
    let path = format!("/api/v1/sessions/{id}/context");
    // nothing before the first turn: supported, no snapshot, no points
    let v = s.get_json(&path).await;
    assert_eq!((v["agent"].as_str(), v["supported"].as_bool(), v["live"].as_bool()), (Some("claude"), Some(true), Some(true)));
    assert!(v["reason"].is_null() && v["latest"].is_null());
    assert_eq!(v["series"], json!([]));

    prompt(&s, &id, "one").await;
    ws.until(|m| is_event(m, &id, "context_usage")).await;
    prompt(&s, &id, "two").await;
    let seen = ws
        .until(|m| is_event(m, &id, "context_usage") && m["event"]["snapshot"]["turn"] == 2)
        .await;
    assert!(seen.iter().any(|m| is_event(m, &id, "turn_end")));

    let live = s.get_json(&path).await;
    assert_eq!(live["live"], true);
    assert_eq!(live["latest"]["turn"], 2);
    assert_eq!(live["latest"]["total"], 17_700);
    assert_eq!(live["latest"]["mcp"]["servers"][0]["name"], "claude.ai Fake Docs");
    // the series: one point per turn end, from the turn's last usage event
    let pts = live["series"].as_array().unwrap();
    assert_eq!(pts.len(), 2, "{live}");
    assert_eq!((pts[0]["turn"].clone(), pts[1]["turn"].clone()), (json!(1), json!(2)));
    assert!(pts.iter().all(|p| p["total"].as_u64().unwrap() > 0 && p["trimmed"] == false));
    // the result's usage is the last of the turn
    assert_eq!(pts[0]["cache_read"], 2500);

    // after the session ended and the server restarted, the stored transcript answers the same
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({})).await;
    let s = s.restart(&[("claude", fake("agent_claude.py", "ctx"))]).await;
    let gone = s.get_json(&path).await;
    assert_eq!(gone["live"], false);
    assert_eq!(gone["supported"], true);
    assert_eq!(gone["latest"], live["latest"]);
    assert_eq!(gone["series"], live["series"]);
    // a session nobody knows is a 404
    assert_eq!(s.get("/api/v1/sessions/nope/context").await.status(), 404);
    s.stop().await;
}

#[tokio::test]
async fn a_refresh_asks_the_live_session_again_and_answers_202() {
    let (s, id, mut ws) = claude().await;
    // before any prompt: a snapshot of turn 0
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 202);
    let seen = ws.until(|m| is_event(m, &id, "context_usage")).await;
    assert_eq!(seen.last().unwrap()["event"]["snapshot"]["turn"], 0);
    let v = s.get_json(&format!("/api/v1/sessions/{id}/context")).await;
    assert_eq!(v["latest"]["turn"], 0);
    assert_eq!(v["series"], json!([]));

    // not live any more: 409, and a session nobody knows: 404
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({})).await;
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 409);
    let s = s.restart(&[("claude", fake("agent_claude.py", "ctx"))]).await;
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 409, "an ended session of an earlier process");
    let r = s
        .post("/api/v1/sessions/nope/context/refresh", json!({}))
        .await;
    assert_eq!(r.status(), 404);
    s.stop().await;
}

#[tokio::test]
async fn another_agent_has_no_breakdown_but_still_has_its_growth_series() {
    let s = Srv::new(&[("grok", fake("agent_acp.py", "turn"))]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("grok", "bypass").await;
    prompt(&s, &id, "one").await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    let v: Value = s.get_json(&format!("/api/v1/sessions/{id}/context")).await;
    assert_eq!(v["agent"], "grok");
    assert_eq!(v["supported"], false);
    assert!(v["reason"].as_str().unwrap().contains("Claude Code"));
    assert!(v["latest"].is_null());
    // `series` is filled from the usage events whenever the agent reports a context size
    assert!(v["series"].is_array());
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 409, "only Claude has a breakdown to refresh");
    // and nothing reached the agent for it: the session still answers
    prompt(&s, &id, "two").await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    s.stop().await;
}

/// The same guard as every other session route: no cookie, a hostile Origin, or no CSRF header is
/// refused, so a page of another origin cannot make the session spend a request.
#[tokio::test]
async fn the_routes_refuse_a_hostile_page() {
    let (s, id, _ws) = claude().await;
    let get = format!("/api/v1/sessions/{id}/context");
    let post = format!("/api/v1/sessions/{id}/context/refresh");
    let r = s.http.get(s.url(&get)).send().await.unwrap();
    assert_eq!(r.status(), 401, "no cookie");
    let r = s
        .http
        .get(s.url(&get))
        .header("Cookie", s.cookie())
        .header("Origin", HOSTILE)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let r = s
        .http
        .post(s.url(&post))
        .header("Cookie", s.cookie())
        .header("Origin", HOSTILE)
        .header("X-Aura", "1")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "hostile Origin on the POST");
    let r = s
        .http
        .post(s.url(&post))
        .header("Cookie", s.cookie())
        .header("Origin", s.origin())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "no CSRF header");
    // the Host header of a DNS-rebinding page
    let r = s
        .http
        .get(s.url(&get))
        .header("Cookie", s.cookie())
        .header("Host", "evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403, "rebinding Host");
    s.stop().await;
}
