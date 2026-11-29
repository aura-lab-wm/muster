//! Route planning, the model-mismatch banner, the records and the snapshots, end to end through
//! `Session` with fake agents.

use muster_core::denylist;
use muster_core::event::*;
use muster_core::record;
use muster_core::registry::Registry;
use muster_core::routes::{CostPerToken, Gateway, GatewayModel};
use muster_core::snapshot;
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command as Cmd;
use std::time::Duration;
use tokio::sync::mpsc;

/// The interpreter of the fixture agents: `python3` on Unix, `python` on Windows runners.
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

/// A stand-in executable that answers `--version`.
#[cfg(unix)]
fn fake_bin(dir: &Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, "#!/bin/sh\necho \"fake 1.2.3\"\n").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

/// Windows: a `.cmd` file (the extension is what makes it runnable).
#[cfg(windows)]
fn fake_bin(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(format!("{name}.cmd"));
    std::fs::write(&p, "@echo off\r\necho fake 1.2.3\r\n").unwrap();
    p
}

/// The builtin registry with `agent`'s binary pointed at a fake.
fn registry_with(dir: &Path, agent: &str) -> (Registry, PathBuf) {
    let bin = fake_bin(dir, agent);
    let mut reg = Registry::builtin().unwrap();
    let m = reg.agents.iter_mut().find(|m| m.name == agent).unwrap();
    m.binary.candidates = vec![bin.to_string_lossy().into_owned()];
    (reg, bin)
}

fn gw(id: &str, billing: &str) -> Gateway {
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
            billing: billing.into(),
            api_base: "cloud-api.near.ai".into(),
            upstream: "custom_openai/Qwen/Q".into(),
        }],
        ..Gateway::default()
    }
}

fn opts(agent: &str, route: Option<&str>, cwd: &Path) -> PlanOpts {
    PlanOpts {
        agent: agent.into(),
        route: route.map(str::to_string),
        cwd: cwd.to_path_buf(),
        // hermetic: never the catalogue a real probe saved under ~/.muster
        catalogue: Some(vec![]),
        ..PlanOpts::default()
    }
}

#[test]
fn a_claude_plan_route_gets_model_and_default_permission_mode_but_never_the_bypass_flag() {
    let d = tempfile::tempdir().unwrap();
    let (reg, bin) = registry_with(d.path(), "claude");
    let p = plan(
        &reg,
        &opts("claude", Some("haiku-5.5"), d.path()),
        Gateway::default,
    )
    .unwrap();
    let a = &p.spec.argv;
    assert_eq!(a[0], bin.to_string_lossy());
    assert!(a.windows(2).any(|w| w == ["--model", "haiku"]), "{a:?}");
    assert!(
        a.windows(2).any(|w| w == ["--permission-mode", "default"]),
        "{a:?}"
    );
    assert!(a.contains(&"--permission-prompts".to_string()));
    // without it, `--permission-prompts host` has nobody to ask and Claude denies every prompt itself
    assert!(a
        .windows(2)
        .any(|w| w[0] == "--permission-prompt-tool" && w[1] == "stdio"));
    assert!(!a.iter().any(|x| x.contains("dangerously")));
    assert_eq!(p.expected_model.as_deref(), Some("haiku-5.5"));
    // planning leaves the version to the session's start, which reads it next to the spawn
    assert_eq!(p.version, None);
    assert_eq!(
        (p.billing.as_str(), p.read_version().as_deref()),
        ("subscription", Some("1.2.3"))
    );
    assert!(p.spec.model.is_none());
}

