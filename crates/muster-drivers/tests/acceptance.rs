//! One rejection/identity check at every acceptance point of an ACP session (DSH's already-current
//! model, a post-ready model reply, a metadata-only update), and session-start metadata is masked
//! before it is stored.

use muster_core::catalogue::Offered;
use muster_core::denylist::BANNED_FAMILY;
use muster_core::event::*;
use muster_core::registry::Registry;
use muster_core::routes::{CostPerToken, Gateway, GatewayModel};
use muster_core::transcript;
use muster_drivers::launch::{plan, PlanOpts, Planned};
use muster_drivers::session::{Session, SessionOpts};
use muster_drivers::Command;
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
            upstream: "custom_openai/Q/Q".into(),
        }],
        ..Gateway::default()
    }
}

fn plan_acp(agent: &str, route: &str, mode: &str, dir: &Path, extra: &[&str]) -> Planned {
    let reg = Registry::builtin().unwrap();
    let mut argv = vec![
        python().to_string(),
        fixture("agent_acp.py"),
        mode.to_string(),
        dir.join("log").to_string_lossy().into_owned(),
    ];
    argv.extend(extra.iter().map(|s| s.to_string()));
    let o = PlanOpts {
        agent: agent.into(),
        route: Some(route.into()),
        cwd: dir.to_path_buf(),
        catalogue: Some(
            ["fake-model-1", "fake-model-2"]
                .iter()
                .map(|i| Offered {
                    id: (*i).into(),
                    name: (*i).into(),
                    current: false,
                    endpoint: None,
                })
                .collect(),
        ),
        argv_override: Some(argv),
        ..PlanOpts::default()
    };
    let route = route.to_string();
    plan(&reg, &o, move || gw(&route)).unwrap()
}

