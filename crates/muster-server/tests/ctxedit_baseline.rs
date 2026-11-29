//! Finding 3: a baseline muster could not read is unknown, not "nothing switched off": bringing it
//! back is refused, and says why. Its own binary: it sets `CLAUDE_CONFIG_DIR` for the process.

mod common;
use common::*;
use serde_json::json;

#[tokio::test]
async fn an_unobserved_baseline_is_never_brought_back() {
    let cfg = tempfile::tempdir().unwrap();
    let file = cfg.path().join(".claude.json");
    std::fs::write(&file, "{ not json").unwrap();
    let mut argv = fake("agent_claude.py", "ctx");
    argv.push(String::new());
    let dir = cfg.path().to_string_lossy().into_owned();
    let s = Srv::with(&[("claude", argv)], move |c| {
        c.child_env = vec![("CLAUDE_CONFIG_DIR".into(), dir)];
    })
    .await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "one"}),
    )
    .await;
    ws.until(|m| is_event(m, &id, "turn_end")).await;
    // the config becomes readable after the start (Claude rewrote it)
    std::fs::write(&file, "{}").unwrap();
    let base = format!("/api/v1/sessions/{id}/context");
    let v2 = s
        .post_json(
            &format!("{base}/apply"),
            json!({"mcp_off": ["claude.ai Fake Docs"]}),
        )
        .await;
    assert_eq!(v2["version"]["n"], 2);
    let e = s.get_json(&format!("{base}/edit")).await;
    assert!(e["versions"][0]["claude_folder_key"].is_null(), "{e}");
    let r = s.post(&format!("{base}/restore"), json!({"n": 1})).await;
    assert_eq!(r.status(), 409);
    let body: serde_json::Value = r.json().await.unwrap();
    assert!(
        body["error"]
            .as_str()
            .unwrap_or("")
            .contains("not observed"),
        "{body}"
    );
    s.stop().await;
}
