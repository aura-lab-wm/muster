//! Astra round 5 NEW 2: a confirmation clears only the replaced generation's error. A valid init
//! confirms the version, the replacement then fails its turn (a non-retryable error) while the
//! commit is held: the session ends in error, not idle. Its own binary: it sets the commit hook.

mod common;
use common::*;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn the_replacement_s_own_error_survives_the_confirmation() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "1000");
    let (s, _cfg) = claude_srv("ctxerrresume").await;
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
    let base = format!("/api/v1/sessions/{id}/context");
    let r = s
        .post(&format!("{base}/apply"), json!({"append_prompt": "x"}))
        .await;
    assert_eq!(r.status().as_u16(), 200);
    std::env::set_var("MUSTER_TEST_COMMIT_DELAY_MS", "1500");
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    ws.until(|m| is_event(m, &id, "error")).await;
    let mut e = json!(null);
    for _ in 0..60 {
        e = s.get_json(&format!("{base}/edit")).await;
        if e["gate"] == "ready" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    std::env::remove_var("MUSTER_TEST_COMMIT_DELAY_MS");
    assert_eq!(e["gate"], "ready", "the version is confirmed: {e}");
    tokio::time::sleep(Duration::from_millis(300)).await;
    let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    assert_eq!(d["status"], "error", "the replacement's own error is kept");
    s.stop().await;
}
