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
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "1000");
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
    std::env::set_var("MUSTER_TEST_UNREAPED_WAIT_FAILS", "1");
    let r = s
        .post(
            &format!("/api/v1/sessions/{id}/context/apply"),
            json!({"append_prompt": "x"}),
        )
        .await;
    let st = r.status().as_u16();
    let v: Value = r.json().await.unwrap_or_default();
    std::env::remove_var("MUSTER_TEST_UNREAPED_WAIT_FAILS");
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
    let path = format!("/api/v1/sessions/{id}/close");
    let closed = s.post(&path, json!({})).await;
    let retried = s.post(&path, json!({})).await;
    let repo = s.repo();
    let persisted = std::fs::read_dir(repo.join(".git"))
        .unwrap()
        .flatten()
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("muster-unconfirmed-group-")
        });
    let while_alive = muster_core::snapshot::undo(&repo, &id, "1", false);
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
    assert!(
        persisted,
        "new Muster processes must see the unconfirmed group"
    );
    assert_eq!(closed.status().as_u16(), 409);
    assert_eq!(retried.status().as_u16(), 409);
    assert!(while_alive
        .unwrap_err()
        .to_string()
        .contains("a turn or undo is running"));
    let terminal =
        muster_core::record::read_jsonl(&muster_core::record::launches_path(s.home.path()))
            .into_iter()
            .find(|row| row["session"] == id && row["phase"] == "end")
            .unwrap();
    assert!(terminal["exit"]["close_error"]
        .as_str()
        .unwrap()
        .contains("could not be confirmed"));
    // A failed close remains visible while independent group observation can lift the lease.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match muster_core::snapshot::undo(&repo, &id, "1", false) {
                Ok(_) => break,
                Err(e) if e.to_string().contains("a turn or undo is running") => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => panic!("undo after group exit failed: {e:#}"),
            }
        }
    })
    .await
    .expect("lease released after the group disappeared");
    s.stop().await;
}
