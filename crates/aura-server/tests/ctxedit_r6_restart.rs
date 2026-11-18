//! Astra round 6 NEW 2: a graceful restart (a prompt-line edit) whose old agent's end cannot be
//! confirmed (the unreaped wait fails, so its group, with an MCP stand-in still running in it, is
//! not signalled) starts no new agent: the session stops for Reconcile. Its own binary: it sets
//! the hook and counts the fake agents among this process's children.
#![cfg(unix)]

mod common;
use common::*;
use serde_json::{json, Value};
use std::time::Duration;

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

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks
    unsafe { libc::kill(pid, 0) == 0 }
}

#[tokio::test]
async fn an_unconfirmed_end_on_a_graceful_restart_starts_no_second_agent() {
    std::env::set_var("AURA_CONTROL_WAIT_MS", "1000");
    let (s, cfg) = claude_srv("ctxmcpchild").await;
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
    let child: i32 = std::fs::read_to_string(cfg.path().join(".fake-mcp-child.pid"))
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    std::env::set_var("AURA_TEST_UNREAPED_WAIT_FAILS", "1");
    let r = s
        .post(
            &format!("/api/v1/sessions/{id}/context/apply"),
            json!({"append_prompt": "x"}),
        )
        .await;
    let st = r.status().as_u16();
    let v: Value = r.json().await.unwrap_or_default();
    std::env::remove_var("AURA_TEST_UNREAPED_WAIT_FAILS");
    let started = agents();
    let survivor = alive(child);
    let all: Vec<i32> = std::fs::read_to_string(cfg.path().join(".fake-mcp-child.pid"))
        .unwrap()
        .lines()
        .map(|l| l.parse().unwrap())
        .collect();
    eprintln!(
        "stand-ins {:?}, alive {:?}, agents {started}, apply {st}",
        all,
        all.iter().map(|p| alive(*p)).collect::<Vec<_>>()
    );
    let e = s
        .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
        .await;
    // the stand-in this test's fixture started is ended here, by its exact pid
    for p in &all {
        if alive(*p) {
            unsafe { libc::kill(*p, libc::SIGKILL) };
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        survivor,
        "the stand-in was expected to survive (its group was not signalled)"
    );
    assert_eq!(
        started, 0,
        "no new agent next to the surviving descendant: {v}"
    );
    assert_eq!(st, 409, "{v}");
    assert_eq!(e["gate"], "stopped", "{e}");
    assert!(
        e["blocked"]
            .as_str()
            .unwrap_or("")
            .contains("could not be confirmed"),
        "{}",
        e["blocked"]
    );
    s.stop().await;
}
