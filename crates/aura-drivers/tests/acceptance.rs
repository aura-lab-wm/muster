//! One rejection/identity check at every acceptance point of an ACP session (DSH's already-current
//! model, a post-ready model reply, a metadata-only update), and session-start metadata is masked
//! before it is stored.

use aura_core::catalogue::Offered;
use aura_core::denylist::BANNED_FAMILY;
use aura_core::event::*;
use aura_core::registry::Registry;
use aura_core::routes::{CostPerToken, Gateway, GatewayModel};
use aura_core::transcript;
use aura_drivers::launch::{plan, PlanOpts, Planned};
use aura_drivers::session::{Session, SessionOpts};
use aura_drivers::Command;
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
                })
                .collect(),
        ),
        argv_override: Some(argv),
        ..PlanOpts::default()
    };
    let route = route.to_string();
    plan(&reg, &o, move || gw(&route)).unwrap()
}

async fn open(
    p: Planned,
    home: &Path,
) -> anyhow::Result<(Session, mpsc::Receiver<Event>)> {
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
    aura_core::denylist::is_banned(text)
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
        !serde_json::to_string(started).unwrap().contains("FAKE-RT-1"),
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
