//! Astra round 2: recovery is fail-closed. Any uncertainty kills and reaps the agent, starts it
//! again on the last durable version and checks it (every MCP server's status, the folder's key,
//! the conversation it holds), and that version is committed only when Claude's next init names
//! the conversation it resumed. While uncertain no turn runs. Each test has its own config
//! folder. Its own binary: it sets `MUSTER_CONTROL_WAIT_MS` for the process.

mod common;
use common::*;
use serde_json::{json, Value};

fn wait_env() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "400");
}

async fn session(mode: &str) -> (Srv, tempfile::TempDir, String, Ws) {
    wait_env();
    let (s, cfg) = claude_srv(mode).await;
    let mut ws = s.ws().await;
    let _ = ws.next().await;
    let id = s.start_session("claude", "bypass").await;
    prompt_ok(&s, &mut ws, &id, "one").await;
    ws.until(|m| is_event(m, &id, "context_usage")).await;
    (s, cfg, id, ws)
}

async fn prompt_ok(s: &Srv, ws: &mut Ws, id: &str, text: &str) -> Vec<Value> {
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": text}),
    )
    .await;
    ws.until(|m| is_event(m, id, "turn_end")).await
}

async fn post(s: &Srv, p: &str, body: Value) -> (u16, Value) {
    let r = s.post(p, body).await;
    let st = r.status().as_u16();
    (st, r.json().await.unwrap_or(Value::Null))
}

/// Wait (10 s at most) for the edit gate to be `want`.
async fn wait_gate(s: &Srv, id: &str, want: &str) {
    for _ in 0..100 {
        if edit(s, id).await["gate"] == want {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("the gate never became {want}: {}", edit(s, id).await);
}

async fn edit(s: &Srv, id: &str) -> Value {
    s.get_json(&format!("/api/v1/sessions/{id}/context/edit"))
        .await
}

/// NEW 1: a switch answered (and applied) late, after the take-back, must never land: the agent
/// is killed and reaped before anything else, so the folder's key stays the durable version's.
#[tokio::test]
async fn a_late_mutation_never_lands_after_the_recovery() {
    let (s, cfg, id, mut ws) = session("ctxtogglelate").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, v) = post(
        &s,
        &format!("{base}/apply"),
        json!({"mcp_off": ["claude.ai Fake Docs"]}),
    )
    .await;
    assert_eq!(st, 409, "{v}");
    // the late switch would land 1 s after it was sent
    tokio::time::sleep(std::time::Duration::from_millis(1600)).await;
    let key = folder_key_in(cfg.path(), &s.repo());
    assert!(
        key.is_null() || key == json!([]),
        "no late switch landed: {key}"
    );
    // the durable version is back: one turn confirms it, then edits work again
    assert_eq!(edit(&s, &id).await["gate"], "confirming");
    prompt_ok(&s, &mut ws, &id, "two").await;
    wait_gate(&s, &id, "ready").await;
    let e = edit(&s, &id).await;
    assert_eq!(e["gate"], "ready", "{e}");
    assert_eq!(
        e["versions"].as_array().unwrap().last().unwrap()["reason"],
        "recover"
    );
    s.stop().await;
}

/// NEW 4 + 6: while the context is uncertain no prompt runs; Reconcile commits only when the
/// ORIGINAL conversation is proven (the restarted agent holds its history, and its first init
/// names the conversation), and the session then goes on with a real turn on that conversation.
#[tokio::test]
async fn reconcile_brings_the_original_conversation_back_and_turns_go_on() {
    let (s, _cfg, id, mut ws) = session("ctxnoresume2").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let sid0 = s.get_json(&format!("/api/v1/sessions/{id}/events")).await["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == "session_started")
        .unwrap()["agent_session_id"]
        .clone();
    // the restart and its recovery both lose the conversation: stopped
    let (st, v) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(edit(&s, &id).await["gate"], "stopped");
    let (st, v) = post(
        &s,
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "no"}),
    )
    .await;
    assert_eq!(st, 409, "no turn while uncertain: {v}");
    assert!(
        v["error"].as_str().unwrap_or("").contains("uncertain"),
        "{v}"
    );
    // Reconcile: the third start resumes; committed at the next init
    let (st, v) = post(&s, &format!("{base}/reconcile"), json!({})).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["confirming"], true);
    let seen = prompt_ok(&s, &mut ws, &id, "after reconcile").await;
    let started: Vec<Value> = seen
        .iter()
        .filter(|m| is_event(m, &id, "session_started"))
        .map(|m| m["event"]["agent_session_id"].clone())
        .collect();
    assert_eq!(started, vec![sid0.clone()], "the original conversation");
    wait_gate(&s, &id, "ready").await;
    let e = edit(&s, &id).await;
    assert_eq!(e["gate"], "ready", "{e}");
    // and the session goes on
    prompt_ok(&s, &mut ws, &id, "and on").await;
    let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    assert_eq!(d["status"], "idle", "{d}");
    s.stop().await;
}

