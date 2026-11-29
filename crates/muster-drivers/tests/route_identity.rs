//! The route a session was verified on is the route it keeps: gateway ACP launches are checked
//! against the agent's live metadata, a rejected model stays rejected, selection replies and
//! updates are ingested before they are believed, and error text is masked before it is cut.

use muster_core::catalogue::Offered;
use muster_core::denylist::BANNED_FAMILY;
use muster_core::event::*;
use muster_core::registry::Registry;
use muster_core::routes::{CostPerToken, Gateway, GatewayModel};
use muster_drivers::launch::{plan, PlanOpts, Planned};
use muster_drivers::session::{Session, SessionOpts};
use muster_drivers::Command;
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

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn offered(ids: &[&str]) -> Vec<Offered> {
    ids.iter()
        .map(|i| Offered {
            id: (*i).into(),
            name: (*i).into(),
            current: false,
            endpoint: None,
        })
        .collect()
}

const GW: &str = "claude-nearai-gw-model";

fn gateway() -> Gateway {
    Gateway {
        models: vec![GatewayModel {
            id: GW.into(),
            group: "NEAR".into(),
            label: format!("NEAR · {GW}"),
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

fn plan_with(
    agent: &str,
    route: &str,
    mode: &str,
    log: &Path,
    dir: &Path,
    extra: &[&str],
) -> Planned {
    let reg = Registry::builtin().unwrap();
    let mut argv = vec![
        python().to_string(),
        fixture("agent_acp.py"),
        mode.to_string(),
        log.to_string_lossy().into_owned(),
    ];
    argv.extend(extra.iter().map(|s| s.to_string()));
    let o = PlanOpts {
        agent: agent.into(),
        route: Some(route.into()),
        cwd: dir.to_path_buf(),
        catalogue: Some(offered(&[
            "fake-model-1",
            "fake-model-2",
            "fake-model-1-low",
        ])),
        argv_override: Some(argv),
        ..PlanOpts::default()
    };
    plan(&reg, &o, gateway).unwrap()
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

/// Open and expect the start to be refused: the error text and every event it produced.
async fn refused(p: Planned, log: &Path) -> (String, String) {
    let home = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::channel(1024);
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
    let mut evs = String::new();
    while let Ok(ev) = rx.try_recv() {
        evs.push_str(&serde_json::to_string(&ev).unwrap());
    }
    assert!(!methods(log).contains(&"session/prompt".to_string()));
    (format!("{e:#}"), evs)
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

// ---- NEW 1: gateway ACP launches are verified against live metadata ----

fn gw_start(live_id: &str, name: &str, d: &Path, log: &Path) -> Planned {
    plan_with("grok", GW, "gwalias", log, d, &[live_id, name])
}

#[test]
fn a_gateway_acp_route_is_selected_and_verified_by_the_driver() {
    let d = tempfile::tempdir().unwrap();
    let p = gw_start(GW, "x", d.path(), &d.path().join("l"));
    assert_eq!(p.spec.select_model.as_deref(), Some(GW));
    assert!(!p.spec.verify_default);
}

#[tokio::test]
async fn a_gateway_acp_route_whose_live_display_name_is_banned_never_starts() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let live = format!("rocco/{GW}");
    let p = gw_start(&live, &BANNED_FAMILY.to_uppercase(), d.path(), &log);
    let (e, evs) = refused(p, &log).await;
    assert!(e.contains("nothing was sent"), "{e}");
    assert!(
        !muster_core::denylist::is_banned(&format!("{e}{evs}")),
        "{e}"
    );
}

#[tokio::test]
async fn a_live_model_that_only_shares_a_substring_with_the_gateway_route_is_a_mismatch() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    for live in [
        format!("rocco/{GW}-pro"),
        format!("other/{GW}"),
        "gw-model".into(),
    ] {
        let p = gw_start(&live, "Pro", d.path(), &log);
        let (e, _) = refused(p, &log).await;
        assert!(e.contains("nothing was sent"), "{live}: {e}");
    }
}

#[tokio::test]
async fn a_gateway_acp_route_starts_on_its_exact_or_provider_prefixed_live_id() {
    for live in [GW.to_string(), format!("rocco/{GW}")] {
        let d = tempfile::tempdir().unwrap();
        let home = tempfile::tempdir().unwrap();
        let log = d.path().join("l");
        let p = gw_start(&live, "Gateway model", d.path(), &log);
        let (s, _rx) = open(p, home.path())
            .await
            .unwrap_or_else(|e| panic!("{live}: {e:#}"));
        s.close().await.unwrap();
    }
}

// ---- NEW 3: rejected stays rejected; selection replies are ingested ----

#[tokio::test]
async fn an_innocent_duplicate_does_not_clear_a_banned_display_name() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = plan_with(
        "agy",
        "default",
        "dupname",
        &log,
        d.path(),
        &[BANNED_FAMILY],
    );
    let (e, _) = refused(p, &log).await;
    assert!(e.contains("not allowed"), "{e}");
}

#[tokio::test]
async fn a_selection_reply_that_names_the_model_with_a_banned_display_name_fails_the_start() {
    for mode in ["selbanned", "plaincfgselbanned"] {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("l");
        let p = plan_with(
            "agy",
            "fake-model-2",
            mode,
            &log,
            d.path(),
            &[BANNED_FAMILY],
        );
        let (e, evs) = refused(p, &log).await;
        assert!(e.contains("nothing was sent"), "{mode}: {e}");
        assert!(
            !muster_core::denylist::is_banned(&format!("{e}{evs}")),
            "{mode}"
        );
    }
}

// ---- NEW 2: the verified route identity holds for the whole session ----

#[tokio::test]
async fn set_model_on_a_concrete_plan_session_is_refused_and_nothing_is_sent() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = plan_with("agy", "fake-model-1", "turn", &log, d.path(), &[]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    s.send(Command::SetModel {
        model: "fake-model-2".into(),
    })
    .await
    .unwrap();
    let seen = until(&mut rx, |b| matches!(b, Body::Error { .. })).await;
    assert!(matches!(seen.last(), Some(Body::Error { message, .. }) if message.contains("pinned")));
    let m = methods(&log);
    assert!(
        !m.contains(&"session/set_model".to_string())
            && !m.contains(&"session/set_config_option".to_string()),
        "{m:?}"
    );
    s.close().await.unwrap();
}

async fn drifts(mode: &str, route: &str, extra: &[&str]) -> Vec<Body> {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = plan_with("agy", route, mode, &log, d.path(), extra);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    s.prompt("ok").await.unwrap();
    let seen = until(&mut rx, |b| matches!(b, Body::Exited { .. })).await;
    let _ = s.close().await;
    seen
}

#[tokio::test]
async fn a_model_update_that_names_another_model_ends_the_session_with_an_error() {
    for (mode, route) in [
        ("driftcur", "fake-model-1"),
        ("plaincfgdrift", "fake-model-1"),
    ] {
        let seen = drifts(mode, route, &[]).await;
        assert!(
            seen.iter().any(|b| matches!(b, Body::Error { message, .. } if message.contains("changed the model"))),
            "{mode}: {seen:?}"
        );
        assert!(
            !seen.iter().any(|b| matches!(b, Body::TurnEnd { .. })),
            "{mode}: the turn must not finish on a drifted model"
        );
    }
}

#[tokio::test]
async fn a_default_session_that_moves_to_a_banned_model_is_ended() {
    let seen = drifts("driftbanned", "default", &[BANNED_FAMILY]).await;
    assert!(seen.iter().any(
        |b| matches!(b, Body::Error { message, .. } if message.contains("changed the model"))
    ));
    let all = serde_json::to_string(&seen).unwrap();
    assert!(!muster_core::denylist::is_banned(&all), "{all}");
}

// ---- NEW 6: error text is masked before it is cut ----

#[tokio::test]
async fn a_long_selection_error_is_masked_before_it_is_truncated() {
    for (mode, route) in [
        ("setsecret", "fake-model-2"),
        ("plaincfgsecret", "fake-model-2"),
    ] {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("l");
        let p = plan_with("agy", route, mode, &log, d.path(), &[]);
        let (e, evs) = refused(p, &log).await;
        assert!(e.contains("nothing was sent"), "{mode}: {e}");
        for text in [&e, &evs] {
            assert!(!text.contains("sk-or"), "{mode}: {text}");
        }
    }
}

#[tokio::test]
async fn an_agent_that_splits_the_route_into_a_model_and_a_level_stays_on_its_route() {
    // agy reports `gemini-3.8-flash` + thought level `low` for the route `gemini-3.8-flash-low`
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = plan_with("agy", "fake-model-1-low", "levelupd", &log, d.path(), &[]);
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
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

    // another level is another route
    let p = plan_with(
        "agy",
        "fake-model-1-low",
        "levelupdhigh",
        &log,
        d.path(),
        &[],
    );
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    s.prompt("ok").await.unwrap();
    let seen = until(&mut rx, |b| matches!(b, Body::Exited { .. })).await;
    assert!(seen.iter().any(
        |b| matches!(b, Body::Error { message, .. } if message.contains("changed the model"))
    ));
    let _ = s.close().await;
}