#[test]
fn a_gateway_route_runs_through_the_launcher_with_the_session_id() {
    let d = tempfile::tempdir().unwrap();
    let (reg, bin) = registry_with(d.path(), "qwen");
    let launcher = fake_bin(d.path(), "rocco-agents");
    let id = "claude-nearai-qwen3.8-27b-abliterated";
    let mut o = opts("qwen", Some(id), d.path());
    o.launcher = Some(launcher.clone());
    let p = plan(&reg, &o, || gw(id, "metered")).unwrap();
    let a = &p.spec.argv;
    assert_eq!(
        a[..4],
        [
            launcher.to_string_lossy().to_string(),
            "exec".into(),
            "qwen".into(),
            "--route".into()
        ]
    );
    assert_eq!(a[4], id);
    assert_eq!(a[5], "--session");
    assert_eq!(a[6], p.spec.session);
    assert_eq!(a[7], "--");
    assert_eq!(a[8], bin.to_string_lossy());
    assert_eq!(a[9..], ["--acp".to_string()]);
    assert_eq!(p.billing, "metered");
    assert_eq!(p.expected_model.as_deref(), Some(id));
    // the key is not muster's business: nothing key-like is on the command line or in the spec env
    assert!(p.spec.env.is_empty());
    assert!(!a
        .iter()
        .any(|x| x.to_lowercase().contains("key") || x.contains("GATEWAY_MASTER")));
}

#[test]
fn a_model_the_agent_advertises_that_is_a_gateway_route_launches_as_the_gateway_route() {
    use muster_core::catalogue::Offered;
    let id = "claude-nearai-qwen3.8-27b-abliterated";
    for agent in ["qwen", "grok"] {
        let d = tempfile::tempdir().unwrap();
        let (reg, _) = registry_with(d.path(), agent);
        let launcher = fake_bin(d.path(), "rocco-agents");
        let cat = vec![
            Offered {
                id: id.into(),
                name: id.into(),
                current: false,
                endpoint: None,
            },
            Offered {
                id: "plain-model".into(),
                name: "Plain".into(),
                current: false,
                endpoint: None,
            },
        ];
        let g = gw(id, "metered");
        let listed = muster_core::routes::routes_with_catalogue(
            reg.get(agent).unwrap(),
            &g.models,
            Some(&cat),
        );
        for (route, kind) in [(id, "gateway"), ("plain-model", "plan")] {
            let row = listed.routes.iter().find(|r| r.id == route).unwrap();
            assert_eq!(row.kind, kind, "{agent} {route}: the listing");
            let mut o = opts(agent, Some(route), d.path());
            o.catalogue = Some(cat.clone());
            o.launcher = Some(launcher.clone());
            let p = plan(&reg, &o, || gw(id, "metered")).unwrap();
            // the launch agrees with the listing: billing, launcher and selection
            assert_eq!(p.billing, row.billing, "{agent} {route}: billing");
            let through_launcher = p.spec.argv[1] == "exec";
            assert_eq!(through_launcher, kind == "gateway", "{agent} {route}");
            // every ACP route is selected and verified by the driver, a gateway route included
            assert_eq!(
                p.spec.select_model.as_deref(),
                Some(route),
                "{agent} {route}"
            );
        }
    }
}

/// Codex's models are the ones its app-server listed (its probe sheet's catalogue): a listed
/// model is asked for in the protocol (`thread/start`), never selected the ACP way.
#[test]
fn codex_selects_its_model_in_the_protocol() {
    let d = tempfile::tempdir().unwrap();
    let (reg, _) = registry_with(d.path(), "codex");
    let listed = |ids: &[&str]| {
        ids.iter()
            .map(|i| muster_core::catalogue::Offered {
                id: (*i).into(),
                name: (*i).into(),
                current: false,
                endpoint: None,
            })
            .collect::<Vec<_>>()
    };
    let mut o = opts("codex", Some("gpt-6-astra"), d.path());
    o.catalogue = Some(listed(&["gpt-6.2-astra", "gpt-6-astra"]));
    let p = plan(&reg, &o, Gateway::default).unwrap();
    assert_eq!(p.spec.model.as_deref(), Some("gpt-6-astra"));
    assert_eq!(p.expected_model.as_deref(), Some("gpt-6-astra"));
    assert_eq!(p.billing, "plan");
    assert_eq!(p.spec.select_model, None);
    assert!(!p.spec.verify_default);
    assert_eq!(p.spec.argv[1..], ["app-server".to_string()]);
    // the Default route asks for no model: Codex starts on the one its own config names
    let mut o = opts("codex", Some(muster_core::routes::DEFAULT_ROUTE), d.path());
    o.catalogue = Some(listed(&["gpt-6.2-astra"]));
    let p = plan(&reg, &o, Gateway::default).unwrap();
    assert_eq!(
        (p.spec.model.as_deref(), p.billing.as_str()),
        (None, "plan")
    );
    assert!(!p.spec.verify_default);
    // a model Codex did not list is no route of it
    let mut o = opts("codex", Some("gpt-6-astra"), d.path());
    o.catalogue = Some(listed(&["gpt-6.2-astra"]));
    let e = plan(&reg, &o, Gateway::default).unwrap_err().to_string();
    assert!(e.contains("not a plan route"), "{e}");
}

