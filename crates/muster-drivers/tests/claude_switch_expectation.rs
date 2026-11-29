//! After a confirmed switch, every Claude turn must run the model the switch asked for. Claude
//! names each turn's model in that turn's `system/init`; one that is not the switched-to model
//! (the id Claude confirmed, or what the asked alias resolves to) ends the session with a plain
//! error, and nothing more is sent. A confirmation that names no model keeps that expectation.
//! The fixture plays claude with the strings it really reports (`--model haiku` runs
//! `claude-haiku-5-5`, `set_model sonnet` is confirmed as `claude-sonnet-5-5`).

use muster_core::event::*;
use muster_core::registry::Registry;
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts, SwitchTo};
use serde_json::Value;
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

fn users(log: &Path) -> usize {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["type"] == "user")
        .count()
}

async fn until<F: Fn(&Body) -> bool>(rx: &mut mpsc::Receiver<Event>, f: F) -> Vec<Body> {
    let mut seen = vec![];
    loop {
        let e = tokio::time::timeout(Duration::from_secs(20), rx.recv())
            .await
            .expect("timed out")
            .expect("stream ended");
        let stop = f(&e.body);
        seen.push(e.body);
        if stop {
            return seen;
        }
    }
}

fn turn_or_exit(b: &Body) -> bool {
    matches!(b, Body::TurnEnd { .. } | Body::Exited { .. })
}

/// A Claude session on `haiku-5.5` (claude runs `claude-haiku-5-5`), one turn, then a confirmed
/// switch to `sonnet`.
async fn switched(mode: &str) -> (Session, mpsc::Receiver<Event>, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("log");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/agent_claude.py");
    let o = PlanOpts {
        agent: "claude".into(),
        route: Some("haiku-5.5".into()),
        cwd: d.path().to_path_buf(),
        argv_override: Some(vec![
            python().into(),
            script.to_string_lossy().into_owned(),
            mode.into(),
            log.to_string_lossy().into_owned(),
            "claude-haiku-5-5".into(),
        ]),
        ..PlanOpts::default()
    };
    let p = plan(
        &Registry::builtin().unwrap(),
        &o,
        muster_core::routes::Gateway::default,
    )
    .unwrap();
    let (tx, mut rx) = mpsc::channel(4096);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: d.path().join("home"),
            snapshots: false,
        },
        tx,
    )
    .await
    .unwrap();
    s.prompt("one").await.unwrap();
    let seen = until(&mut rx, turn_or_exit).await;
    assert!(
        matches!(seen.last(), Some(Body::TurnEnd { .. })),
        "{mode}: {seen:?}"
    );
    let to = SwitchTo {
        route: "sonnet".into(),
        billing: "plan".into(),
        expected_model: Some("sonnet".into()),
    };
    s.switch_model("sonnet".into(), to)
        .await
        .unwrap_or_else(|e| panic!("{mode}: the switch was refused: {e:#}"));
    (s, rx, d)
}

/// The turn after the switch runs another model: the session ends with an error, the turn never
/// finishes on it, and a later prompt is refused (nothing more reaches claude).
async fn ends_after_the_switch(mode: &str) {
    let (mut s, mut rx, d) = switched(mode).await;
    s.prompt("two").await.unwrap();
    let seen = until(&mut rx, turn_or_exit).await;
    assert!(
        matches!(seen.last(), Some(Body::Exited { .. })),
        "{mode}: the session went on: {seen:?}"
    );
    let errors: Vec<&String> = seen
        .iter()
        .filter_map(|b| match b {
            Body::Error { message, .. } => Some(message),
            _ => None,
        })
        .collect();
    assert!(
        errors.iter().any(|m| m.contains("claude-haiku-5-5")
            && m.contains("sonnet")
            && m.contains("stopped")),
        "{mode}: {errors:?}"
    );
    assert!(
        !seen.iter().any(|b| matches!(b, Body::Chunk { .. })),
        "{mode}: the turn on the wrong model reached the consumer: {seen:?}"
    );
    assert!(
        s.prompt("three").await.is_err(),
        "{mode}: the ended session took a prompt"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        users(&d.path().join("log")),
        2,
        "{mode}: a later prompt reached claude"
    );
    let _ = s.close().await;
}

#[tokio::test]
async fn a_turn_after_a_switch_that_runs_another_model_ends_the_session() {
    ends_after_the_switch("realstay").await;
}

#[tokio::test]
async fn a_confirmation_without_a_model_keeps_the_expectation() {
    ends_after_the_switch("realquietstay").await;
}

