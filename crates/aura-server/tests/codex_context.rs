//! A Codex session's own context reports (`context_usage` events from the Codex driver, contract
//! C1) reach the WebSocket, the live event log and the stored transcript, against a real bound
//! server and the fake Codex in its `ctx` mode (shapes of codex-cli 0.167.2, fake values).

mod common;
use common::*;
use serde_json::{json, Value};

fn snapshot(m: &Value) -> &Value {
    &m["event"]["snapshot"]
}

#[tokio::test]
async fn codex_context_reports_reach_the_stream_and_the_transcript() {
    let s = Srv::new(&[("codex", fake("agent_codex.py", "ctx"))]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("codex", "bypass").await;
    // before any prompt: Codex's inventory, turn 0
    let seen = ws.until(|m| is_event(m, &id, "context_usage")).await;
    let s0 = snapshot(seen.last().unwrap()).clone();
    assert_eq!(s0["turn"], 0);
    let names: Vec<(&str, &str, u64)> = s0["mcp"]["servers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["name"].as_str().unwrap(),
                x["status"].as_str().unwrap(),
                x["tools"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("fake docs", "connected", 2),
            ("needs login", "needs-auth", 0),
            ("broken", "failed", 0)
        ]
    );
    assert_eq!(s0["skills"], json!({"count": 2, "tokens": 0}));
    assert_eq!(s0["autocompact_threshold"], 200_000);

    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "go"}),
    )
    .await;
    let seen = ws
        .until(|m| is_event(m, &id, "context_usage") && snapshot(m)["turn"] == 1)
        .await;
    let s1 = snapshot(seen.last().unwrap()).clone();
    assert_eq!(
        (s1["total"].clone(), s1["max"].clone()),
        (json!(30_500), json!(258_400))
    );
    assert!(s1["source"]
        .as_str()
        .unwrap()
        .starts_with("codex app-server thread/tokenUsage/updated"));
    assert!(seen.iter().any(|m| is_event(m, &id, "turn_end")));

    // the live log holds them, numbered like every other event
    let live = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let ctx: Vec<&Value> = live["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["type"] == "context_usage")
        .collect();
    assert!(ctx.len() >= 2, "{live}");
    assert!(ctx.iter().all(|e| e["seq"].as_u64().unwrap() > 0));
    assert!(!live.to_string().contains("FAKE-TOKEN-1"));

    // and so does the stored transcript, after the session ended and the server restarted
    s.post_json(&format!("/api/v1/sessions/{id}/close"), json!({}))
        .await;
    let s = s.restart(&[("codex", fake("agent_codex.py", "ctx"))]).await;
    let stored = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert_eq!(stored["live"], false);
    let last = stored["events"]
        .as_array()
        .unwrap()
        .iter()
        .rfind(|e| e["type"] == "context_usage")
        .cloned()
        .unwrap_or_else(|| panic!("{stored}"));
    assert_eq!(last["snapshot"]["total"], 30_500);
    assert_eq!(
        last["snapshot"]["mcp"]["servers"].as_array().unwrap().len(),
        3
    );
    s.stop().await;
}
