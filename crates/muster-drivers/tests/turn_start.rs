//! The time from a session's start, and from a prompt, to what the agent first says: what muster
//! itself must not make the agent wait for.

use muster_core::record;
use muster_core::registry::Registry;
use muster_core::routes::Gateway;
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// A stand-in executable that answers `--version` after `delay` seconds (and does the same when
/// it is started as the agent).
#[cfg(unix)]
fn fake_bin(dir: &Path, name: &str, delay: u32) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(
        &p,
        format!("#!/bin/sh\nsleep {delay}\necho \"fake 1.2.3\"\n"),
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[cfg(windows)]
fn fake_bin(dir: &Path, name: &str, delay: u32) -> PathBuf {
    let p = dir.join(format!("{name}.cmd"));
    let wait = if delay > 0 {
        format!("ping -n {} 127.0.0.1 >nul\r\n", delay + 1)
    } else {
        String::new()
    };
    std::fs::write(&p, format!("@echo off\r\n{wait}echo fake 1.2.3\r\n")).unwrap();
    p
}

fn registry_with(dir: &Path, agent: &str, delay: u32) -> (Registry, PathBuf) {
    let bin = fake_bin(dir, agent, delay);
    let mut reg = Registry::builtin().unwrap();
    let m = reg.agents.iter_mut().find(|m| m.name == agent).unwrap();
    m.binary.candidates = vec![bin.to_string_lossy().into_owned()];
    (reg, bin)
}

fn opts(agent: &str, route: Option<&str>, cwd: &Path) -> PlanOpts {
    PlanOpts {
        agent: agent.into(),
        route: route.map(str::to_string),
        cwd: cwd.to_path_buf(),
        catalogue: Some(vec![]),
        ..PlanOpts::default()
    }
}

/// Neither planning a start nor the start itself waits for the agent's `--version` (it ran first,
/// before the spawn); the session's launch rows still record the version, read next to the start.
#[tokio::test]
async fn planning_does_not_wait_for_the_version_and_the_launch_row_still_has_it() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let (reg, _) = registry_with(d.path(), "claude", 2);
    let t = Instant::now();
    let p = plan(
        &reg,
        &opts("claude", Some("haiku-5.5"), d.path()),
        Gateway::default,
    )
    .unwrap();
    let planned_in = t.elapsed();
    assert!(
        planned_in < Duration::from_millis(1500),
        "planning waited {planned_in:?} for the version"
    );
    let (tx, mut rx) = mpsc::channel(1024);
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let t = Instant::now();
    let s = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .unwrap();
    let opened_in = t.elapsed();
    assert!(
        opened_in < Duration::from_millis(1500),
        "the start waited {opened_in:?} for the version"
    );
    let _ = s.close().await;
    let _ = drain.await;
    let rows = record::read_jsonl(&record::launches_path(home.path()));
    assert!(!rows.is_empty());
    for r in &rows {
        assert_eq!(r["version"], "1.2.3", "{r}");
    }
}