/// The switched-to model, named by its resolved id, keeps the session going for every turn.
#[tokio::test]
async fn turns_on_the_switched_to_model_go_on() {
    for mode in ["real", "realquiet"] {
        let (mut s, mut rx, _d) = switched(mode).await;
        for t in ["two", "three"] {
            s.prompt(t).await.unwrap();
            let seen = until(&mut rx, turn_or_exit).await;
            assert!(
                matches!(seen.last(), Some(Body::TurnEnd { .. })),
                "{mode} {t}: {seen:?}"
            );
            assert!(
                !seen.iter().any(|b| matches!(b, Body::Error { .. })),
                "{mode} {t}: {seen:?}"
            );
        }
        s.close().await.unwrap();
    }
}

/// A Claude session on `haiku-5.5` after one turn, played in `mode` where claude resolves any
/// `set_model` to `resolved`; then a switch to the concrete `claude-sonnet-5`.
async fn switched_to_sonnet_5(
    mode: &str,
    resolved: &str,
) -> (
    Session,
    mpsc::Receiver<Event>,
    tempfile::TempDir,
    Result<Option<String>, anyhow::Error>,
) {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("log");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/agent_claude.py");
    let o = PlanOpts {
        agent: "claude".into(),
        route: Some("haiku-5.5".into()),
        cwd: d.path().to_path_buf(),
        argv_override: Some(vec![
            python().into(),
            script.to_string_lossy().into_owned(),
            mode.into(),
            log.to_string_lossy().into_owned(),
            "claude-haiku-5-5".into(),
            resolved.into(),
        ]),
        ..PlanOpts::default()
    };
    let p = plan(
        &Registry::builtin().unwrap(),
        &o,
        muster_core::routes::Gateway::default,
    )
    .unwrap();
    let (tx, mut rx) = mpsc::channel(4096);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: d.path().join("home"),
            snapshots: false,
        },
        tx,
    )
    .await
    .unwrap();
    s.prompt("one").await.unwrap();
    let seen = until(&mut rx, turn_or_exit).await;
    assert!(
        matches!(seen.last(), Some(Body::TurnEnd { .. })),
        "{mode}: {seen:?}"
    );
    let to = SwitchTo {
        route: "claude-sonnet-5".into(),
        billing: "plan".into(),
        expected_model: Some("claude-sonnet-5".into()),
    };
    let r = s.switch_model("claude-sonnet-5".into(), to).await;
    (s, rx, d, r)
}