#[test]
fn bad_routes_agents_and_builds_are_refused_without_naming_a_banned_id() {
    let d = tempfile::tempdir().unwrap();
    let (reg, _) = registry_with(d.path(), "qwen");
    let launcher = fake_bin(d.path(), "rocco-agents");
    let mut o = opts("qwen", Some("not-in-the-catalogue"), d.path());
    o.launcher = Some(launcher.clone());
    let e = plan(&reg, &o, || gw("other", "metered"))
        .unwrap_err()
        .to_string();
    assert!(e.contains("not a plan route"), "{e}");

    let banned = format!("claude-nearai-{}-v4", denylist::BANNED_FAMILY);
    let mut o = opts("qwen", Some(&banned), d.path());
    o.launcher = Some(launcher.clone());
    let e = plan(&reg, &o, || gw(&banned, "metered"))
        .unwrap_err()
        .to_string();
    assert_eq!(e, denylist::BANNED_PLACEHOLDER);

    let e = plan(
        &reg,
        &opts("qwen", Some("x; reboot"), d.path()),
        Gateway::default,
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("not valid"), "{e}");
    let e = plan(&reg, &opts("nope", None, d.path()), Gateway::default)
        .unwrap_err()
        .to_string();
    assert!(e.contains("unknown agent"), "{e}");
    let mut o = opts("qwen", None, d.path());
    o.build = Some("nope".into());
    assert!(plan(&reg, &o, Gateway::default)
        .unwrap_err()
        .to_string()
        .contains("no build"));
    // agy has no gateway routes at all
    let (reg, _) = registry_with(d.path(), "agy");
    let e = plan(&reg, &opts("agy", Some("anything"), d.path()), || {
        gw("anything", "metered")
    })
    .unwrap_err()
    .to_string();
    assert!(e.contains("no route"), "{e}");
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Cmd::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{args:?}");
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

fn planned_fake(
    reg: &Registry,
    agent: &str,
    script: &str,
    mode: &str,
    route: Option<&str>,
    cwd: &Path,
) -> muster_drivers::launch::Planned {
    let mut o = opts(agent, route, cwd);
    o.argv_override = Some(vec![python().into(), fixture(script), mode.into()]);
    plan(reg, &o, Gateway::default).unwrap()
}

async fn drain_turn(rx: &mut mpsc::Receiver<Event>) -> Vec<Event> {
    let mut v = Vec::new();
    loop {
        let e = tokio::time::timeout(Duration::from_secs(20), rx.recv())
            .await
            .expect("timeout")
            .expect("closed");
        let end = matches!(e.body, Body::TurnEnd { .. });
        v.push(e);
        if end {
            // the forwarder may still be queueing the banner that follows SessionStarted; it is
            // always before the TurnEnd, so there is nothing more to wait for
            return v;
        }
    }
}

#[tokio::test]
async fn a_session_records_launch_rows_a_turn_row_and_snapshots() {
    let repo = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);

    let reg = Registry::builtin().unwrap();
    let p = planned_fake(&reg, "grok", "agent_acp.py", "edit", None, repo.path());
    let sid = p.spec.session.clone();
    let (tx, mut rx) = mpsc::channel(1024);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: true,
        },
        tx,
    )
    .await
    .unwrap();
    let turn = s.prompt("hello").await.unwrap();
    assert_eq!(turn, Some(1));
    let evs = drain_turn(&mut rx).await;
    assert!(evs.iter().any(|e| matches!(&e.body, Body::SessionStarted { model_reported: Some(m), .. } if m == "fake-model-1")));
    let exit = s.close().await.unwrap();
    assert_eq!(exit.code, Some(0));

    // launches: a start row and an end row, 0600
    let lp = record::launches_path(home.path());
    #[cfg(unix)]
    assert_eq!(muster_core::fsx::mode_bits(&lp), Some(0o600));
    let rows = record::read_jsonl(&lp);
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (rows[0]["phase"].clone(), rows[1]["phase"].clone()),
        ("start".into(), "end".into())
    );
    let end = &rows[1];
    assert_eq!(end["session"], Value::String(sid.clone()));
    assert_eq!(
        (end["agent"].clone(), end["billing"].clone()),
        ("grok".into(), "default".into())
    );
    assert_eq!(end["agent_session_id"], "fake-session-1");
    assert_eq!(end["exit"]["code"], 0);
    assert!(end["pid"].as_u64().unwrap() > 1 && end["end"].is_string());

    // turns: one muster.turn.v2 row with the model and the tokens
    let tp = record::turns_path(home.path());
    #[cfg(unix)]
    assert_eq!(muster_core::fsx::mode_bits(&tp), Some(0o600));
    let rows = record::read_jsonl(&tp);
    assert_eq!(rows.len(), 1);
    let t = &rows[0];
    assert_eq!(
        (
            t["schema"].clone(),
            t["turn"].clone(),
            t["model_reported"].clone()
        ),
        (record::TURN_SCHEMA.into(), 1.into(), "fake-model-1".into())
    );
    assert_eq!(
        (
            t["input"].clone(),
            t["output"].clone(),
            t["thought"].clone(),
            t["cache_read"].clone()
        ),
        (100.into(), 10.into(), 4.into(), 40.into())
    );
    assert_eq!(
        (
            t["context_used"].clone(),
            t["context_size"].clone(),
            t["est"].clone()
        ),
        (1234.into(), 200000.into(), false.into())
    );
    assert!((t["cost_usd"].as_f64().unwrap() - 0.0123).abs() < 1e-9);
    assert!(
        !std::fs::read_to_string(&tp).unwrap().contains("pong"),
        "no conversation text is stored"
    );

    // snapshots: <turn> before the edit, <turn>-end after it; HEAD never moved
    let refs = snapshot::list(repo.path(), Some(&sid)).unwrap();
    assert_eq!(
        refs.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
        ["1", "1-end"]
    );
    assert_eq!(
        git(repo.path(), &["show", &format!("{}:a.txt", refs[0].tree)]),
        "one"
    );
    assert_eq!(
        git(repo.path(), &["show", &format!("{}:a.txt", refs[1].tree)]),
        "agent edit"
    );
    assert_eq!(git(repo.path(), &["log", "--oneline"]).lines().count(), 1);
    // and undo puts the work tree back
    snapshot::undo(repo.path(), &sid, "1", false).unwrap();
    assert_eq!(
        std::fs::read_to_string(repo.path().join("a.txt")).unwrap(),
        "one\n"
    );
    assert!(!repo.path().join("new.txt").exists());
}

