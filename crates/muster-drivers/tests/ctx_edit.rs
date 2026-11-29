//! Context edits at the driver level, against the fake Claude (tests/fixtures/agent_claude.py):
//! a control request that is answered late or never is an uncertain outcome that frees the slot,
//! and a restarted agent keeps the session's clock. Its own binary: it sets
//! `MUSTER_CONTROL_WAIT_MS` for the whole process.

use muster_core::event::{Body, Event};
use muster_drivers::{AnyDriver, Driver, LaunchSpec};
use serde_json::json;
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc;

fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn wait_env() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| std::env::set_var("MUSTER_CONTROL_WAIT_MS", "600"));
}

async fn claude(mode: &str, dir: &Path, log: &Path) -> (AnyDriver, mpsc::Receiver<Event>) {
    wait_env();
    let argv = vec![
        python().to_string(),
        fixture("agent_claude.py"),
        mode.to_string(),
        log.to_string_lossy().into_owned(),
    ];
    let mut s = LaunchSpec::new("claude", "default", "s-1", dir.to_path_buf(), argv);
    s.grace = Duration::from_millis(500);
    let (tx, rx) = mpsc::channel(1024);
    let mut d = AnyDriver::new(muster_core::manifest::Driver::ClaudeStream, tx);
    d.start(&s).await.unwrap();
    (d, rx)
}

fn toggles(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter(|l| l.contains("mcp_toggle"))
        .count()
}

/// An unanswered request times out as uncertain and frees the slot: the next request is sent
/// (it was refused as "already waiting" before).
#[tokio::test]
async fn a_control_request_never_answered_is_uncertain_and_frees_the_slot() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("agent.log");
    let (mut drv, _rx) = claude("ctxtogglenever", d.path(), &log).await;
    let req = json!({"subtype": "mcp_toggle", "serverName": "plugin:fake:stdio", "enabled": false});
    let e1 = drv.control(req.clone()).await.unwrap_err().to_string();
    assert!(e1.contains("uncertain"), "{e1}");
    let e2 = drv.control(req).await.unwrap_err().to_string();
    assert!(!e2.contains("already waiting"), "{e2}");
    assert!(e2.contains("uncertain"), "{e2}");
    assert_eq!(toggles(&log), 2, "both requests reached the agent");
    drv.close().await.unwrap();
}

/// A late answer to a request given up on never resolves the next request.
#[tokio::test]
async fn a_late_answer_never_resolves_a_later_request() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("agent.log");
    let (mut drv, _rx) = claude("ctxtoggleslow", d.path(), &log).await;
    let req = json!({"subtype": "mcp_toggle", "serverName": "plugin:fake:stdio", "enabled": false});
    let e1 = drv.control(req.clone()).await.unwrap_err().to_string();
    assert!(e1.contains("uncertain"), "{e1}");
    // sent at ~0.6 s; the answer to the first comes at ~1.0 s, its own at ~2.0 s: it times out
    let r2 = drv.control(req).await;
    assert!(
        r2.as_ref()
            .is_err_and(|e| e.to_string().contains("uncertain")),
        "{r2:?}"
    );
    drv.close().await.unwrap();
}

/// A restarted agent's events keep the session's clock: they come after the ones before it.
#[tokio::test]
async fn a_restarted_agent_keeps_the_session_clock() {
    use muster_drivers::launch::{plan, PlanOpts};
    use muster_drivers::session::{Session, SessionOpts};
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let reg = muster_core::registry::Registry::builtin().unwrap();
    let argv = vec![
        python().to_string(),
        fixture("agent_claude.py"),
        "ctx".to_string(),
        String::new(),
    ];
    let p = plan(
        &reg,
        &PlanOpts {
            agent: "claude".into(),
            cwd: d.path().to_path_buf(),
            argv_override: Some(argv),
            ..PlanOpts::default()
        },
        muster_core::routes::Gateway::default,
    )
    .unwrap();
    let (tx, mut rx) = mpsc::channel(4096);
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Event>::new()));
    let s2 = seen.clone();
    let drain = tokio::spawn(async move {
        while let Some(e) = rx.recv().await {
            s2.lock().unwrap().push(e);
        }
    });
    let mut s = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .unwrap();
    let ended = |n: usize| {
        let seen = seen.clone();
        async move {
            for _ in 0..200 {
                if seen
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|e| matches!(e.body, Body::TurnEnd { .. }))
                    .count()
                    >= n
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            panic!("no turn end {n}");
        }
    };
    s.prompt("one").await.unwrap();
    ended(1).await;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    s.restart(vec![]).await.unwrap();
    let before = seen.lock().unwrap().len();
    s.prompt("two").await.unwrap();
    ended(2).await;
    let after: Vec<(u64, String)> = seen.lock().unwrap()[before..]
        .iter()
        .map(|e| (e.t, format!("{:?}", e.body).chars().take(40).collect()))
        .collect();
    assert!(
        after.iter().all(|(t, _)| *t >= 1500),
        "events after the restart run on the session's clock: {after:?}"
    );
    assert!(
        !seen
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(e.body, Body::Exited { .. })),
        "the restarted agent's exit is not the session's"
    );
    s.close().await.unwrap();
    drain.await.unwrap();
}

/// A hard restart kills the agent's process at once and reaps it before the new one starts:
/// nothing the old one still does can land afterwards.
#[cfg(unix)]
#[tokio::test]
async fn a_hard_restart_kills_and_reaps_the_old_agent_first() {
    use muster_drivers::launch::{plan, PlanOpts};
    use muster_drivers::session::{Session, SessionOpts};
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let reg = muster_core::registry::Registry::builtin().unwrap();
    let argv = vec![
        python().to_string(),
        fixture("agent_claude.py"),
        "ctx".to_string(),
        String::new(),
    ];
    let p = plan(
        &reg,
        &PlanOpts {
            agent: "claude".into(),
            cwd: d.path().to_path_buf(),
            argv_override: Some(argv),
            ..PlanOpts::default()
        },
        muster_core::routes::Gateway::default,
    )
    .unwrap();
    let (tx, mut rx) = mpsc::channel(4096);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let mut s = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .unwrap();
    s.prompt("one").await.unwrap();
    for _ in 0..100 {
        if s.agent_session_id().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let old = s.info.pid.unwrap() as i32;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let info = s.restart_how(vec![], true).await.unwrap();
    // the old pid is gone (killed and reaped: not even a zombie)
    let alive = unsafe { libc::kill(old, 0) } == 0;
    assert!(!alive, "the old agent {old} still exists");
    assert_ne!(info.pid, Some(old as u32));
    s.close().await.unwrap();
    drain.await.unwrap();
}
