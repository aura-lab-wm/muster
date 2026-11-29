//! Cold paths. The inventory (each agent's `--version`, agent-patcher's status) is read once, as
//! the server starts and before the first request asks for it; requests that arrive while it is
//! being read share that one read; and a restart answers from what the last run saved.
//!
//! The agents are fake: a script per agent that answers `--version` slowly and counts its runs.
//! Their driver is not ACP, so Doctor's "Run the check again" probes none of them. agent-patcher
//! is a fake too (`MUSTER_AGENT_PATCHER`, set once for this test process), so no timing here
//! depends on the real one.

#![cfg(unix)]

mod common;
use common::*;
use muster_core::manifest::Manifest;
use muster_core::registry::Registry;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A fast fake `agent-patcher status` for every server in this process.
fn fake_patcher() {
    use std::os::unix::fs::PermissionsExt;
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let dir = tempfile::tempdir().unwrap().keep();
        let p = dir.join("agent-patcher");
        std::fs::write(&p, "#!/bin/sh\necho 'fake0 stock 1.0'\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("MUSTER_AGENT_PATCHER", &p);
    });
}

/// `n` fake agents in `dir`; each `--version` sleeps `secs`, then logs one run and answers.
fn fakes(dir: &Path, n: usize, secs: &str) -> (Registry, Vec<String>) {
    use std::os::unix::fs::PermissionsExt;
    fake_patcher();
    let mut ms = Vec::new();
    let mut names = Vec::new();
    for i in 0..n {
        let name = format!("fake{i}");
        let bin = dir.join(&name);
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\nif [ \"$1\" = --version ]; then sleep {secs}; echo run >> '{}'; echo 'Fake 1.2.{i}'; fi\n",
                runs_file(dir, &name).display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let text = format!(
            "name=\"{name}\"\ndisplay=\"Fake {i}\"\ndriver=\"codex-app-server\"\nversion_args=[\"--version\"]\nheadless_args=[\"app-server\"]\n[binary]\nname=\"definitely-not-on-path-{name}\"\ncandidates=['{}']\n",
            bin.display()
        );
        ms.push(Manifest::parse(&text).unwrap());
        names.push(name);
    }
    (Registry::from_manifests(ms), names)
}

fn runs_file(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("runs-{name}.log"))
}

