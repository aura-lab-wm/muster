//! Astra round 4: a kill that does not complete in time still leaves the session stopped, at
//! once, saying so (the wait for it is bounded). Its own binary: it sets the kill hooks.

mod common;
use common::*;
use serde_json::json;
use std::time::{Duration, Instant};

#[tokio::test]
async fn a_kill_that_does_not_finish_still_stops_the_session_in_bounded_time() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "1000");
    std::env::set_var("MUSTER_CONFIRM_WAIT_MS", "1000");
    std::env::set_var("MUSTER_KILL_WAIT_MS", "500");
    let (s, _cfg) = claude_srv("ctxhanginit").await;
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
    let r = s
        .post(
            &format!("/api/v1/sessions/{id}/context/apply"),
            json!({"append_prompt": "x"}),
        )
        .await;
    assert_eq!(r.status().as_u16(), 200);
    // from here every kill takes 6 s
    std::env::set_var("MUSTER_TEST_KILL_DELAY_MS", "6000");
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    let t = Instant::now();
    let mut e = json!(null);
    while t.elapsed() < Duration::from_secs(5) {
        e = s
            .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
            .await;
        if e["blocked"]
            .as_str()
            .unwrap_or("")
            .contains("could not be confirmed")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        e["gate"], "stopped",
        "stopped before the slow kill ends: {e}"
    );
    assert!(
        e["blocked"]
            .as_str()
            .unwrap_or("")
            .contains("could not be confirmed"),
        "{}",
        e["blocked"]
    );
    // The synthetic turn end releases the UI, while a CLI Undo on the same worktree
    // must wait for the delayed process-group kill itself.
    let repo = s.repo();
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    let why = muster_core::snapshot::undo(&repo, &id, "1", false)
        .unwrap_err()
        .to_string();
    assert!(why.contains("a turn or undo is running"), "{why}");
    std::env::remove_var("MUSTER_TEST_KILL_DELAY_MS");
    tokio::time::timeout(Duration::from_secs(12), async {
        loop {
            match muster_core::snapshot::undo(&repo, &id, "1", false) {
                Ok(_) => break,
                Err(e) if e.to_string().contains("a turn or undo is running") => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => panic!("undo after confirmed kill failed: {e:#}"),
            }
        }
    })
    .await
    .expect("the confirmed kill releases Undo without a Reconcile");
    s.stop().await;
}
