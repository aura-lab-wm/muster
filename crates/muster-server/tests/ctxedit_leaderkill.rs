//! Astra round 4 NEW 1, end to end: the agent's leader process is killed from outside (only the
//! leader, not its group) while a change waits on it. Its MCP stand-in child does not outlive it,
//! muster recovers the session (killed, restarted on its conversation, verified), and turns go on.
#![cfg(unix)]

mod common;
use common::*;
use serde_json::json;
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

fn alive(pid: i32) -> bool {
    // SAFETY: signal 0 only asks
    unsafe { libc::kill(pid, 0) == 0 }
}

#[tokio::test]
async fn a_killed_leader_takes_its_mcp_child_along_and_the_session_recovers() {
    std::env::set_var("MUSTER_CONTROL_WAIT_MS", "1000");
    std::env::set_var("MUSTER_CONFIRM_WAIT_MS", "5000");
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
    let leader = agent_pid().expect("the fake agent is our child");
    let child: i32 = std::fs::read_to_string(cfg.path().join(".fake-mcp-child.pid"))
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(alive(child));
    // the leader hangs (so the change waits on it), then is killed alone
    assert_eq!(unsafe { libc::kill(leader, libc::SIGSTOP) }, 0);
    let (http, url, cookie, origin) = (
        s.http.clone(),
        s.url(&format!("/api/v1/sessions/{id}/context/apply")),
        s.cookie(),
        s.origin(),
    );
    let apply = tokio::spawn(async move {
        let r = http
            .post(url)
            .header("Cookie", cookie)
            .header("Origin", origin)
            .header("X-Muster", "1")
            .json(&json!({"mcp_off": ["claude.ai Fake Docs"]}))
            .send()
            .await
            .unwrap();
        (r.status().as_u16(), r.text().await.unwrap_or_default())
    });
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(unsafe { libc::kill(leader, libc::SIGKILL) }, 0);
    let (st, body) = apply.await.unwrap();
    assert_eq!(st, 409, "{body}");
    for _ in 0..50 {
        if !alive(child) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        !alive(child),
        "the MCP stand-in {child} outlived its leader"
    );
    let e = s
        .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
        .await;
    assert_eq!(e["gate"], "confirming", "recovered: {e}");
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "two"}),
    )
    .await;
    let mut d = json!(null);
    for _ in 0..100 {
        d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
        if d["status"] == "idle" && d["turns"].as_array().map_or(0, |t| t.len()) == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        d["turns"].as_array().map_or(0, |t| t.len()),
        2,
        "{}",
        d["status"]
    );
    let e = s
        .get_json(&format!("/api/v1/sessions/{id}/context/edit"))
        .await;
    assert_eq!(e["gate"], "ready", "{e}");
    // every stand-in started (the first and the restarted agent's) is gone at the end
    s.stop().await;
    for l in std::fs::read_to_string(cfg.path().join(".fake-mcp-child.pid"))
        .unwrap()
        .lines()
    {
        let p: i32 = l.parse().unwrap();
        for _ in 0..50 {
            if !alive(p) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!alive(p), "stand-in {p} left running");
    }
}