async fn open(p: Planned, home: &Path) -> anyhow::Result<(Session, mpsc::Receiver<Event>)> {
    let (tx, rx) = mpsc::channel(1024);
    let s = Session::open(
        p,
        SessionOpts {
            home: home.to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await?;
    Ok((s, rx))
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

fn mentions_ban(text: &str) -> bool {
    muster_core::denylist::is_banned(text)
}

// ---- NEW 3a: DSH's already-current model is checked like every other acceptance ----

#[tokio::test]
async fn dsh_whose_current_model_has_a_banned_display_name_never_becomes_ready() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp(
        "dsh",
        "fake-model-2",
        "cfgbannedname",
        d.path(),
        &["fake-model-2", BANNED_FAMILY],
    );
    let (tx, mut rx) = mpsc::channel(1024);
    let r = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await;
    let e = match r {
        Ok(_) => panic!("a model whose display name is banned became ready"),
        Err(e) => format!("{e:#}"),
    };
    let mut evs = String::new();
    while let Ok(ev) = rx.try_recv() {
        evs.push_str(&serde_json::to_string(&ev).unwrap());
    }
    assert!(e.contains("nothing was sent"), "{e}");
    assert!(!mentions_ban(&format!("{e}{evs}")), "{e}");
}

// ---- NEW 3b: a post-ready model reply is checked ----

#[tokio::test]
async fn a_model_reply_after_ready_that_names_a_banned_display_name_ends_the_session() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp("agy", "default", "selbanned", d.path(), &[BANNED_FAMILY]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    s.send(Command::SetModel {
        model: "fake-model-2".into(),
    })
    .await
    .unwrap();
    let seen = until(&mut rx, |b| matches!(b, Body::Exited { .. })).await;
    assert!(
        seen.iter().any(|b| matches!(b, Body::Error { .. })),
        "{seen:?}"
    );
    assert!(
        !mentions_ban(&serde_json::to_string(&seen).unwrap()),
        "{seen:?}"
    );
    let _ = s.close().await;
}

// ---- NEW 3c: a metadata-only update re-checks the current model ----

#[tokio::test]
async fn a_metadata_only_update_that_bans_the_current_model_ends_the_session() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp("agy", "fake-model-1", "metaban", d.path(), &[BANNED_FAMILY]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    s.prompt("ok").await.unwrap();
    let seen = until(&mut rx, |b| matches!(b, Body::Exited { .. })).await;
    assert!(
        seen.iter().any(|b| matches!(b, Body::Error { .. })),
        "{seen:?}"
    );
    assert!(
        !seen.iter().any(|b| matches!(b, Body::TurnEnd { .. })),
        "the turn must not finish on a model rejected by metadata: {seen:?}"
    );
    assert!(!mentions_ban(&serde_json::to_string(&seen).unwrap()));
    let _ = s.close().await;
}

// ---- a current model accepted earlier is the one a later metadata update revalidates ----

#[tokio::test]
async fn metadata_that_bans_a_model_accepted_after_the_start_ends_the_session() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    // Default: starts on fake-model-1, the prompt reports the allowed fake-model-2 as current,
    // then metadata gives fake-model-2 a name of the denylisted family.
    let p = plan_acp("agy", "default", "metaban2", d.path(), &[BANNED_FAMILY]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    s.prompt("ok").await.unwrap();
    let seen = until(&mut rx, |b| {
        matches!(b, Body::TurnEnd { .. } | Body::Exited { .. })
    })
    .await;
    assert!(
        matches!(seen.last(), Some(Body::Exited { .. })),
        "the session kept running a model the metadata rejects: {seen:?}"
    );
    assert!(
        seen.iter().any(|b| matches!(b, Body::Error { .. })),
        "{seen:?}"
    );
    assert!(!mentions_ban(&serde_json::to_string(&seen).unwrap()));
    let _ = s.close().await;
}

// ---- NEW 5: session-start metadata is masked before it is stored ----

#[tokio::test]
async fn initialize_metadata_credentials_never_reach_the_event_the_info_or_the_transcript() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp("agy", "fake-model-1", "initmeta", d.path(), &[]);
    let session = p.spec.session.clone();
    let (s, mut rx) = open(p, home.path()).await.unwrap();
    let seen = until(&mut rx, |b| matches!(b, Body::SessionStarted { .. })).await;
    let started = seen.last().unwrap();
    assert!(
        !serde_json::to_string(started)
            .unwrap()
            .contains("FAKE-RT-1"),
        "{started:?}"
    );
    assert!(
        !serde_json::to_string(&s.info.capabilities)
            .unwrap()
            .contains("FAKE-RT-1"),
        "{:?}",
        s.info.capabilities
    );
    s.close().await.unwrap();
    let page = transcript::read(home.path(), &session, 0, 1000).unwrap();
    assert!(!page.events.is_empty());
    assert!(!serde_json::to_string(&page.events)
        .unwrap()
        .contains("FAKE-RT-1"));
}

// ---- NEW 2 (driver half): a switch is confirmed with every check a start uses, then re-pins ----

fn to(route: &str) -> muster_drivers::session::SwitchTo {
    muster_drivers::session::SwitchTo {
        route: route.into(),
        billing: "plan".into(),
        expected_model: Some(route.into()),
    }
}

#[tokio::test]
async fn a_confirmed_switch_re_pins_the_session_to_the_new_model() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    // `driftcur` reports fake-model-2 at the start of every prompt: a drift while the session is
    // pinned to fake-model-1, the pinned model once the switch to fake-model-2 is confirmed.
    let p = plan_acp("agy", "fake-model-1", "driftcur", d.path(), &[]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    s.switch_model("fake-model-2".into(), to("fake-model-2"))
        .await
        .unwrap();
    s.prompt("ok").await.unwrap();
    let seen = until(&mut rx, |b| {
        matches!(b, Body::TurnEnd { .. } | Body::Exited { .. })
    })
    .await;
    assert!(
        matches!(seen.last(), Some(Body::TurnEnd { .. })),
        "{seen:?}"
    );
    assert!(seen
        .iter()
        .any(|b| matches!(b, Body::Notice { message, .. } if message.contains("model switched to fake-model-2"))));
    s.close().await.unwrap();
}

#[tokio::test]
async fn a_switch_the_agent_refuses_changes_nothing_and_says_why() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp("agy", "fake-model-1", "setdeny", d.path(), &[]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    let e = s
        .switch_model("fake-model-2".into(), to("fake-model-2"))
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("refused"), "{e:#}");
    // still alive, still on its route
    s.prompt("ok").await.unwrap();
    let seen = until(&mut rx, |b| {
        matches!(b, Body::TurnEnd { .. } | Body::Exited { .. })
    })
    .await;
    assert!(
        matches!(seen.last(), Some(Body::TurnEnd { .. })),
        "{seen:?}"
    );
    assert!(!seen.iter().any(|b| matches!(b, Body::Error { .. })));
    s.close().await.unwrap();
}

