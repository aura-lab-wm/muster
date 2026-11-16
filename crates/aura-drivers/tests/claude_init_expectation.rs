//! Claude names the model of every turn in that turn's `system/init`, the first turn's included,
//! and only after the first user frame (PROVEN, claude 2.1.325). Every init is checked before it is
//! accepted: against the model the launch route asked for (matched as the start matches a route:
//! the alias or the id claude resolved it to), against the model a confirmed switch asked for, or,
//! with no route, against the model the session's first turn ran. A report of the denylisted
//! family, or of a model the session does not run, ends the session with a plain error: nothing
//! of that turn reaches the consumer, nothing more reaches claude, and later prompts are refused.
//!
//! The fixture's `real` modes are shaped like the installed claude, with the model strings it
//! really reports (`haiku` -> `claude-haiku-5-5`, `sonnet` -> `claude-sonnet-5-5`,
//! `claude-opus-5-5[1m]` -> `claude-opus-5-5`).

use aura_core::denylist::{self, BANNED_FAMILY};
use aura_core::event::*;
use aura_core::registry::Registry;
use aura_drivers::launch::{plan, PlanOpts};
use aura_drivers::session::{Session, SessionOpts, SwitchTo};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;

fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/agent_claude.py")
}

/// What the fixture read from aura, by type.
fn sent(log: &Path, ty: &str) -> usize {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["type"] == ty)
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

