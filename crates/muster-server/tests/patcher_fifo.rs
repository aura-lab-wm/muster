//! agent-patcher's path (`MUSTER_AGENT_PATCHER`, set once for this test process) names a FIFO
//! nobody writes to. The start-up inventory read must not wait on it, or every request that waits
//! for that read (its single-flight lock) would wait for ever.

#![cfg(unix)]

mod common;
use common::*;
use muster_core::registry::Registry;
use std::time::Duration;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fifo_for_agent_patcher_does_not_hang_the_first_requests() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("agent-patcher");
    let ok = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(ok.success());
    std::env::set_var("MUSTER_AGENT_PATCHER", &fifo);
    let s = Srv::with(&[], |c| {
        c.registry = Some(Registry::from_manifests(Vec::new()));
        c.warm = true;
    })
    .await;
    let answered = tokio::time::timeout(Duration::from_secs(10), async {
        (
            s.get_json("/api/v1/agents").await,
            s.get_json("/api/v1/doctor").await,
        )
    })
    .await;
    let Ok((agents, doctor)) = answered else {
        // let the stuck reader go (writers open the FIFO while it is there), then fail
        let p = fifo.clone();
        std::thread::spawn(
            move || {
                while std::fs::OpenOptions::new().write(true).open(&p).is_ok() {}
            },
        );
        panic!("the first /agents and /doctor waited on the FIFO");
    };
    assert_eq!(agents, serde_json::json!([]));
    assert!(
        doctor["agent_patcher"]["error"].is_string(),
        "{}",
        doctor["agent_patcher"]
    );
    s.stop().await;
}
