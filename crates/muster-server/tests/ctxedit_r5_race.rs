//! Astra round 5, item 7: a confirmation that timed out is decided and turned into a stop in one
//! step: an init that arrives while the stop is being carried out is never committed (no version
//! committed under a stopped session). Its own binary: it sets the pause hook.

mod common;
use common::*;
use serde_json::json;
use std::time::Duration;

#[tokio::test]
async fn a_timeout_and_a_late_init_never_both_win() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "1000");
    std::env::set_var("MUSTER_CONFIRM_WAIT_MS", "1000");
    let (s, _cfg) = claude_srv("ctxlateinit").await;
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
    // the timeout (1 s after delivery) is decided, then held 3 s before it is carried out; the
    // agent's init comes 2.5 s after delivery, inside that window
    std::env::set_var("MUSTER_TEST_FAIL_PAUSE_MS", "3000");
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    std::env::remove_var("MUSTER_TEST_FAIL_PAUSE_MS");
    let e = s.get_json(&format!("{base}/edit")).await;
    let committed = e["versions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["n"] == 2);
    assert_eq!(e["gate"], "stopped", "{e}");
    assert!(
        !committed,
        "a version was committed under the stop that cancelled its turn: {}",
        e["versions"]
    );
    s.stop().await;
}
