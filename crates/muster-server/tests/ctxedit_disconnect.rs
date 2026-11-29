//! A caller that stops waiting (a closed tab, a CLI whose request timed out) never cuts a change
//! or its recovery in half: the edit runs to its end on the server. Its own binary: it sets
//! `MUSTER_CONTROL_WAIT_MS` for the process.

mod common;
use common::*;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn an_apply_whose_caller_gives_up_still_runs_to_its_end() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "3000");
    let (s, cfg) = claude_srv("ctxtogglelate").await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "one"}),
    )
    .await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    ws.until(|m| is_event(m, &id, "context_usage")).await;
    // the caller waits 0.4 s, then drops the request (Claude answers the switch 1 s late)
    let r = s
        .http
        .post(s.url(&format!("/api/v1/sessions/{id}/context/apply")))
        .header("Cookie", s.cookie())
        .header("Origin", s.origin())
        .header("X-Muster", "1")
        .timeout(Duration::from_millis(400))
        .json(&json!({"mcp_off": ["claude.ai Fake Docs"]}))
        .send()
        .await;
    assert!(r.is_err(), "the caller gave up");
    // the server carries the change to its end: v2 is committed, nothing is left half done
    let mut e = json!(null);
    for _ in 0..300 {
        e = s
            .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
            .await;
        if e["gate"] != "applying" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        e["gate"], "ready",
        "carried to its end, not cut in half: {}",
        e["blocked"]
    );
    assert!(
        e["versions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["n"] == 2),
        "v2 committed"
    );
    assert_eq!(
        folder_key_in(cfg.path(), &s.repo()),
        json!(["claude.ai Fake Docs"])
    );
    s.stop().await;
}
