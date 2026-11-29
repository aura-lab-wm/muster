//! Astra round 5 NEW 1: a kill that timed out is still owned. A Reconcile right after it (and
//! again) reports the kill as unconfirmed and starts no second agent while the first one has
//! not been confirmed ended; once it has, Reconcile recovers. Its own binary: it counts the fake
//! agents among this process's children, and sets the kill hooks.
#![cfg(unix)]

mod common;
use common::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn agents() -> usize {
    let me = std::process::id().to_string();
    let out = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,command="])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| {
            let mut it = l.split_whitespace();
            let _ = it.next();
            it.next() == Some(me.as_str()) && l.contains("agent_claude.py")
        })
        .count()
}

async fn post(s: &Srv, p: &str, body: Value) -> (u16, Value) {
    let r = s.post(p, body).await;
    let st = r.status().as_u16();
    (st, r.json().await.unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_timed_out_kill_stays_owned_and_reconcile_never_starts_a_second_agent() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "1000");
    std::env::set_var("MUSTER_CONFIRM_WAIT_MS", "1000");
    std::env::set_var("MUSTER_KILL_WAIT_MS", "500");
    let (s, _cfg) = claude_srv("ctxhanginit1").await;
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
    let (st, _) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!(st, 200);
    // from here every kill takes 4 s, far past the 0.5 s the session waits for one
    std::env::set_var("MUSTER_TEST_KILL_DELAY_MS", "4000");
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    let t = Instant::now();
    loop {
        let e = s.get_json(&format!("{base}/edit")).await;
        if e["blocked"]
            .as_str()
            .unwrap_or("")
            .contains("could not be confirmed")
        {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(6), "never stopped: {e}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    std::env::remove_var("MUSTER_TEST_KILL_DELAY_MS");
    // at once, and again: the first agent is not confirmed ended, so nothing is started
    for round in 0..2 {
        assert_eq!(agents(), 1, "round {round}: one agent, the unconfirmed one");
        let (st, v) = post(&s, &format!("{base}/reconcile"), json!({})).await;
        assert_eq!(st, 409, "round {round}: {v}");
        assert!(
            v["error"]
                .as_str()
                .unwrap_or("")
                .contains("could not be confirmed"),
            "round {round}: {v}"
        );
        assert!(agents() <= 1, "round {round}: a second agent was started");
    }
    // once the first agent's end is confirmed, Reconcile brings the session back
    let mut ok = None;
    for _ in 0..80 {
        assert!(agents() <= 1, "two agents at once");
        let (st, v) = post(&s, &format!("{base}/reconcile"), json!({})).await;
        if st == 200 {
            ok = Some(v);
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        ok.is_some(),
        "Reconcile never recovered after the kill completed"
    );
    s.stop().await;
}