#[tokio::test]
async fn a_route_the_agent_does_not_honour_fails_closed_before_ready_and_a_default_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let reg = Registry::builtin().unwrap();
    // grok-4.7 is a real plan route of grok; the fake agent offers only fake-model-1/2, so the
    // driver cannot select it and the start fails closed instead of running a model nobody chose.
    let p = planned_fake(
        &reg,
        "grok",
        "agent_acp.py",
        "turn",
        Some("grok-4.7"),
        dir.path(),
    );
    assert_eq!(p.spec.select_model.as_deref(), Some("grok-4.7"));
    let (tx, _rx) = mpsc::channel(1024);
    let e = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .err()
    .expect("the start must fail closed");
    assert!(
        format!("{e:#}").contains("could not switch to grok-4.7; nothing was sent"),
        "{e:#}"
    );

    // no route asked for: the agent's live model is read (and allowed), no banner
    let p = planned_fake(&reg, "grok", "agent_acp.py", "turn", None, dir.path());
    let (tx, mut rx) = mpsc::channel(1024);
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
    s.prompt("x").await.unwrap();
    let evs = drain_turn(&mut rx).await;
    assert!(!evs.iter().any(|e| matches!(e.body, Body::Notice { .. })));
    s.close().await.unwrap();
}

#[tokio::test]
async fn a_failed_start_still_tells_the_consumer_and_leaves_no_launch_row() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let reg = Registry::builtin().unwrap();
    let mut o = opts("grok", None, dir.path());
    o.argv_override = Some(vec!["/no/such/agent".into()]);
    let p = plan(&reg, &o, Gateway::default).unwrap();
    let (tx, mut rx) = mpsc::channel(16);
    assert!(Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false
        },
        tx
    )
    .await
    .is_err());
    let e = rx.recv().await.unwrap();
    assert!(matches!(e.body, Body::Error { .. }));
    assert!(!record::launches_path(home.path()).exists());
}