fn errors(seen: &[Body]) -> Vec<String> {
    seen.iter()
        .filter_map(|b| match b {
            Body::Error { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

fn warnings(seen: &[Body]) -> Vec<String> {
    seen.iter()
        .filter_map(|b| match b {
            Body::Notice { level, message } if level == "warn" => Some(message.clone()),
            _ => None,
        })
        .collect()
}

struct Run {
    s: Session,
    rx: mpsc::Receiver<Event>,
    log: PathBuf,
    _d: tempfile::TempDir,
}

fn opts(route: Option<&str>, build: Option<&str>, dir: &Path, argv: Vec<String>) -> PlanOpts {
    PlanOpts {
        agent: "claude".into(),
        build: build.map(str::to_string),
        route: route.map(str::to_string),
        cwd: dir.to_path_buf(),
        argv_override: Some(argv),
        ..PlanOpts::default()
    }
}

/// A Claude session on `route` (or no route), played by the fixture in `mode` with `args`.
async fn open(route: Option<&str>, mode: &str, args: &[&str]) -> Run {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("log");
    let mut argv = vec![
        python().to_string(),
        script().to_string_lossy().into_owned(),
        mode.to_string(),
        log.to_string_lossy().into_owned(),
    ];
    argv.extend(args.iter().map(|a| a.to_string()));
    let p = plan(
        &Registry::builtin().unwrap(),
        &opts(route, None, d.path(), argv),
        aura_core::routes::Gateway::default,
    )
    .unwrap();
    let (tx, rx) = mpsc::channel(4096);
    let s = Session::open(
        p,
        SessionOpts {
            home: d.path().join("home"),
            snapshots: false,
        },
        tx,
    )
    .await
    .unwrap();
    Run { s, rx, log, _d: d }
}

/// One prompt; the events up to its turn end or the session's exit.
async fn turn(r: &mut Run, text: &str) -> Vec<Body> {
    r.s.prompt(text).await.unwrap();
    until(&mut r.rx, turn_or_exit).await
}

/// The turn ended the session: an error that contains every one of `names` and says the session
/// was stopped, none of the turn's output, and a later prompt refused with nothing more sent
/// (claude read `users` prompts and `ctl` control requests in all).
async fn ended_by(
    mut r: Run,
    seen: Vec<Body>,
    names: &[&str],
    (users, ctl): (usize, usize),
    why: &str,
) {
    assert!(
        matches!(seen.last(), Some(Body::Exited { .. })),
        "{why}: the session went on: {seen:?}"
    );
    let errs = errors(&seen);
    assert!(
        errs.iter()
            .any(|m| m.contains("stopped") && names.iter().all(|n| m.contains(n))),
        "{why}: no plain error naming {names:?}: {errs:?}"
    );
    assert!(
        !seen
            .iter()
            .any(|b| matches!(b, Body::Chunk { .. } | Body::ToolCall { .. })),
        "{why}: the turn on the wrong model reached the consumer: {seen:?}"
    );
    assert!(
        r.s.prompt("again").await.is_err(),
        "{why}: the ended session took a prompt"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        sent(&r.log, "user"),
        users,
        "{why}: a later prompt reached claude"
    );
    assert_eq!(
        sent(&r.log, "control_request"),
        ctl,
        "{why}: something more reached claude"
    );
    let _ = r.s.close().await;
}

fn sonnet() -> SwitchTo {
    SwitchTo {
        route: "sonnet".into(),
        billing: "plan".into(),
        expected_model: Some("sonnet".into()),
    }
}

/// The first turn of a session runs another model than the route's: the session ends at its init.
#[tokio::test]
async fn the_first_turn_on_another_model_than_the_route_s_ends_the_session() {
    for (route, reported) in [
        ("haiku-5.5", "claude-sonnet-5-5"),
        ("haiku", "claude-opus-5-5"),
        ("claude-opus-5-5[1m]", "claude-haiku-5-5"),
        ("sonnet", "claude-haiku-5-5"),
    ] {
        let mut r = open(Some(route), "real", &[reported]).await;
        let seen = turn(&mut r, "one").await;
        let why = format!("{route} reporting {reported}");
        assert!(
            !seen
                .iter()
                .any(|b| matches!(b, Body::SessionStarted { .. })),
            "{why}: the init was accepted: {seen:?}"
        );
        ended_by(r, seen, &[reported, route], (1, 0), &why).await;
    }
}

/// A switch made before the first prompt is what the first turn must run: claude confirming
/// `sonnet` while the turn still runs the route's model ends the session.
#[tokio::test]
async fn a_switch_before_the_first_prompt_is_enforced_on_the_first_turn() {
    for mode in ["realstay", "realquietstay"] {
        let mut r = open(Some("haiku-5.5"), mode, &["claude-haiku-5-5"]).await;
        r.s.switch_model("sonnet".into(), sonnet())
            .await
            .unwrap_or_else(|e| panic!("{mode}: the switch was refused: {e:#}"));
        let seen = turn(&mut r, "one").await;
        ended_by(r, seen, &["claude-haiku-5-5", "sonnet"], (1, 1), mode).await;
    }
}

/// The denylisted family's id (`claude-<family>-v4`) and a display name (`<Family> V4 Flash`).
fn denylisted() -> (String, String) {
    let mut cap = BANNED_FAMILY.chars();
    let first = cap.next().unwrap().to_uppercase().collect::<String>();
    (
        format!("claude-{BANNED_FAMILY}-v4"),
        format!("{first}{} V4 Flash", cap.as_str()),
    )
}

/// A report of the denylisted family, whatever the route: the session ends at once, nothing of
/// the turn and nothing naming the family reaches the consumer, and nothing more reaches claude.
async fn denylisted_report_ends(mode: &str, args: &[&str]) {
    for route in [None, Some("haiku-5.5")] {
        let mut r = open(route, mode, args).await;
        let seen = turn(&mut r, "one").await;
        let why = format!("{route:?} {mode}");
        assert!(
            !denylist::is_banned(&format!("{seen:?}")),
            "{why}: the family was shown"
        );
        ended_by(r, seen, &[denylist::BANNED_PLACEHOLDER], (1, 0), &why).await;
    }
}

#[tokio::test]
async fn the_denylisted_family_s_id_in_the_first_init_ends_the_session() {
    denylisted_report_ends("real", &[&denylisted().0]).await;
}

#[tokio::test]
async fn the_denylisted_family_s_name_in_the_first_init_ends_the_session() {
    denylisted_report_ends("real", &[&denylisted().1]).await;
}

#[tokio::test]
async fn the_denylisted_family_in_a_message_of_the_turn_ends_the_session() {
    denylisted_report_ends("realmsg", &["claude-haiku-5-5", &denylisted().0]).await;
}

/// Without a switch, a later turn on another model than the session ran (the route's, or with no
/// route the first turn's) ends the session; it is no longer a warning plus a new baseline.
#[tokio::test]
async fn a_later_turn_on_another_model_without_a_switch_ends_the_session() {
    for (route, was) in [(None, "claude-haiku-5-5"), (Some("haiku-5.5"), "haiku-5.5")] {
        let mut r = open(
            route,
            "realflip",
            &["claude-haiku-5-5", "claude-sonnet-5-5"],
        )
        .await;
        let first = turn(&mut r, "one").await;
        assert!(
            matches!(first.last(), Some(Body::TurnEnd { .. })),
            "{route:?}: {first:?}"
        );
        assert!(errors(&first).is_empty(), "{route:?}: {first:?}");
        let seen = turn(&mut r, "two").await;
        ended_by(
            r,
            seen,
            &["claude-sonnet-5-5", was],
            (2, 0),
            &format!("{route:?}"),
        )
        .await;
    }
}

/// The controls: a turn after a switch made before the first prompt runs the switched-to model and
/// goes on, and a session with no route keeps going on the model its first turn ran.
#[tokio::test]
async fn sessions_on_the_model_they_should_run_go_on() {
    for mode in ["real", "realquiet"] {
        let mut r = open(Some("haiku-5.5"), mode, &["claude-haiku-5-5"]).await;
        r.s.switch_model("sonnet".into(), sonnet()).await.unwrap();
        for t in ["one", "two"] {
            let seen = turn(&mut r, t).await;
            assert!(
                matches!(seen.last(), Some(Body::TurnEnd { .. })),
                "{mode} {t}: {seen:?}"
            );
            assert!(errors(&seen).is_empty(), "{mode} {t}: {seen:?}");
        }
        r.s.close().await.unwrap();
    }
    let mut r = open(None, "real", &["claude-opus-5-5"]).await;
    for t in ["one", "two", "three"] {
        let seen = turn(&mut r, t).await;
        assert!(
            matches!(seen.last(), Some(Body::TurnEnd { .. })),
            "{t}: {seen:?}"
        );
        assert!(errors(&seen).is_empty(), "{t}: {seen:?}");
        assert!(warnings(&seen).is_empty(), "{t}: {seen:?}");
    }
    r.s.close().await.unwrap();
}

/// Every shipped Claude plan route, and the model the installed claude (2.1.325) names in
/// `system/init` for its `--model` value:
/// - PROVEN live through `aura run` (2026-11-16): `claude-sonnet-5` -> `claude-sonnet-5`,
///   `claude-opus-4-8` -> `claude-opus-4-8`;
/// - PROVEN in recorded turns: `haiku-5.5` (`--model haiku`, standard build) -> `claude-haiku-5-5`,
///   `claude-opus-5-5[1m]` (max build) -> `claude-opus-5-5`;
/// - PROVEN (2026-11-16): `haiku` -> `claude-haiku-5-5`, `sonnet` -> `claude-sonnet-5-5`.
const SHIPPED: [(&str, &str); 6] = [
    ("claude-opus-5-5[1m]", "claude-opus-5-5"),
    ("claude-opus-4-8", "claude-opus-4-8"),
    ("claude-sonnet-5", "claude-sonnet-5"),
    ("sonnet", "claude-sonnet-5-5"),
    ("haiku", "claude-haiku-5-5"),
    ("haiku-5.5", "claude-haiku-5-5"),
];

/// Each shipped route, on every build, plans its own id as the model every turn must run, and a
/// session on it that claude runs on the model it really reports for it starts and goes on.
#[tokio::test]
async fn every_shipped_claude_plan_route_goes_on_with_the_model_claude_reports_for_it() {
    let reg = Registry::builtin().unwrap();
    let m = reg.get("claude").unwrap();
    let mut ids: Vec<&str> = m.plan_routes.iter().map(|p| p.id.as_str()).collect();
    let mut known: Vec<&str> = SHIPPED.iter().map(|(r, _)| *r).collect();
    ids.sort_unstable();
    known.sort_unstable();
    assert_eq!(
        ids, known,
        "a new Claude plan route needs the model claude reports for it here"
    );
    assert!(m.builds.len() >= 5, "{:?}", m.builds);
    let d = tempfile::tempdir().unwrap();
    for (route, reported) in SHIPPED {
        for b in &m.builds {
            let o = opts(Some(route), Some(&b.name), d.path(), vec!["x".into()]);
            let p = plan(&reg, &o, aura_core::routes::Gateway::default).unwrap();
            assert_eq!(
                p.spec.expect_model.as_deref(),
                Some(route),
                "{route} {}",
                b.name
            );
            assert_eq!(
                p.expected_model.as_deref(),
                Some(route),
                "{route} {}",
                b.name
            );
        }
        let mut r = open(Some(route), "real", &[reported]).await;
        for t in ["one", "two"] {
            let seen = turn(&mut r, t).await;
            let why = format!("{route} {t}");
            assert!(
                matches!(seen.last(), Some(Body::TurnEnd { .. })),
                "{why}: {seen:?}"
            );
            assert!(errors(&seen).is_empty(), "{why}: {seen:?}");
            assert!(warnings(&seen).is_empty(), "{why}: {seen:?}");
            if t == "one" {
                assert!(
                    seen.iter().any(|b| matches!(b, Body::SessionStarted { model_reported: Some(m), .. } if m == reported)),
                    "{why}: {seen:?}"
                );
            }
        }
        r.s.close().await.unwrap();
    }
}