fn runs(dir: &Path, name: &str) -> usize {
    std::fs::read_to_string(runs_file(dir, name))
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

async fn timed_json(s: &Srv, p: &str) -> (Duration, Value) {
    let t = Instant::now();
    let v = s.get_json(p).await;
    (t.elapsed(), v)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_screen_runs_each_version_once() {
    // The Start screen asks for agents, doctor and every agent's routes at once. Each of those
    // requests needs the inventory; they must share one read, not start one each.
    let bins = tempfile::tempdir().unwrap();
    let (reg, names) = fakes(bins.path(), 3, "0.4");
    let s = Srv::with(&[], |c| {
        c.registry = Some(reg);
        c.warm = true;
    })
    .await;
    let mut gets = Vec::new();
    for _ in 0..4 {
        gets.push(s.get("/api/v1/agents"));
        gets.push(s.get("/api/v1/doctor"));
    }
    for r in futures_util::future::join_all(gets).await {
        assert!(r.status().is_success(), "{}", r.status());
    }
    for n in &names {
        assert_eq!(runs(bins.path(), n), 1, "{n} --version ran more than once");
    }
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_inventory_is_read_before_the_first_request() {
    let bins = tempfile::tempdir().unwrap();
    let (reg, names) = fakes(bins.path(), 2, "1");
    let s = Srv::with(&[], |c| {
        c.registry = Some(reg);
        c.warm = true;
    })
    .await;
    // nothing asks; the server reads each agent's version by itself as it starts
    let deadline = Instant::now() + Duration::from_secs(15);
    while names.iter().any(|n| runs(bins.path(), n) == 0) {
        assert!(
            Instant::now() < deadline,
            "no --version ran before the first request"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (took, v) = timed_json(&s, "/api/v1/agents").await;
    assert!(
        took < Duration::from_millis(300),
        "the first /agents took {took:?}"
    );
    assert_eq!(v[0]["version"], "1.2.0");
    for n in &names {
        assert_eq!(runs(bins.path(), n), 1, "{n}");
    }
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_restart_answers_agents_from_what_the_last_run_saved() {
    let bins = tempfile::tempdir().unwrap();
    let (reg, _) = fakes(bins.path(), 3, "1");
    let home = tempfile::tempdir().unwrap();
    let h = home.path().to_path_buf();
    let reg2 = reg.clone();
    let first = Srv::with(&[], |c| {
        c.registry = Some(reg);
        c.home = h.clone();
        c.warm = true;
    })
    .await;
    let before = first.get_json("/api/v1/agents").await;
    first.stop().await;

    let second = Srv::with(&[], |c| {
        c.registry = Some(reg2);
        c.home = h.clone();
        c.warm = true;
    })
    .await;
    let (took, after) = timed_json(&second, "/api/v1/agents").await;
    assert!(
        took < Duration::from_millis(300),
        "the first /agents after a restart took {took:?}"
    );
    assert_eq!(after, before, "the saved answer differs from the read one");
    second.stop().await;
}

/// A native agent: `/bin/cat <file>` answers what the test writes in `file`, while the binary
/// (and so everything muster keys a saved answer on) stays the same.
fn native_fake(dir: &Path, version: &str) -> (Registry, PathBuf) {
    fake_patcher();
    let answer = dir.join("answer");
    std::fs::write(&answer, format!("Cat {version}\n")).unwrap();
    let text = format!(
        "name=\"cat0\"\ndisplay=\"Cat\"\ndriver=\"codex-app-server\"\nversion_args=['{}']\nheadless_args=[\"app-server\"]\n[binary]\nname=\"definitely-not-on-path-cat0\"\ncandidates=['/bin/cat']\n",
        answer.display()
    );
    (
        Registry::from_manifests(vec![Manifest::parse(&text).unwrap()]),
        answer,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saved_answer_is_shown_at_once_then_read_again_behind_it() {
    // What the last run saved is served the moment the server starts, and then really asked: a
    // saved version that is wrong (planted, or the binary changed without its size and time
    // showing it) does not stay.
    let bins = tempfile::tempdir().unwrap();
    let (reg, _) = native_fake(bins.path(), "1.2.3");
    let home = tempfile::tempdir().unwrap();
    let h = home.path().to_path_buf();
    let reg2 = reg.clone();
    let first = Srv::with(&[], |c| {
        c.registry = Some(reg);
        c.home = h.clone();
        c.warm = true;
    })
    .await;
    assert_eq!(
        first.get_json("/api/v1/agents").await[0]["version"],
        "1.2.3"
    );
    first.stop().await;
    // a valid answer planted under the binary's own key
    let file = h.join("cache").join("inventory.json");
    let mut saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    saved["versions"]["cat0"]["parsed"] = "9.9.9".into();
    std::fs::write(&file, serde_json::to_string(&saved).unwrap()).unwrap();

    let second = Srv::with(&[], |c| {
        c.registry = Some(reg2);
        c.home = h.clone();
        c.warm = true;
    })
    .await;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let v = second.get_json("/api/v1/agents").await;
        if v[0]["version"] == "1.2.3" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the saved {} was never read again",
            v[0]["version"]
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    second.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn run_the_check_again_asks_every_binary_again() {
    let bins = tempfile::tempdir().unwrap();
    let (reg, answer) = native_fake(bins.path(), "1.2.3");
    let s = Srv::with(&[], |c| {
        c.registry = Some(reg);
        c.warm = true;
    })
    .await;
    assert_eq!(s.get_json("/api/v1/agents").await[0]["version"], "1.2.3");
    // the same binary answers something else now (nothing muster keys on changed)
    std::fs::write(&answer, "Cat 1.2.4\n").unwrap();
    let d = s.get_json("/api/v1/doctor?refresh=true").await;
    assert!(d["agents"][0]["binary_found"] == true, "{}", d["agents"][0]);
    assert_eq!(s.get_json("/api/v1/agents").await[0]["version"], "1.2.4");
    s.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn run_the_check_again_sees_an_agent_installed_after_the_start() {
    let bins = tempfile::tempdir().unwrap();
    let (reg, names) = fakes(bins.path(), 1, "0");
    let bin = bins.path().join(&names[0]);
    let held = bins.path().join("held");
    std::fs::rename(&bin, &held).unwrap(); // not installed yet
    let s = Srv::with(&[], |c| {
        c.registry = Some(reg);
        c.warm = true;
    })
    .await;
    assert_eq!(s.get_json("/api/v1/agents").await[0]["installed"], false);
    std::fs::rename(&held, &bin).unwrap(); // installed now
    let d = s.get_json("/api/v1/doctor?refresh=true").await;
    assert_eq!(d["agents"][0]["binary_found"], true, "{}", d["agents"][0]);
    assert_eq!(s.get_json("/api/v1/agents").await[0]["installed"], true);
    s.stop().await;
}
