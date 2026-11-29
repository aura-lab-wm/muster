//! An `mcp_toggle` Claude never answers is an uncertain outcome: the agent is killed and reaped,
//! brought back on the last durable version and checked. While the bringing back cannot be
//! verified (the new agent does not answer either) the session stays stopped: no edit, no turn.
//! Reconcile kills and restarts it again; once the agent's state is the durable version's, that
//! version waits for Claude's next init. Its own binary: it sets `MUSTER_CONTROL_WAIT_MS`.

mod common;
use common::*;
use serde_json::json;

#[tokio::test]
async fn an_agent_that_never_answers_keeps_edits_and_turns_stopped() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "500");
    let (s, _cfg) = claude_srv("ctxtogglenever").await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "one"}),
    )
    .await;
    ws.until(|m| is_event(m, &id, "context_usage")).await;
    let base = format!("/api/v1/sessions/{id}/context");
    let r = s
        .post(
            &format!("{base}/apply"),
            json!({"mcp_off": ["claude.ai Fake Docs"]}),
        )
        .await;
    assert_eq!(r.status(), 409);
    let e = s.get_json(&format!("{base}/edit")).await;
    assert_eq!(e["gate"], "stopped", "{e}");
    let r = s
        .post(
            &format!("{base}/apply"),
            json!({"mcp_off": ["plugin:fake:stdio"]}),
        )
        .await;
    assert_eq!(r.status(), 409, "no edit while stopped");
    let r = s
        .post(
            &format!("/api/v1/sessions/{id}/prompt"),
            json!({"text": "two"}),
        )
        .await;
    assert_eq!(r.status(), 409, "no turn while the context is uncertain");
    // the switch nobody answered was applied after all: a fresh agent finds the durable state,
    // needs no switch, and is verified
    let r = s.post(&format!("{base}/reconcile"), json!({})).await;
    assert_eq!(r.status(), 200);
    let e = s.get_json(&format!("{base}/edit")).await;
    assert_eq!(e["gate"], "confirming", "{e}");
    assert!(
        folder_key_in(_cfg.path(), &s.repo()) == json!([]),
        "the durable version's servers"
    );
    s.stop().await;
}