/// A switch to a concrete model that claude confirms as another version of the same family is
/// not the model asked for: the switch fails, the session ends, and nothing more is sent.
#[tokio::test]
async fn a_switch_confirmed_as_another_version_ends_the_session() {
    for other in ["claude-sonnet-5-5", "claude-sonnet-4-6"] {
        let (mut s, mut rx, d, r) = switched_to_sonnet_5("realver", other).await;
        let e = format!("{:#}", r.expect_err(other));
        assert!(
            e.contains(other) && e.contains("claude-sonnet-5") && e.contains("ended"),
            "{other}: {e}"
        );
        let seen = until(&mut rx, |b| matches!(b, Body::Exited { .. })).await;
        assert!(
            !seen.iter().any(
                |b| matches!(b, Body::Notice { message, .. } if message.contains("model switched"))
            ),
            "{other}: {seen:?}"
        );
        assert!(
            s.prompt("two").await.is_err(),
            "{other}: the ended session took a prompt"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(users(&d.path().join("log")), 1, "{other}");
        let _ = s.close().await;
    }
}

/// A switch to a concrete model confirmed without a model name: the next turn running another
/// version of the family ends the session.
#[tokio::test]
async fn a_turn_after_a_quiet_switch_on_another_version_ends_the_session() {
    let (mut s, mut rx, d, r) = switched_to_sonnet_5("realverquiet", "claude-sonnet-5-5").await;
    r.expect("a confirmation naming no model is taken as given");
    s.prompt("two").await.unwrap();
    let seen = until(&mut rx, turn_or_exit).await;
    assert!(
        matches!(seen.last(), Some(Body::Exited { .. })),
        "the session went on: {seen:?}"
    );
    assert!(
        seen.iter().any(|b| matches!(b, Body::Error { message, .. }
            if message.contains("claude-sonnet-5-5") && message.contains("claude-sonnet-5,") && message.contains("stopped"))),
        "{seen:?}"
    );
    assert!(
        !seen.iter().any(|b| matches!(b, Body::Chunk { .. })),
        "{seen:?}"
    );
    assert!(s.prompt("three").await.is_err());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(users(&d.path().join("log")), 2);
    let _ = s.close().await;
}

/// The control: a switch to `claude-sonnet-5` confirmed as `claude-sonnet-5` goes on.
#[tokio::test]
async fn a_switch_confirmed_as_the_same_version_goes_on() {
    for mode in ["realver", "realverquiet"] {
        let (mut s, mut rx, _d, r) = switched_to_sonnet_5(mode, "claude-sonnet-5").await;
        r.unwrap_or_else(|e| panic!("{mode}: {e:#}"));
        for t in ["two", "three"] {
            s.prompt(t).await.unwrap();
            let seen = until(&mut rx, turn_or_exit).await;
            assert!(
                matches!(seen.last(), Some(Body::TurnEnd { .. })),
                "{mode} {t}: {seen:?}"
            );
            assert!(
                !seen.iter().any(|b| matches!(b, Body::Error { .. })),
                "{mode} {t}: {seen:?}"
            );
        }
        s.close().await.unwrap();
    }
}

/// Start on `claude-sonnet-5`, one turn, then switch to the route `haiku-5.5`, which claude is
/// sent as `haiku` (the route's `model_arg`) while the route promises Haiku 5.5.
async fn switched_to_haiku_5_5(
    mode: &str,
    resolved: &str,
) -> (
    Session,
    mpsc::Receiver<Event>,
    tempfile::TempDir,
    Result<Option<String>, anyhow::Error>,
) {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("log");
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/agent_claude.py");
    let o = PlanOpts {
        agent: "claude".into(),
        route: Some("claude-sonnet-5".into()),
        cwd: d.path().to_path_buf(),
        argv_override: Some(vec![
            python().into(),
            script.to_string_lossy().into_owned(),
            mode.into(),
            log.to_string_lossy().into_owned(),
            "claude-sonnet-5".into(),
            resolved.into(),
        ]),
        ..PlanOpts::default()
    };
    let p = plan(
        &Registry::builtin().unwrap(),
        &o,
        muster_core::routes::Gateway::default,
    )
    .unwrap();
    let (tx, mut rx) = mpsc::channel(4096);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: d.path().join("home"),
            snapshots: false,
        },
        tx,
    )
    .await
    .unwrap();
    s.prompt("one").await.unwrap();
    let seen = until(&mut rx, turn_or_exit).await;
    assert!(
        matches!(seen.last(), Some(Body::TurnEnd { .. })),
        "{mode}: {seen:?}"
    );
    let to = SwitchTo {
        route: "haiku-5.5".into(),
        billing: "plan".into(),
        expected_model: Some("haiku-5.5".into()),
    };
    let r = s.switch_model("haiku".into(), to).await;
    (s, rx, d, r)
}

/// A switch to `haiku-5.5` is sent as the alias `haiku`; claude confirming another Haiku version
/// does not meet the route's promise: the switch fails and the session ends.
#[tokio::test]
async fn a_switch_to_haiku_5_5_confirmed_as_another_haiku_version_ends_the_session() {
    let (mut s, mut rx, _d, r) = switched_to_haiku_5_5("realver", "claude-haiku-4-5").await;
    let e = format!("{:#}", r.expect_err("claude-haiku-4-5 is not Haiku 5.5"));
    assert!(e.contains("claude-haiku-4-5") && e.contains("ended"), "{e}");
    let _ = until(&mut rx, |b| matches!(b, Body::Exited { .. })).await;
    assert!(
        s.prompt("two").await.is_err(),
        "the ended session took a prompt"
    );
    let _ = s.close().await;
}

/// The same switch confirmed without a model name: the next turn running another Haiku version
/// ends the session (the route's Haiku 5.5 is what every later turn must run).
#[tokio::test]
async fn a_quiet_switch_to_haiku_5_5_then_a_turn_on_another_haiku_version_ends_the_session() {
    let (mut s, mut rx, _d, r) = switched_to_haiku_5_5("realverquiet", "claude-haiku-4-5").await;
    r.expect("a confirmation naming no model is taken as given");
    s.prompt("two").await.unwrap();
    let seen = until(&mut rx, turn_or_exit).await;
    assert!(
        matches!(seen.last(), Some(Body::Exited { .. })),
        "the session went on: {seen:?}"
    );
    let _ = s.close().await;
}

/// Control: the same switch confirmed as Haiku 5.5 goes on.
#[tokio::test]
async fn a_switch_to_haiku_5_5_confirmed_as_haiku_5_5_goes_on() {
    let (mut s, mut rx, _d, r) = switched_to_haiku_5_5("realver", "claude-haiku-5-5").await;
    assert_eq!(r.unwrap().as_deref(), Some("claude-haiku-5-5"));
    s.prompt("two").await.unwrap();
    let seen = until(&mut rx, turn_or_exit).await;
    assert!(
        matches!(seen.last(), Some(Body::TurnEnd { .. })),
        "{seen:?}"
    );
    let _ = s.close().await;
}
