//! Finding 2: an `mcp_toggle` Claude never answers is an uncertain outcome. The apply fails,
//! edits stop until the state is reconciled, and reconciling records what is really active.
//! Its own binary: it sets `AURA_CONTROL_WAIT_MS` and `CLAUDE_CONFIG_DIR` for the process.

mod common;
use common::*;
use serde_json::{json, Value};

#[tokio::test]
async fn an_unanswered_switch_blocks_edits_until_reconciled() {
    let cfg = tempfile::tempdir().unwrap();
    std::env::set_var("CLAUDE_CONFIG_DIR", cfg.path());
    std::env::set_var("AURA_CONTROL_WAIT_MS", "500");
    let mut argv = fake("agent_claude.py", "ctxtogglenever");
    argv.push(String::new());
    let s = Srv::new(&[("claude", argv)]).await;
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
    assert!(e["blocked"].is_string(), "{e}");
    let r = s
        .post(
            &format!("{base}/apply"),
            json!({"mcp_off": ["plugin:fake:stdio"]}),
        )
        .await;
    assert_eq!(r.status(), 409, "no edit while blocked");
    // what is really active: the fake applied both switches (off, then the take-back on)
    let v = s.post_json(&format!("{base}/reconcile"), json!({})).await;
    assert_eq!(v["version"]["reason"], "reconcile", "{v}");
    let real: Value =
        serde_json::from_str(&std::fs::read_to_string(cfg.path().join(".claude.json")).unwrap())
            .unwrap();
    let folder = std::fs::canonicalize(s.repo()).unwrap();
    assert_eq!(
        v["version"]["claude_folder_key"]["disabledMcpServers"],
        real["projects"][folder.to_string_lossy().as_ref()]["disabledMcpServers"]
    );
    let e = s.get_json(&format!("{base}/edit")).await;
    assert!(e["blocked"].is_null(), "{e}");
    s.stop().await;
}
