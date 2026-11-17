//! Context edits, the review's findings (Astra, PR #22): an apply is transactional (preflight,
//! rollback, never a change without its version), a restart counts only when the agent resumed
//! its conversation, the key is read where the child keeps its config, the preview never invents
//! a total, the MCP drawer counts the session's calls. Its own binary: it sets
//! `CLAUDE_CONFIG_DIR` for the whole process (the fake Claude, like the real one, keeps its
//! config there), one folder for every test here, each session in its own repo.

mod common;
use common::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static CFG: LazyLock<tempfile::TempDir> = LazyLock::new(|| {
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("CLAUDE_CONFIG_DIR", d.path());
    d
});

fn cfg() -> PathBuf {
    CFG.path().to_path_buf()
}

async fn claude(mode: &str) -> (Srv, String, Ws) {
    let _ = cfg();
    let mut argv = fake("agent_claude.py", mode);
    argv.push(String::new());
    let s = Srv::new(&[("claude", argv)]).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    turn(&s, &mut ws, &id, "one").await;
    ws.until(|m| is_event(m, &id, "context_usage")).await;
    (s, id, ws)
}

async fn turn(s: &Srv, ws: &mut Ws, id: &str, text: &str) {
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": text}),
    )
    .await;
    ws.until(|m| is_event(m, id, "turn_end")).await;
}

fn key(repo: &Path) -> Value {
    let c: Value = serde_json::from_str(
        &std::fs::read_to_string(cfg().join(".claude.json")).unwrap_or_default(),
    )
    .unwrap_or(Value::Null);
    let folder = std::fs::canonicalize(repo).unwrap();
    c["projects"][folder.to_string_lossy().as_ref()]["disabledMcpServers"].clone()
}

fn category(v: &Value, id: &str) -> u64 {
    v["latest"]["categories"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == id)
        .map(|c| c["tokens"].as_u64().unwrap())
        .unwrap()
}

async fn apply(s: &Srv, id: &str, body: Value) -> (u16, Value) {
    let r = s
        .post(&format!("/api/v1/sessions/{id}/context/apply"), body)
        .await;
    let st = r.status().as_u16();
    (st, r.json().await.unwrap_or(Value::Null))
}

