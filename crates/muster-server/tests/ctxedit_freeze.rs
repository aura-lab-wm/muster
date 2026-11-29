//! A frozen agent (SIGSTOP: it reads nothing and answers nothing) during an apply: the switch is
//! uncertain, so the agent is killed and reaped, started again on its conversation and verified,
//! within a bounded time. Its own binary: it finds the fake agent among this process's children.
#![cfg(unix)]

mod common;
use common::*;
use serde_json::json;
use std::time::{Duration, Instant};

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
async fn a_frozen_agent_is_killed_restarted_and_verified_in_bounded_time() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "1000");
    std::env::set_var("MUSTER_CONFIRM_WAIT_MS", "5000");
    let (s, cfg) = claude_srv("ctx").await;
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
    let pid = agent_pid().expect("the fake agent is our child");
    assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
    let t = Instant::now();
    let r = tokio::time::timeout(
        Duration::from_secs(90),
        s.post(
            &format!("/api/v1/sessions/{id}/context/apply"),
            json!({"mcp_off": ["claude.ai Fake Docs"]}),
        ),
    )
    .await
    .expect("the apply answers in bounded time");
    let took = t.elapsed();
    let st = r.status().as_u16();
    let v: serde_json::Value = r.json().await.unwrap_or_default();
    eprintln!("apply on a frozen agent: {st} after {took:?}: {v}");
    assert_eq!(st, 409, "{v}");
    // the frozen process is gone (killed and reaped: no such pid, not even a zombie)
    assert_ne!(
        unsafe { libc::kill(pid, 0) },
        0,
        "the frozen agent was killed and reaped"
    );
    let e = s
        .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
        .await;
    assert_eq!(
        e["gate"], "confirming",
        "recovered, waiting for the next init: {e}"
    );
    let key = folder_key_in(cfg.path(), &s.repo());
    assert!(key.is_null() || key == json!([]), "{key}");
    s.stop().await;
}
