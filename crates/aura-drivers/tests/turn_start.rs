//! The time from a session's start, and from a prompt, to what the agent first says: what aura
//! itself must not make the agent wait for.

use aura_core::record;
use aura_core::registry::Registry;
use aura_core::routes::{CostPerToken, Gateway, GatewayModel};
use aura_drivers::launch::{plan, PlanOpts};
use aura_drivers::session::{Session, SessionOpts};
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

fn gw(id: &str) -> Gateway {
    Gateway {
        models: vec![GatewayModel {
            id: id.into(),
            group: "NEAR".into(),
            label: format!("NEAR · {id}"),
            ctx: 262144,
            vision: false,
            reasoning: true,
            cost_per_token: CostPerToken {
                input: Some(4e-8),
                out: Some(1.35e-6),
                cache_read: None,
            },
            billing: "metered".into(),
            api_base: "cloud-api.near.ai".into(),
            upstream: "custom_openai/Qwen/Q".into(),
        }],
        ..Gateway::default()
    }
}

/// Claude streams its thinking on its own plan routes (else nothing of a turn shows until its
/// answer starts); a gateway route, whose upstream is not Anthropic's API, is started as before.
#[test]
fn a_claude_plan_route_streams_its_thinking_and_a_gateway_route_does_not() {
    let d = tempfile::tempdir().unwrap();
    let (reg, _) = registry_with(d.path(), "claude", 0);
    let has = |a: &[String]| {
        a.windows(2)
            .any(|w| w == ["--thinking-display", "summarized"])
    };
    for route in ["haiku-5.5", "claude-opus-5-5[1m]", "sonnet"] {
        let p = plan(
            &reg,
            &opts("claude", Some(route), d.path()),
            Gateway::default,
        )
        .unwrap();
        assert!(has(&p.spec.argv), "{route}: {:?}", p.spec.argv);
    }
    let id = "claude-nearai-qwen3.8-27b-abliterated";
    let mut o = opts("claude", Some(id), d.path());
    o.launcher = Some(fake_bin(d.path(), "rocco-agents", 0));
    let p = plan(&reg, &o, || gw(id)).unwrap();
    assert!(!has(&p.spec.argv), "{:?}", p.spec.argv);
    assert!(!p.spec.argv.iter().any(|a| a == "--thinking-display"));
}

/// Planning a start does not wait for the agent's `--version` (it ran first, before the spawn);
/// the session's launch row still records the version, read next to the start.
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
    let _ = s.close().await;
    let _ = drain.await;
    let rows = record::read_jsonl(&record::launches_path(home.path()));
    assert!(!rows.is_empty());
    for r in &rows {
        assert_eq!(r["version"], "1.2.3", "{r}");
    }
}
