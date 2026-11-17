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
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": text}),
    )
    .await;
}

#[tokio::test]
async fn a_claude_session_serves_the_latest_breakdown_live_and_after_it_ended() {
    let (s, id, mut ws) = claude().await;
    let path = format!("/api/v1/sessions/{id}/context");
    // nothing before the first turn: supported, no snapshot, no points
    let v = s.get_json(&path).await;
    assert_eq!(
        (
            v["agent"].as_str(),
            v["supported"].as_bool(),
            v["live"].as_bool()
        ),
        (Some("claude"), Some(true), Some(true))
    );
    assert!(v["reason"].is_null() && v["latest"].is_null());
    assert_eq!(v["origin"], "agent");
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
    assert_eq!(live["origin"], "agent");
    assert_eq!(live["not_reported"], json!([]));
    // the tool calls are the server's own count from the `tool_call` events (Bash, once a turn)
    assert_eq!(
        live["latest"]["tool_calls"],
        json!([{"name": "Bash", "calls": 2}])
    );
    assert_eq!(
        live["latest"]["mcp"]["servers"][0]["name"],
        "claude.ai Fake Docs"
    );
    // the series: one point per API call (the fixture's turn makes two), the turn's last marked
    let pts = live["series"].as_array().unwrap();
    let shape: Vec<(u64, u64, bool)> = pts
        .iter()
        .map(|p| {
            (
                p["turn"].as_u64().unwrap(),
                p["call"].as_u64().unwrap(),
                p["end"] == true,
            )
        })
        .collect();
    assert_eq!(
        shape,
        [(1, 1, false), (1, 2, true), (2, 1, false), (2, 2, true)],
        "{live}"
    );
    assert!(pts.iter().all(|p| p["total"].as_u64().unwrap() > 0));
    // a point's cache read is its own call's (1000), not the turn's sum the result carries (2500)
    assert_eq!(pts[0]["cache_read"], 1000);

    // after the session ended and the server restarted, the stored transcript answers the same
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    let s = s
        .restart(&[("claude", fake("agent_claude.py", "ctx"))])
        .await;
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
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 409);
    let s = s
        .restart(&[("claude", fake("agent_claude.py", "ctx"))])
        .await;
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