#[tokio::test]
async fn usage_that_trails_the_turn_end_still_lands_in_the_turn_row() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let reg = Registry::builtin().unwrap();
    let p = planned_fake(&reg, "kimi", "agent_acp.py", "late", None, dir.path());
    let (tx, mut rx) = mpsc::channel(1024);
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
    s.prompt("x").await.unwrap();
    drain_turn(&mut rx).await;
    s.close().await.unwrap();
    let rows = record::read_jsonl(&record::turns_path(home.path()));
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (
            rows[0]["context_used"].clone(),
            rows[0]["context_size"].clone()
        ),
        (4321.into(), 99000.into())
    );
    assert_eq!(rows[0]["input"], 100); // from the prompt result, before the late update
}

async fn collect_turns(rx: &mut mpsc::Receiver<Event>, n: usize) -> Vec<Event> {
    let mut v = Vec::new();
    let mut ends = 0;
    while ends < n {
        let e = tokio::time::timeout(Duration::from_secs(20), rx.recv())
            .await
            .expect("timeout")
            .expect("closed");
        ends += usize::from(matches!(e.body, Body::TurnEnd { .. }));
        v.push(e);
    }
    v
}

fn repo_with_a() -> tempfile::TempDir {
    let repo = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);
    repo
}

#[tokio::test]
async fn a_queued_prompt_is_snapshotted_and_metered_when_its_turn_really_starts() {
    let repo = repo_with_a();
    let home = tempfile::tempdir().unwrap();
    let reg = Registry::builtin().unwrap();
    let p = planned_fake(&reg, "grok", "agent_acp.py", "slowedit", None, repo.path());
    let sid = p.spec.session.clone();
    let (tx, mut rx) = mpsc::channel(1024);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: true,
        },
        tx,
    )
    .await
    .unwrap();
    assert_eq!(s.prompt("first").await.unwrap(), Some(1));
    assert_eq!(
        s.prompt("second").await.unwrap(),
        None,
        "queued while turn 1 runs"
    );
    collect_turns(&mut rx, 2).await;
    s.close().await.unwrap();
    let refs = snapshot::list(repo.path(), Some(&sid)).unwrap();
    assert_eq!(
        refs.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
        ["1", "1-end", "2", "2-end"]
    );
    // snapshot 2 holds the FINISHED state of turn 1, not a half-written one
    assert_eq!(
        git(repo.path(), &["show", &format!("{}:a.txt", refs[2].tree)]),
        "turn 1 final"
    );
    assert_eq!(
        git(repo.path(), &["show", &format!("{}:a.txt", refs[1].tree)]),
        "turn 1 final"
    );
    assert_eq!(
        git(repo.path(), &["show", &format!("{}:a.txt", refs[3].tree)]),
        "turn 2 final"
    );
    // each turn keeps its own usage
    let rows = record::read_jsonl(&record::turns_path(home.path()));
    assert_eq!(
        rows.iter()
            .map(|r| r["turn"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(
        rows.iter().all(|r| r["input"] == 100 && r["output"] == 10),
        "{rows:?}"
    );
}

#[tokio::test]
async fn a_steer_that_becomes_a_turn_is_numbered_and_snapshotted_like_a_prompt() {
    let repo = repo_with_a();
    let home = tempfile::tempdir().unwrap();
    let reg = Registry::builtin().unwrap();
    let p = planned_fake(&reg, "grok", "agent_acp.py", "slowedit", None, repo.path());
    let sid = p.spec.session.clone();
    let (tx, mut rx) = mpsc::channel(1024);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: true,
        },
        tx,
    )
    .await
    .unwrap();
    s.prompt("first").await.unwrap();
    s.send(muster_drivers::Command::Steer {
        text: "while busy".into(),
    })
    .await
    .unwrap();
    collect_turns(&mut rx, 2).await;
    // idle now: a steer starts a turn of its own
    s.send(muster_drivers::Command::Steer {
        text: "when idle".into(),
    })
    .await
    .unwrap();
    collect_turns(&mut rx, 1).await;
    s.close().await.unwrap();
    let labels: Vec<_> = snapshot::list(repo.path(), Some(&sid))
        .unwrap()
        .into_iter()
        .map(|r| r.label)
        .collect();
    assert_eq!(labels, ["1", "1-end", "2", "2-end", "3", "3-end"]);
    let rows = record::read_jsonl(&record::turns_path(home.path()));
    assert_eq!(
        rows.iter()
            .map(|r| r["turn"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
}

#[tokio::test]
async fn a_process_that_dies_in_the_handshake_still_leaves_a_launch_row() {
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let reg = Registry::builtin().unwrap();
    let p = planned_fake(&reg, "grok", "agent_acp.py", "deadhs", None, dir.path());
    let sid = p.spec.session.clone();
    let (tx, mut rx) = mpsc::channel(64);
    let e = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .err()
    .expect("handshake must fail");
    assert!(e.to_string().contains("handshake"), "{e}");
    let rows = record::read_jsonl(&record::launches_path(home.path()));
    assert_eq!(rows.len(), 1, "{rows:?}");
    let r = &rows[0];
    assert_eq!(
        (r["phase"].clone(), r["session"].clone(), r["agent"].clone()),
        ("end".into(), Value::String(sid), "grok".into())
    );
    assert!(r["pid"].as_u64().unwrap() > 1 && r["end"].is_string());
    assert_eq!(r["exit"]["code"], 3);
    assert!(r["exit"]["error"].as_str().unwrap().contains("boom"));
    while rx.try_recv().is_ok() {}
}

// ---------------------------------------------------------------- DSH: always an explicit model

/// A DSH plan on `fake-model-2` against the ACP fixture in `mode`; the agent's own default is the
/// banned family (built from the denylist, never typed).
fn dsh_planned(
    mode: &str,
    route: &str,
    log: &Path,
    dir: &Path,
) -> anyhow::Result<muster_drivers::launch::Planned> {
    let reg = Registry::builtin().unwrap();
    let mut o = opts("dsh", Some(route), dir);
    o.argv_override = Some(vec![
        python().into(),
        fixture("agent_acp.py"),
        mode.into(),
        log.to_string_lossy().into_owned(),
        format!("{}-flash", denylist::BANNED_FAMILY),
    ]);
    plan(&reg, &o, || gw(route, "metered"))
}

fn logged(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn methods(log: &Path) -> Vec<String> {
    logged(log)
        .iter()
        .filter_map(|m| m["method"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn dsh_cannot_be_planned_without_a_route() {
    let d = tempfile::tempdir().unwrap();
    let reg = Registry::builtin().unwrap();
    let mut o = opts("dsh", None, d.path());
    o.argv_override = Some(vec![
        python().into(),
        fixture("agent_acp.py"),
        "turn".into(),
    ]);
    let e = plan(&reg, &o, Gateway::default).unwrap_err().to_string();
    assert!(e.contains("starts only on a model you pick"), "{e}");
}

#[test]
fn a_dsh_route_asks_the_driver_to_select_its_model() {
    let d = tempfile::tempdir().unwrap();
    let p = dsh_planned("cfgmodel", "fake-model-2", &d.path().join("l"), d.path()).unwrap();
    assert_eq!(p.spec.model.as_deref(), Some("fake-model-2"));
    assert_eq!(p.expected_model.as_deref(), Some("fake-model-2"));
}

#[tokio::test]
async fn dsh_with_a_banned_default_starts_on_the_route_model_before_any_prompt() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("agent.log");
    let p = dsh_planned("cfgmodel", "fake-model-2", &log, d.path()).unwrap();
    let (tx, mut rx) = mpsc::channel(1024);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .expect("a banned profile default is not a blocker");
    s.prompt("reply with the word ok").await.unwrap();
    let evs = drain_turn(&mut rx).await;
    assert!(evs.iter().any(|e| matches!(&e.body, Body::SessionStarted { model_reported: Some(m), .. } if m == "fake-model-2")));
    let m = methods(&log);
    let sel = m
        .iter()
        .position(|x| x == "session/set_config_option")
        .unwrap();
    let prompt = m.iter().position(|x| x == "session/prompt").unwrap();
    assert!(
        sel < prompt,
        "the model is set before the first prompt: {m:?}"
    );
    let set = logged(&log)
        .into_iter()
        .find(|x| x["method"] == "session/set_config_option")
        .unwrap();
    assert!(set["params"]["value"]
        .as_str()
        .unwrap()
        .contains("fake-model-2"));
    assert!(!denylist::is_banned(&set.to_string()));
    s.close().await.unwrap();
}

async fn open_fails(mode: &str, route: &str) -> (String, Vec<String>) {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("agent.log");
    let p = dsh_planned(mode, route, &log, d.path()).unwrap();
    let (tx, _rx) = mpsc::channel(1024);
    let e = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .err()
    .expect("the start must fail closed");
    (format!("{e:#}"), methods(&log))
}

#[tokio::test]
async fn a_rejected_model_switch_fails_closed_with_no_prompt_sent() {
    let (e, m) = open_fails("cfgdeny", "fake-model-2").await;
    assert!(
        e.contains("could not switch to fake-model-2; nothing was sent"),
        "{e}"
    );
    assert!(!m.contains(&"session/prompt".to_string()), "{m:?}");
    assert!(!denylist::is_banned(&e), "{e}");
}

#[tokio::test]
async fn a_mismatched_model_switch_fails_closed_with_no_prompt_sent() {
    let (e, m) = open_fails("cfgstick", "fake-model-2").await;
    assert!(
        e.contains("could not switch to fake-model-2; nothing was sent"),
        "{e}"
    );
    assert!(!m.contains(&"session/prompt".to_string()), "{m:?}");
}

#[tokio::test]
async fn a_model_the_agent_does_not_offer_fails_closed_with_no_prompt_sent() {
    let (e, m) = open_fails("cfgmodel", "not-offered").await;
    assert!(
        e.contains("could not switch to not-offered; nothing was sent"),
        "{e}"
    );
    assert!(!m.contains(&"session/prompt".to_string()), "{m:?}");
    assert!(
        !m.contains(&"session/set_config_option".to_string()),
        "{m:?}"
    );
}

#[tokio::test]
async fn a_switch_reply_without_model_state_is_not_readiness() {
    for mode in ["cfgempty", "cfgemptylist"] {
        let (e, m) = open_fails(mode, "fake-model-2").await;
        assert!(
            e.contains("could not switch to fake-model-2; nothing was sent"),
            "{mode}: {e}"
        );
        assert!(!m.contains(&"session/prompt".to_string()), "{mode}: {m:?}");
    }
}

#[tokio::test]
async fn another_providers_alias_or_a_long_identity_is_not_the_route() {
    // The agent confirms the right id under another provider, or with a 3-element identity.
    for mode in ["cfgwrongprov", "cfglong"] {
        let (e, m) = open_fails(mode, "fake-model-2").await;
        assert!(
            e.contains("could not switch to fake-model-2; nothing was sent"),
            "{mode}: {e}"
        );
        assert!(!m.contains(&"session/prompt".to_string()), "{mode}: {m:?}");
    }
    // The model is offered only under another provider: no switch is even attempted.
    let (e, m) = open_fails("cfgonlyother", "fake-model-2").await;
    assert!(e.contains("could not switch to fake-model-2"), "{e}");
    assert!(
        !m.contains(&"session/set_config_option".to_string()),
        "{m:?}"
    );
    assert!(!m.contains(&"session/prompt".to_string()), "{m:?}");
}

#[tokio::test]
async fn a_later_set_model_is_refused_unless_it_is_the_pinned_route() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("agent.log");
    let p = dsh_planned("cfgmodel", "fake-model-2", &log, d.path()).unwrap();
    let (tx, mut rx) = mpsc::channel(1024);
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
    let before = methods(&log)
        .iter()
        .filter(|x| *x == "session/set_config_option")
        .count();
    // Another model the agent offers, in the bare and the provider-qualified form.
    for model in [
        "fake-model-3".to_string(),
        r#"["rocco-gateway","fake-model-3"]"#.to_string(),
        r#"["other-provider","fake-model-2"]"#.to_string(),
    ] {
        s.send(muster_drivers::Command::SetModel { model })
            .await
            .ok();
    }
    s.prompt("reply with the word ok").await.unwrap();
    let evs = drain_turn(&mut rx).await;
    let refused = evs
        .iter()
        .filter(|e| matches!(&e.body, Body::Error { message, .. } if message.contains("pinned to its route")))
        .count();
    assert_eq!(refused, 3, "all three refused");
    let after = methods(&log)
        .iter()
        .filter(|x| *x == "session/set_config_option")
        .count();
    assert_eq!(before, after, "no model change reached the agent");
    // Re-asserting the pinned route itself is allowed.
    s.send(muster_drivers::Command::SetModel {
        model: "fake-model-2".into(),
    })
    .await
    .unwrap();
    s.close().await.unwrap();
}

#[test]
fn grok_launches_without_claude_code_mcp_servers_skills_or_hooks() {
    // Grok imports Claude Code's MCP servers, skills and hooks by default: a "say ok" turn
    // carried ~100k prompt tokens and ran the Claude Stop hooks (21.5 s). muster's launches switch
    // those three imports off; the user's own `grok` runs are unchanged.
    let d = tempfile::tempdir().unwrap();
    let reg = Registry::builtin().unwrap();
    let planned = |agent: &str, route: &str| {
        plan(
            &reg,
            &PlanOpts {
                agent: agent.into(),
                route: Some(route.into()),
                cwd: d.path().to_path_buf(),
                catalogue: Some(vec![]),
                argv_override: Some(vec!["true".into()]),
                ..PlanOpts::default()
            },
            Gateway::default,
        )
        .unwrap()
    };
    let env = |p: &muster_drivers::launch::Planned| -> Vec<(String, String)> { p.spec.env.clone() };
    let g = env(&planned("grok", "grok-4.7"));
    for k in [
        "GROK_CLAUDE_MCPS_ENABLED",
        "GROK_CLAUDE_SKILLS_ENABLED",
        "GROK_CLAUDE_HOOKS_ENABLED",
    ] {
        assert!(
            g.iter().any(|(n, v)| n == k && v == "false"),
            "{k} not set to false: {g:?}"
        );
    }
    // Claude Code's own instruction files stay on: the user's standing rules still apply
    assert!(!g
        .iter()
        .any(|(n, _)| n == "GROK_CLAUDE_AGENTS_ENABLED" || n == "GROK_CLAUDE_RULES_ENABLED"));
    // other agents get nothing of it
    let claude_route = reg.get("claude").unwrap().plan_routes[0].id.clone();
    assert!(env(&planned("claude", &claude_route)).is_empty());
    // Codex's routes come from its model list; its Default route always exists
    assert!(env(&planned("codex", muster_core::routes::DEFAULT_ROUTE)).is_empty());
}

#[test]
fn an_agent_whose_config_is_pinned_cannot_carry_a_launch_env() {
    // DSH's launch config is verified exactly before it starts; an environment it does not
    // verify would make that check inspect something other than what runs
    let d = tempfile::tempdir().unwrap();
    let mut agents = Registry::builtin().unwrap().agents;
    let dsh = agents.iter_mut().find(|m| m.name == "dsh").unwrap();
    assert!(dsh.route_required);
    dsh.launch_env
        .insert("NODE_OPTIONS".into(), "--require /tmp/x.js".into());
    let reg = Registry::from_manifests(agents);
    let e = plan(
        &reg,
        &PlanOpts {
            agent: "dsh".into(),
            route: Some("claude-nearai-gw-model".into()),
            cwd: d.path().to_path_buf(),
            argv_override: Some(vec!["true".into()]),
            ..PlanOpts::default()
        },
        Gateway::default,
    )
    .unwrap_err();
    assert!(format!("{e:#}").contains("launch environment"), "{e:#}");
}