#[tokio::test]
async fn a_switch_whose_reply_shows_a_banned_display_name_is_refused_and_ends_the_session() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp(
        "agy",
        "fake-model-1",
        "selbanned",
        d.path(),
        &[BANNED_FAMILY],
    );
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    let e = s
        .switch_model("fake-model-2".into(), to("fake-model-2"))
        .await
        .unwrap_err();
    assert!(format!("{e:#}").contains("not allowed"), "{e:#}");
    assert!(!mentions_ban(&format!("{e:#}")));
    let seen = until(&mut rx, |b| matches!(b, Body::Exited { .. })).await;
    assert!(!mentions_ban(&serde_json::to_string(&seen).unwrap()));
    let _ = s.close().await;
}

#[tokio::test]
async fn a_switch_the_driver_cannot_make_is_refused_before_anything_is_sent() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp("agy", "fake-model-1", "turn", d.path(), &[]);
    let log = d.path().join("log");
    let (mut s, _rx) = open(p, home.path()).await.unwrap();
    for bad in ["not-offered", &format!("{BANNED_FAMILY}-x")] {
        let e = s.switch_model(bad.into(), to(bad)).await.unwrap_err();
        assert!(!mentions_ban(&format!("{e:#}")), "{e:#}");
    }
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(
        !text.contains("session/set_model") && !text.contains("session/set_config_option"),
        "{text}"
    );
    s.close().await.unwrap();
}

// ---- an uncertain switch outcome ends the session; an explicit refusal keeps it ----

fn short_wait() {
    // how long a switch waits for the agent's confirmation (20 s by default)
    std::env::set_var("MUSTER_SWITCH_WAIT_MS", "800");
}

async fn ends_with_a_plain_error(mut s: Session, rx: &mut mpsc::Receiver<Event>) {
    let seen = until(rx, |b| matches!(b, Body::Exited { .. })).await;
    assert!(
        seen.iter().any(|b| matches!(b, Body::Error { .. })),
        "{seen:?}"
    );
    assert!(!mentions_ban(&serde_json::to_string(&seen).unwrap()));
    assert!(
        s.prompt("again").await.is_err(),
        "the ended session took a prompt"
    );
    let _ = s.close().await;
}

#[tokio::test]
async fn a_switch_the_agent_applies_but_confirms_too_late_ends_the_session() {
    short_wait();
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp("agy", "fake-model-1", "setlate", d.path(), &[]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    let e = s
        .switch_model("fake-model-2".into(), to("fake-model-2"))
        .await
        .unwrap_err();
    assert!(!mentions_ban(&format!("{e:#}")), "{e:#}");
    ends_with_a_plain_error(s, &mut rx).await;
}

#[tokio::test]
async fn a_switch_confirmed_with_another_model_ends_the_session() {
    short_wait();
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp("agy", "fake-model-1", "setother", d.path(), &[]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    assert!(s
        .switch_model("fake-model-2".into(), to("fake-model-2"))
        .await
        .is_err());
    ends_with_a_plain_error(s, &mut rx).await;
}

#[tokio::test]
async fn a_switch_confirmed_without_any_model_state_ends_the_session() {
    short_wait();
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp("agy", "fake-model-1", "plaincfgempty", d.path(), &[]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    assert!(s
        .switch_model("fake-model-2".into(), to("fake-model-2"))
        .await
        .is_err());
    ends_with_a_plain_error(s, &mut rx).await;
}

#[tokio::test]
async fn a_switch_answered_with_the_recorded_model_still_current_keeps_the_session() {
    short_wait();
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let p = plan_acp("agy", "fake-model-1", "plaincfgstick", d.path(), &[]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    assert!(s
        .switch_model("fake-model-2".into(), to("fake-model-2"))
        .await
        .is_err());
    s.prompt("ok").await.unwrap();
    let seen = until(&mut rx, |b| {
        matches!(b, Body::TurnEnd { .. } | Body::Exited { .. })
    })
    .await;
    assert!(
        matches!(seen.last(), Some(Body::TurnEnd { .. })),
        "{seen:?}"
    );
    s.close().await.unwrap();
}