/// NEW 4: an agent that keeps losing the conversation is never reconciled.
#[tokio::test]
async fn reconcile_never_accepts_a_lost_conversation() {
    let (s, _cfg, id, _ws) = session("ctxnoresume").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, _) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!(st, 409);
    let (st, v) = post(&s, &format!("{base}/reconcile"), json!({})).await;
    assert_eq!(st, 409, "{v}");
    assert_eq!(edit(&s, &id).await["gate"], "stopped");
    s.stop().await;
}

/// NEW 3: what Reconcile commits agrees with the running agent: every server's status and the
/// folder's key (another session changed the shared key meanwhile).
#[tokio::test]
async fn reconcile_commits_only_a_state_the_running_agent_agrees_with() {
    let (s, cfg, id, mut ws) = session("ctxnoresume2").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, _) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!(st, 409);
    // another session switches a server off in the shared folder config
    let file = cfg.path().join(".claude.json");
    let mut c: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap_or("{}".into()))
        .unwrap_or(json!({}));
    c["projects"][claude_folder_key(&s.repo()).as_str()]["disabledMcpServers"] =
        json!(["plugin:fake:stdio"]);
    std::fs::write(&file, c.to_string()).unwrap();
    let (st, v) = post(&s, &format!("{base}/reconcile"), json!({})).await;
    assert_eq!(st, 200, "{v}");
    prompt_ok(&s, &mut ws, &id, "confirm").await;
    wait_gate(&s, &id, "ready").await;
    let e = edit(&s, &id).await;
    let committed = e["versions"].as_array().unwrap().last().unwrap().clone();
    let recorded = committed["claude_folder_key"]["disabledMcpServers"].clone();
    let view = s.get_json(&base).await;
    for sv in view["latest"]["mcp"]["servers"].as_array().unwrap() {
        let off = sv["status"] == "disabled";
        let listed = recorded
            .as_array()
            .is_some_and(|a| a.iter().any(|x| x == &sv["name"]));
        assert_eq!(
            off, listed,
            "{} agrees with the version: {view}",
            sv["name"]
        );
    }
    assert_eq!(folder_key_in(cfg.path(), &s.repo()), recorded);
    s.stop().await;
}

/// NEW 5: an operation record left behind (here a partial one) stops edits and turns, and
/// Reconcile is allowed from it.
#[tokio::test]
async fn a_record_left_behind_is_recoverable() {
    let (s, _cfg, id, mut ws) = session("ctx").await;
    let base = format!("/api/v1/sessions/{id}/context");
    std::fs::write(
        s.home
            .path()
            .join("sessions")
            .join(&id)
            .join("context-op.json"),
        "{\"state\": \"appl",
    )
    .unwrap();
    let (st, v) = post(
        &s,
        &format!("{base}/apply"),
        json!({"mcp_off": ["claude.ai Fake Docs"]}),
    )
    .await;
    assert_eq!(st, 409, "{v}");
    let (st, _) = post(
        &s,
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "no"}),
    )
    .await;
    assert_eq!(st, 409);
    let (st, v) = post(&s, &format!("{base}/reconcile"), json!({})).await;
    assert_eq!(st, 200, "{v}");
    prompt_ok(&s, &mut ws, &id, "confirm").await;
    wait_gate(&s, &id, "ready").await;
    assert_eq!(edit(&s, &id).await["gate"], "ready");
    let (st, v) = post(
        &s,
        &format!("{base}/apply"),
        json!({"mcp_off": ["claude.ai Fake Docs"]}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    s.stop().await;
}