/// Finding 4: the key is read from the config the child uses ($CLAUDE_CONFIG_DIR), not from the
/// server's own idea of the home folder.
#[tokio::test]
async fn the_key_is_read_where_the_child_keeps_its_config() {
    let (s, id, _ws) = claude("ctx").await;
    let (st, v) = apply(&s, &id, json!({"mcp_off": ["claude.ai Fake Docs"]})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(key(&s.repo()), json!(["claude.ai Fake Docs"]));
    assert_eq!(
        v["version"]["claude_folder_key"]["disabledMcpServers"],
        json!(["claude.ai Fake Docs"]),
        "{v}"
    );
    let e = s
        .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
        .await;
    assert_eq!(
        e["folder_key"]["disabledMcpServers"],
        json!(["claude.ai Fake Docs"])
    );
    s.stop().await;
}

/// Finding 1: the versions limit is checked before anything is switched.
#[tokio::test]
async fn the_versions_limit_is_checked_before_anything_changes() {
    let (s, id, _ws) = claude("ctx").await;
    let f = s
        .home
        .path()
        .join("sessions")
        .join(&id)
        .join("context-versions.jsonl");
    let rows: String = (1..=aura_core::ctxversion::MAX_VERSIONS)
        .map(|n| format!("{}\n", json!({"n": n, "at_turn": 0, "created_at": "x", "reason": "apply", "changes": {}, "applied_via": "live"})))
        .collect();
    std::fs::write(&f, rows).unwrap();
    let (st, v) = apply(&s, &id, json!({"mcp_off": ["claude.ai Fake Docs"]})).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(key(&s.repo()), Value::Null, "nothing was switched");
    s.stop().await;
}

/// Findings 1 and 5: a restart the agent refuses (it exits at once) is rolled back to the
/// previous flags; no version is written, the conversation goes on as before.
#[tokio::test]
async fn a_restart_the_agent_refuses_is_rolled_back() {
    let (s, id, mut ws) = claude("ctxbadprompt").await;
    let (st, v) = apply(
        &s,
        &id,
        json!({"mcp_off": ["claude.ai Fake Docs"], "append_prompt": "x"}),
    )
    .await;
    assert_eq!(st, 409, "{v}");
    assert!(
        v["error"]
            .as_str()
            .unwrap_or("")
            .contains("nothing changed"),
        "{v}"
    );
    assert_eq!(key(&s.repo()), json!([]), "the MCP switch was taken back");
    let e = s
        .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
        .await;
    assert!(e["blocked"].is_null(), "{e}");
    assert!(
        e["versions"].as_array().unwrap().len() <= 1,
        "no version for a change that is not in force: {e}"
    );
    turn(&s, &mut ws, &id, "two").await;
    let c = s.get_json(&format!("/api/v1/sessions/{id}/context")).await;
    assert_eq!(category(&c, "system_prompt"), 5000);
    assert!(
        category(&c, "messages") >= 2000,
        "the conversation went on: {}",
        category(&c, "messages")
    );
    s.stop().await;
}

/// Finding 5: an agent that starts a new conversation instead of resuming is not a successful
/// restart; edits stop until the state is reconciled.
#[tokio::test]
async fn a_restart_that_loses_the_conversation_blocks_edits() {
    let (s, id, _ws) = claude("ctxnoresume").await;
    let (st, v) = apply(&s, &id, json!({"append_prompt": "x"})).await;
    assert_eq!(st, 409, "{v}");
    let e = s
        .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
        .await;
    assert!(e["blocked"].is_string(), "{e}");
    let (st, v) = apply(&s, &id, json!({"mcp_off": ["claude.ai Fake Docs"]})).await;
    assert_eq!(st, 409, "{v}");
    assert!(
        v["error"].as_str().unwrap_or("").contains("reconcile"),
        "{v}"
    );
    s.stop().await;
}

/// A successful restart keeps the conversation: the history Claude reports after it is the
/// history before it.
#[tokio::test]
async fn a_restart_keeps_the_conversation() {
    let (s, id, _ws) = claude("ctx").await;
    let before = category(
        &s.get_json(&format!("/api/v1/sessions/{id}/context")).await,
        "messages",
    );
    let (st, v) = apply(&s, &id, json!({"append_prompt": "x"})).await;
    assert_eq!(st, 200, "{v}");
    let after = category(
        &s.get_json(&format!("/api/v1/sessions/{id}/context")).await,
        "messages",
    );
    assert_eq!(before, after);
    s.stop().await;
}

/// Finding 9: the preview gives no total when a server comes on (its cost is not known yet),
/// and a server named twice is refused.
#[tokio::test]
async fn the_preview_never_invents_a_total_and_refuses_repeats() {
    let (s, id, _ws) = claude("ctx").await;
    let (st, _) = apply(&s, &id, json!({"mcp_off": ["claude.ai Fake Docs"]})).await;
    assert_eq!(st, 200);
    let p = s
        .post_json(
            &format!("/api/v1/sessions/{id}/context/preview"),
            json!({"mcp_on": ["claude.ai Fake Docs"]}),
        )
        .await;
    assert!(p["total_after"].is_null(), "{p}");
    let r = s
        .post(
            &format!("/api/v1/sessions/{id}/context/preview"),
            json!({"mcp_off": ["plugin:fake:stdio", "plugin:fake:stdio"]}),
        )
        .await;
    assert_eq!(r.status(), 400);
    s.stop().await;
}

/// Finding 10: the MCP drawer counts the session's calls of the server's tools.
#[tokio::test]
async fn the_mcp_drawer_counts_the_session_s_calls() {
    let (s, id, _ws) = claude("ctxmcp").await;
    let m = s
        .get_json(&format!(
            "/api/v1/sessions/{id}/context/item?kind=mcp&name=claude.ai%20Fake%20Docs"
        ))
        .await;
    assert_eq!(m["calls"], 1, "{m}");
    s.stop().await;
}
