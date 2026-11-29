//! Astra round 4: what a stopped and reconciled session looks like afterwards. Cancelled prompts
//! leave no titles behind (NEW 6), and a recovered agent does not inherit the failed one's error
//! state (NEW 8). Its own binary: it sets `MUSTER_CONFIRM_WAIT_MS` for the process.

mod common;
use common::*;
use serde_json::{json, Value};
use std::time::Duration;

async fn session(mode: &str) -> (Srv, tempfile::TempDir, String, Ws) {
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
    (s, cfg, id, ws)
}

async fn post(s: &Srv, p: &str, body: Value) -> (u16, Value) {
    let r = s.post(p, body).await;
    let st = r.status().as_u16();
    (st, r.json().await.unwrap_or(Value::Null))
}

async fn wait_gate(s: &Srv, id: &str, want: &str) -> Value {
    for _ in 0..150 {
        let e = s
            .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
            .await;
        if e["gate"] == want {
            return e;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the gate never became {want}");
}

async fn idle_with(s: &Srv, id: &str, turns: usize) -> Value {
    for _ in 0..150 {
        let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
        if d["status"] != "streaming" && d["turns"].as_array().map_or(0, |t| t.len()) >= turns {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    s.get_json(&format!("/api/v1/sessions/{id}")).await
}

fn titles(d: &Value) -> Vec<String> {
    d["turns"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["title"].as_str().unwrap_or("").to_string())
        .collect()
}

/// NEW 6: "three" and "four" are queued behind a confirming turn that never confirms; all three
/// are cancelled. After Reconcile the next turns carry their own titles, never the cancelled ones.
#[tokio::test]
async fn cancelled_prompts_leave_no_titles_for_later_turns() {
    let (s, _cfg, id, _ws) = session("ctxhanginit1").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, _) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!(st, 200);
    for t in ["two", "three", "four"] {
        s.post_json(&format!("/api/v1/sessions/{id}/prompt"), json!({"text": t}))
            .await;
    }
    wait_gate(&s, &id, "stopped").await;
    let (st, v) = post(&s, &format!("{base}/reconcile"), json!({})).await;
    assert_eq!(st, 200, "{v}");
    for (i, t) in ["after reconcile", "and on"].iter().enumerate() {
        s.post_json(&format!("/api/v1/sessions/{id}/prompt"), json!({"text": t}))
            .await;
        idle_with(&s, &id, 3 + i).await;
    }
    let d = idle_with(&s, &id, 4).await;
    assert_eq!(
        titles(&d),
        ["one", "two", "after reconcile", "and on"],
        "each turn keeps its own title"
    );
    s.stop().await;
}

/// NEW 8: Claude names another conversation once (the session stops, an error is recorded);
/// Reconcile brings the original back and turns complete: the session is not left in "error".
#[tokio::test]
async fn a_recovered_agent_does_not_inherit_the_failed_one_s_error() {
    let (s, _cfg, id, _ws) = session("ctxwrongsid1").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, _) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!(st, 200);
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    wait_gate(&s, &id, "stopped").await;
    let (st, v) = post(&s, &format!("{base}/reconcile"), json!({})).await;
    assert_eq!(st, 200, "{v}");
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "after reconcile"}),
    )
    .await;
    wait_gate(&s, &id, "ready").await;
    let d = idle_with(&s, &id, 3).await;
    assert_eq!(d["status"], "idle", "the recovered session is not in error");
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert!(
        ev["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["type"] == "error"
                || (e["type"] == "notice"
                    && e["message"]
                        .as_str()
                        .unwrap_or("")
                        .contains("instead of resuming"))),
        "the failed generation's error stays in the transcript"
    );
    s.stop().await;
}

/// NEW 5: the version's commit fails at the confirming init while the turn's real end is already
/// on its way: the turn ends once (one turn_end, one turn row), never twice.
#[cfg(unix)]
#[tokio::test]
async fn a_turn_ends_once_when_its_generation_is_retired_at_its_end() {
    use std::os::unix::fs::PermissionsExt;
    if skip_where_modes_do_not_bind("a_turn_ends_once_when_its_generation_is_retired_at_its_end") {
        return;
    }
    for round in 0..4 {
        let (s, _cfg, id, _ws) = session("ctx").await;
        let base = format!("/api/v1/sessions/{id}/context");
        let (st, _) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
        assert_eq!(st, 200);
        let dir = s.home.path().join("sessions").join(&id);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        s.post_json(
            &format!("/api/v1/sessions/{id}/prompt"),
            json!({"text": "two"}),
        )
        .await;
        wait_gate(&s, &id, "stopped").await;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let d = idle_with(&s, &id, 2).await;
        tokio::time::sleep(Duration::from_millis(600)).await;
        let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
        let ends = ev["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "turn_end")
            .count();
        let d2 = s.get_json(&format!("/api/v1/sessions/{id}")).await;
        assert_eq!(
            (ends, d2["turns"].as_array().unwrap().len()),
            (2, 2),
            "round {round}: turn one and turn two end once each ({})",
            d["status"]
        );
        s.stop().await;
    }
}