/// Every agent gets the same view: aura builds it for an agent that reports no breakdown, from
/// the usage events, the tool calls it counted and the agent's MCP config, and lists what the
/// agent does not report. Codex's MCP tool call shows as a used server.
#[tokio::test]
async fn another_agent_gets_the_same_view_built_by_aura() {
    let s = Srv::new(&[("codex", fake("agent_codex.py", "tools"))]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("codex", "bypass").await;
    let path = format!("/api/v1/sessions/{id}/context");
    // before any usage: the shape is there, the snapshot is not
    let v: Value = s.get_json(&path).await;
    assert_eq!(
        (v["supported"].clone(), v["origin"].clone()),
        (json!(true), json!("aura"))
    );
    assert!(v["latest"].is_null() && v["series"] == json!([]));
    prompt(&s, &id, "one").await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    prompt(&s, &id, "two").await;
    ws.until(|m| is_event(m, &id, "turn_end") && m["event"]["duration_ms"].is_number())
        .await;
    // the second turn end: wait until the log holds both
    let v: Value = loop {
        let v = s.get_json(&path).await;
        if v["series"].as_array().unwrap().len() == 2 {
            break v;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    };
    assert_eq!(v["agent"], "codex");
    assert_eq!(v["origin"], "aura");
    assert!(v["reason"].is_null());
    let nr: Vec<&str> = v["not_reported"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    for want in [
        "system_prompt",
        "memory_files",
        "skills",
        "autocompact",
        "mcp_tools",
        "messages_split",
        "deferred",
    ] {
        assert!(nr.contains(&want), "{want} in {nr:?}");
    }
    let l = &v["latest"];
    // codex reports its own window (`modelContextWindow`) and total
    assert_eq!(
        (l["total"].clone(), l["max"].clone(), l["turn"].clone()),
        (json!(1020), json!(258_400), json!(2))
    );
    assert!(l["source"].as_str().unwrap().starts_with("aura:"));
    let cats: Vec<(&str, u64)> = l["categories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["id"].as_str().unwrap(), c["tokens"].as_u64().unwrap()))
        .collect();
    assert_eq!(cats, [("in_context", 1020), ("free_space", 257_380)]);
    assert!(l["autocompact_threshold"].is_null());
    // the server's own count of the tool calls, by tool name, for two turns
    let calls: std::collections::BTreeMap<String, u64> = l["tool_calls"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap().to_string(),
                c["calls"].as_u64().unwrap(),
            )
        })
        .collect();
    for (name, n) in [
        ("shell", 1),
        ("apply_patch", 1),
        ("web_search", 2),
        ("mcp__fake_docs__read_page", 2),
        ("ns__lookup", 2),
    ] {
        assert_eq!(calls.get(name), Some(&n), "{name}: {calls:?}");
    }
    // the MCP tool call makes its server `used`
    let srv = l["mcp"]["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["name"] == "fake_docs")
        .unwrap_or_else(|| panic!("{}", l["mcp"]));
    assert_eq!(
        (srv["status"].clone(), srv["tools"].clone()),
        (json!("used"), json!(1))
    );
    // the series: usage events give a point per turn
    assert_eq!(v["series"][1]["total"], 1020);
    // refresh stays Claude's: another agent has nothing to ask for
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/refresh"), json!({}))
        .await;
    assert_eq!(r.status(), 409);
    s.stop().await;
}

/// An ACP agent (Grok) gets the same view, with an empty `tool_calls`-by-kind count from its
/// tool kinds.
#[tokio::test]
async fn an_acp_agent_counts_its_tool_calls_by_kind() {
    let s = Srv::new(&[("grok", fake("agent_acp.py", "turn"))]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("grok", "bypass").await;
    prompt(&s, &id, "one").await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    let v: Value = s.get_json(&format!("/api/v1/sessions/{id}/context")).await;
    assert_eq!(
        (
            v["agent"].clone(),
            v["origin"].clone(),
            v["supported"].clone()
        ),
        (json!("grok"), json!("aura"), json!(true))
    );
    assert!(v["series"].is_array());
    // the events carry the kind as the tool name, and the count follows them
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let kinds: Vec<&str> = ev["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "tool_call")
        .filter_map(|e| e["tool"].as_str())
        .collect();
    if !kinds.is_empty() {
        let calls = v["latest"]["tool_calls"]
            .as_array()
            .expect("latest with usage");
        assert_eq!(
            calls
                .iter()
                .map(|c| c["calls"].as_u64().unwrap())
                .sum::<u64>() as usize,
            kinds.len()
        );
    }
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

/// The context grows live: a Claude turn of three API calls and two tool calls (the fixture's
/// `ctxlive` mode answers `get_context_usage` mid-turn, as the real claude does) gets breakdowns
/// DURING the turn, and the WebSocket carries `context` pushes with the new points before the
/// turn ends; the turn's end still gets its own breakdown, and the pushes rebuild the document.
#[tokio::test]
async fn the_view_grows_during_a_turn_and_is_pushed_over_the_websocket() {
    let mut argv = fake("agent_claude.py", "ctxlive");
    argv.extend(["".into(), "1.1".into()]);
    let s = Srv::new(&[("claude", argv)]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    let path = format!("/api/v1/sessions/{id}/context");
    let first = s.get_json(&path).await;
    prompt(&s, &id, "run ls then read a.txt").await;
    let seen = ws.until(|m| is_event(m, &id, "turn_end")).await;
    let mid_snaps = seen
        .iter()
        .filter(|m| is_event(m, &id, "context_usage"))
        .count();
    assert!(mid_snaps >= 2, "breakdowns during the turn: {mid_snaps}");
    let pushes: Vec<&Value> = seen
        .iter()
        .filter(|m| m["type"] == "context" && m["session"] == id.as_str())
        .collect();
    assert!(
        pushes.len() >= 3,
        "pushes during the turn: {}",
        pushes.len()
    );
    assert!(
        pushes.iter().any(|m| m["view"]["latest_in_turn"] == true),
        "a pushed view holds a mid-turn breakdown"
    );
    assert!(
        pushes.iter().all(|m| m["view"]["series"].is_null()),
        "the series travels as points, not whole"
    );
    // the breakdown travels only when it changed: the first push carries it, a push of a new
    // point alone does not
    assert!(pushes[0]["view"].get("latest").is_some());
    assert!(
        pushes
            .iter()
            .any(|m| m["view"].get("latest").is_none()
                && !m["points"].as_array().unwrap().is_empty()),
        "a point-only push leaves the breakdown out"
    );
    // the pushes rebuild the series the document has (points numbered `from` and up replace)
    let after = ws
        .until(|m| is_event(m, &id, "context_usage") && m["event"]["snapshot"]["total"] == 17_600)
        .await;
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    let mut series: Vec<Value> = first["series"].as_array().unwrap().clone();
    let mut rev = first["rev"].as_u64().unwrap();
    let mut more = vec![];
    let mut latest = first["latest"].clone();
    while let Ok(Ok(Some(Ok(m)))) = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        futures_util::StreamExt::next(&mut ws.0),
    )
    .await
    .map(Ok::<_, ()>)
    {
        if let tokio_tungstenite::tungstenite::Message::Text(t) = m {
            more.push(serde_json::from_str::<Value>(t.as_str()).unwrap());
        }
    }
    for m in seen.iter().chain(after.iter()).chain(more.iter()) {
        if m["type"] != "context" || m["session"] != id.as_str() {
            continue;
        }
        let from = m["from"].as_u64().unwrap();
        assert!(m["rev"].as_u64().unwrap() > rev, "revisions grow");
        rev = m["rev"].as_u64().unwrap();
        let last = series.last().map_or(0, |p| p["n"].as_u64().unwrap());
        assert!(
            from <= last + 1,
            "no point is skipped: from {from} after {last}"
        );
        series.retain(|p| p["n"].as_u64().unwrap() < from);
        series.extend(m["points"].as_array().unwrap().iter().cloned());
        if let Some(l) = m["view"].get("latest") {
            latest = l.clone();
        }
    }
    let v = s.get_json(&path).await;
    assert_eq!(
        Value::Array(series),
        v["series"],
        "the pushes rebuild the document"
    );
    assert_eq!(latest, v["latest"], "and its breakdown");
    let pts = v["series"].as_array().unwrap();
    assert_eq!(pts.len(), 3, "one point per API call: {v}");
    assert_eq!(pts[2]["end"], true);
    // the turn's end breakdown came after the turn (15.7k + Messages 1000 x turn 1 + 300 x 3 calls)
    assert_eq!(v["latest"]["total"], 17_600);
    assert_eq!(v["latest_in_turn"], false);
    assert_eq!(
        v["turn_tools"],
        json!([{"turn": 1, "calls": 2, "mcp_calls": 0}])
    );
    // the session's end is pushed (`live` turns false), and only once
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    ws.until(|m| {
        m["type"] == "context" && m["session"] == id.as_str() && m["view"]["live"] == false
    })
    .await;
    let mut again = 0;
    while let Ok(Some(Ok(m))) = tokio::time::timeout(
        std::time::Duration::from_millis(800),
        futures_util::StreamExt::next(&mut ws.0),
    )
    .await
    {
        if let tokio_tungstenite::tungstenite::Message::Text(t) = m {
            let m: Value = serde_json::from_str(t.as_str()).unwrap();
            again += usize::from(m["type"] == "context" && m["session"] == id.as_str());
        }
    }
    assert_eq!(again, 0, "no second push of the same end");
    s.stop().await;
}
