//! Astra round 3: ONE failure primitive. Every failure after a change kills and reaps the agent's
//! process generation, cancels its running turn and queued prompts (a notice says why) and stops
//! the session until Reconcile; a version waiting for Claude's init resolves on that init, on the
//! agent's end or on a timeout; recovery needs a complete MCP status; a history that cannot be
//! read is never written over. Its own binary: it sets `MUSTER_CONTROL_WAIT_MS` and
//! `MUSTER_CONFIRM_WAIT_MS` for the process.

mod common;
use common::*;
use serde_json::{json, Value};
use std::time::Duration;

fn env() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "400");
    std::env::set_var("MUSTER_CONFIRM_WAIT_MS", "1500");
}

async fn session(mode: &str) -> (Srv, tempfile::TempDir, String, Ws) {
    env();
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

async fn edit(s: &Srv, id: &str) -> Value {
    s.get_json(&format!("/api/v1/sessions/{id}/context/edit"))
        .await
}

async fn wait_gate(s: &Srv, id: &str, want: &str) -> Value {
    for _ in 0..150 {
        let e = edit(s, id).await;
        if e["gate"] == want {
            return e;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the gate never became {want}: {}", edit(s, id).await);
}

/// The session's status once it settles (the cancelled turn's end travels through the
/// forwarder, after the notice).
async fn settled(s: &Srv, id: &str) -> Value {
    for _ in 0..100 {
        let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
        if d["status"] != "streaming" {
            return d;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    s.get_json(&format!("/api/v1/sessions/{id}")).await
}

#[cfg(unix)]
fn set_mode(p: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// NEW 1: a switch nobody answers, then the recovery cannot even write its record: the agent is
/// killed FIRST, so its late switch never lands, and the session is stopped.
#[cfg(unix)]
#[tokio::test]
async fn a_failure_before_the_recovery_record_still_kills_the_uncertain_agent() {
    if skip_where_modes_do_not_bind(
        "a_failure_before_the_recovery_record_still_kills_the_uncertain_agent",
    ) {
        return;
    }
    let (s, cfg, id, _ws) = session("ctxtogglelate").await;
    let dir = s.home.path().join("sessions").join(&id);
    let base = format!("/api/v1/sessions/{id}/context");
    let s2 = s.http.clone();
    let (url, cookie, origin) = (s.url(&format!("{base}/apply")), s.cookie(), s.origin());
    let apply = tokio::spawn(async move {
        s2.post(url)
            .header("Cookie", cookie)
            .header("Origin", origin)
            .header("X-Muster", "1")
            .json(&json!({"mcp_off": ["claude.ai Fake Docs"]}))
            .send()
            .await
            .unwrap()
            .status()
            .as_u16()
    });
    // the apply's own record is written at once; the recovery's (after the 400 ms switch wait)
    // cannot be
    tokio::time::sleep(Duration::from_millis(200)).await;
    set_mode(&dir, 0o500);
    let st = apply.await.unwrap();
    set_mode(&dir, 0o700);
    assert_eq!(st, 409);
    let e = edit(&s, &id).await;
    assert_eq!(e["gate"], "stopped", "{e}");
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let key = folder_key_in(cfg.path(), &s.repo());
    assert!(
        key.is_null() || key == json!([]),
        "the late switch never landed: {key}"
    );
    s.stop().await;
}

/// NEW 1: the version's commit fails after the confirming prompt started: the running turn is
/// cancelled (a notice says why), nothing runs, and the session is stopped.
#[cfg(unix)]
#[tokio::test]
async fn a_commit_that_fails_during_the_confirming_turn_cancels_it() {
    if skip_where_modes_do_not_bind("a_commit_that_fails_during_the_confirming_turn_cancels_it") {
        return;
    }
    let (s, _cfg, id, mut ws) = session("ctx").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, v) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!((st, v["confirming"].clone()), (200, json!(true)), "{v}");
    let dir = s.home.path().join("sessions").join(&id);
    set_mode(&dir, 0o500);
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    let e = wait_gate(&s, &id, "stopped").await;
    set_mode(&dir, 0o700);
    assert!(
        e["blocked"]
            .as_str()
            .unwrap_or("")
            .contains("versions file"),
        "{e}"
    );
    ws.until(|m| {
        is_event(m, &id, "notice")
            && m["event"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("the running turn cancelled")
    })
    .await;
    let d = settled(&s, &id).await;
    assert_eq!(d["status"], "idle", "nothing runs: {}", d["status"]);
    let (st, v) = post(
        &s,
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "no"}),
    )
    .await;
    assert_eq!(st, 409, "{v}");
    s.stop().await;
}

/// NEW 2: the restarted agent holds the history but names ANOTHER conversation at its init: the
/// version is not committed, the session is stopped (never left "confirming"), and Reconcile is
/// available.
#[tokio::test]
async fn a_wrong_conversation_at_the_init_stops_instead_of_confirming_forever() {
    let (s, _cfg, id, _ws) = session("ctxwrongsid").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, v) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!((st, v["confirming"].clone()), (200, json!(true)), "{v}");
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    let e = wait_gate(&s, &id, "stopped").await;
    assert!(
        e["versions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["n"] != 2),
        "{e}"
    );
    let (st, v) = post(&s, &format!("{base}/reconcile"), json!({})).await;
    assert_eq!(st, 200, "Reconcile works from the stopped state: {v}");
    s.stop().await;
}

/// NEW 2: the restarted agent exits at the first prompt, before any init: stopped.
#[tokio::test]
async fn an_exit_before_the_init_stops() {
    let (s, _cfg, id, _ws) = session("ctxexitbeforeinit").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, _) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!(st, 200);
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    wait_gate(&s, &id, "stopped").await;
    s.stop().await;
}

/// NEW 2: no init comes after the prompt: the wait is bounded, then the session is stopped, and
/// the hanging turn and the prompts queued behind it are cancelled (a notice says so).
#[tokio::test]
async fn a_confirmation_that_never_comes_times_out_and_cancels_the_queue() {
    let (s, _cfg, id, mut ws) = session("ctxhanginit").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, _) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!(st, 200);
    for t in ["two", "three", "four"] {
        s.post_json(&format!("/api/v1/sessions/{id}/prompt"), json!({"text": t}))
            .await;
    }
    let e = wait_gate(&s, &id, "stopped").await;
    assert!(
        e["blocked"]
            .as_str()
            .unwrap_or("")
            .contains("did not confirm"),
        "{e}"
    );
    ws.until(|m| {
        is_event(m, &id, "notice")
            && m["event"]["message"]
                .as_str()
                .unwrap_or("")
                .contains("the running turn and 2 queued prompts cancelled")
    })
    .await;
    let d = settled(&s, &id).await;
    assert_eq!(
        (d["status"].clone(), d["queued"].clone()),
        (json!("idle"), json!(0)),
        "nothing runs or waits"
    );
    let (st, v) = post(&s, &format!("{base}/reconcile"), json!({})).await;
    assert_eq!(st, 200, "Reconcile works from the stopped state: {v}");
    s.stop().await;
}

/// NEW 4: an agent that never answers `mcp_status` is never taken to agree: recovery fails and the
/// session is stopped.
#[tokio::test]
async fn an_incomplete_mcp_status_is_never_agreement() {
    let (s, _cfg, id, _ws) = session("ctxnomcpresume").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, v) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!(st, 409, "{v}");
    assert!(
        v["error"].as_str().unwrap_or("").contains("MCP status"),
        "{v}"
    );
    assert_eq!(edit(&s, &id).await["gate"], "stopped");
    s.stop().await;
}

/// R2 NEW 6: while stopped, a steer is refused too.
#[tokio::test]
async fn a_steer_is_refused_while_stopped() {
    let (s, _cfg, id, _ws) = session("ctxnoresume").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, _) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
    assert_eq!(st, 409);
    let (st, v) = post(
        &s,
        &format!("/api/v1/sessions/{id}/steer"),
        json!({"text": "no"}),
    )
    .await;
    assert_eq!(st, 409, "{v}");
    assert!(
        v["error"].as_str().unwrap_or("").contains("uncertain"),
        "{v}"
    );
    s.stop().await;
}

