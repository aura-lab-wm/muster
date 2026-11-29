//! Astra round 6 NEW 1: an old generation's error held in its relay (past its retirement check)
//! never lands after the replacement's confirming init: the replacement is not started until
//! the old relay has finished. Its own binary: it sets the relay hook and finds the fake agent.
#![cfg(unix)]

mod common;
use common::*;
use serde_json::{json, Value};
use std::time::Duration;

fn agent_pid() -> Option<i32> {
    let me = std::process::id().to_string();
    let out = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,command="])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).lines().find_map(|l| {
        let mut it = l.split_whitespace();
        let (pid, ppid) = (it.next()?, it.next()?);
        (ppid == me && l.contains("agent_claude.py")).then(|| pid.parse().ok())?
    })
}

#[tokio::test]
async fn an_old_generation_s_late_error_never_marks_the_replacement() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "1000");
    std::env::set_var("MUSTER_CONFIRM_WAIT_MS", "5000");
    let (s, _cfg) = claude_srv("ctx").await;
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
    // the old agent's death error is held in its relay for 18 s, past its retirement check
    std::env::set_var("MUSTER_TEST_RELAY_ERROR_PAUSE_MS", "18000");
    let leader = agent_pid().expect("the fake agent is our child");
    assert_eq!(unsafe { libc::kill(leader, libc::SIGSTOP) }, 0);
    let (http, url, cookie, origin) = (
        s.http.clone(),
        s.url(&format!("/api/v1/sessions/{id}/context/apply")),
        s.cookie(),
        s.origin(),
    );
    let apply = tokio::spawn(async move {
        http.post(url)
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
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(unsafe { libc::kill(leader, libc::SIGKILL) }, 0);
    assert_eq!(apply.await.unwrap(), 409);
    std::env::remove_var("MUSTER_TEST_RELAY_ERROR_PAUSE_MS");
    // The replacement runs a turn. Read until both the old agent's held death error and that
    // turn's end are out, in whatever order they come: asserting before the held error is
    // released (18 s) would pass even with no barrier.
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    let held = |m: &Value| {
        is_event(m, &id, "error")
            && m["event"]["message"]
                .as_str()
                .is_some_and(|t| t.contains("the agent exited"))
    };
    let ended = |m: &Value| is_event(m, &id, "turn_end");
    let seen = ws.until_all(&[&held, &ended]).await;
    let at = |p: &dyn Fn(&Value) -> bool, what: &str| {
        seen.iter()
            .position(p)
            .unwrap_or_else(|| panic!("no {what} in {seen:?}"))
    };
    let started = |m: &Value| is_event(m, &id, "session_started");
    // the barrier itself: everything the old generation held is out before the new one's first
    // event
    assert!(
        at(&held, "held error") < at(&started, "replacement start"),
        "the old generation's error landed after the replacement started"
    );
    // the replacement's version commits from its init, asynchronously: it can land after the
    // turn's end, so wait for it, then for the session to settle (idle, two turns, gate ready)
    let committed = |m: &Value| is_event(m, &id, "context_version");
    if !seen.iter().any(committed) {
        ws.until(committed).await;
    }
    let (mut d, mut e) = (json!(null), json!(null));
    for _ in 0..100 {
        d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
        e = s
            .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
            .await;
        let turns = d["turns"].as_array().map_or(0, |t| t.len());
        if d["status"] != "streaming" && turns == 2 && e["gate"] == "ready" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(d["turns"].as_array().map_or(0, |t| t.len()), 2, "{d}");
    assert_eq!(e["gate"], "ready", "{e}");
    assert_eq!(
        d["status"], "idle",
        "the replacement is not marked by the old generation's error"
    );
    s.stop().await;
}
