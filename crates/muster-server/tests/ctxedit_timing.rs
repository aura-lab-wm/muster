//! Astra round 4 NEW 7: the wait for Claude's confirming init starts when a turn is actually
//! handed to the agent, on both ways a turn starts (a prompt, a steer on an idle session), and not
//! before. Its own binary: it sets `MUSTER_CONFIRM_WAIT_MS` and the turn-preparation delay hook.

mod common;
use common::*;
use serde_json::{json, Value};
use std::time::Duration;

async fn session(mode: &str) -> (Srv, tempfile::TempDir, String) {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "1000");
    std::env::set_var("MUSTER_CONFIRM_WAIT_MS", "1500");
    let (s, cfg) = claude_srv(mode).await;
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
    (s, cfg, id)
}

async fn gate_after(s: &Srv, id: &str, ms: u64) -> Value {
    let mut e = Value::Null;
    for _ in 0..ms / 100 {
        e = s
            .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
            .await;
        if e["gate"] == "stopped" || e["gate"] == "ready" {
            return e;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    e
}

/// A steer on an idle confirming session starts the turn: if Claude never answers it with an
/// init, the bounded wait ends in a stop (it is never left "confirming" for good).
#[tokio::test]
async fn an_idle_steer_starts_the_confirmation_wait() {
    let (s, _cfg, id) = session("ctxhanginit").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let r = s
        .post(&format!("{base}/apply"), json!({"append_prompt": "x"}))
        .await;
    assert_eq!(r.status().as_u16(), 200);
    let r = s
        .post(
            &format!("/api/v1/sessions/{id}/steer"),
            json!({"text": "two"}),
        )
        .await;
    assert!(r.status().is_success(), "{}", r.status());
    let e = gate_after(&s, &id, 10_000).await;
    assert_eq!(e["gate"], "stopped", "{e}");
    s.stop().await;
}

/// The turn is handed to Claude only after a slow preparation (3 s, longer than the 1.5 s wait):
/// the wait counts from the delivery, so Claude's prompt init confirms the version.
#[tokio::test]
async fn the_wait_counts_from_delivery_not_from_admission() {
    std::env::set_var("MUSTER_TEST_TURN_PREP_MS", "3000");
    let (s, _cfg, id) = session("ctx").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let r = s
        .post(&format!("{base}/apply"), json!({"append_prompt": "x"}))
        .await;
    assert_eq!(r.status().as_u16(), 200);
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    let e = gate_after(&s, &id, 15_000).await;
    assert_eq!(
        e["gate"], "ready",
        "confirmed, not timed out: {}",
        e["blocked"]
    );
    s.stop().await;
}