/// NEW 6: a versions file that cannot be read is never written over (data loss): the apply is
/// refused and the file is untouched.
#[cfg(unix)]
#[tokio::test]
async fn a_history_that_cannot_be_read_is_never_replaced() {
    if skip_where_modes_do_not_bind("a_history_that_cannot_be_read_is_never_replaced") {
        return;
    }
    let (s, _cfg, id, _ws) = session("ctx").await;
    let base = format!("/api/v1/sessions/{id}/context");
    let (st, _) = post(
        &s,
        &format!("{base}/apply"),
        json!({"mcp_off": ["claude.ai Fake Docs"]}),
    )
    .await;
    assert_eq!(st, 200);
    let f = s
        .home
        .path()
        .join("sessions")
        .join(&id)
        .join("context-versions.jsonl");
    let before = std::fs::read(&f).unwrap();
    set_mode(&f, 0o000);
    if std::fs::read(&f).is_ok() {
        // a file mode this process ignores (checked above for folders): nothing to prove here
        set_mode(&f, 0o600);
        s.stop().await;
        return;
    }
    let (st, v) = post(
        &s,
        &format!("{base}/apply"),
        json!({"mcp_off": ["plugin:fake:stdio"]}),
    )
    .await;
    set_mode(&f, 0o600);
    assert_eq!(st, 409, "{v}");
    assert_eq!(std::fs::read(&f).unwrap(), before, "the history is kept");
    s.stop().await;
}

/// R4 NEW 4: a successful `mcp_status` answer that leaves statuses out (servers listed bare, or no
/// servers at all while the breakdown lists their tools) is incomplete: recovery never infers
/// "connected" from tools, it stops.
#[tokio::test]
async fn an_mcp_status_without_statuses_is_never_agreement() {
    for mode in ["ctxstatusbare", "ctxstatusempty"] {
        let (s, _cfg, id, _ws) = session(mode).await;
        let base = format!("/api/v1/sessions/{id}/context");
        let (st, v) = post(&s, &format!("{base}/apply"), json!({"append_prompt": "x"})).await;
        assert_eq!(st, 409, "{mode}: {v}");
        assert!(
            v["error"].as_str().unwrap_or("").contains("MCP status"),
            "{mode}: {v}"
        );
        assert_eq!(edit(&s, &id).await["gate"], "stopped", "{mode}");
        s.stop().await;
    }
}
