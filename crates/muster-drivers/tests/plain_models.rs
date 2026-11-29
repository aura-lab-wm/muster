//! A plan route that names a model the agent itself offered (not DSH): the driver selects it
//! before the session is ready and confirms it, or the start fails closed with no prompt sent.

use muster_core::catalogue::Offered;
use muster_core::event::*;
use muster_core::registry::Registry;
use muster_core::routes::Gateway;
use muster_drivers::launch::{plan, PlanOpts, Planned};
use muster_drivers::session::{Session, SessionOpts};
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

fn planned(mode: &str, route: &str, log: &Path, dir: &Path) -> anyhow::Result<Planned> {
    let reg = Registry::builtin().unwrap();
    let o = PlanOpts {
        agent: "agy".into(),
        route: Some(route.into()),
        cwd: dir.to_path_buf(),
        catalogue: Some(offered(&["fake-model-1", "fake-model-2"])),
        argv_override: Some(vec![
            python().into(),
            fixture("agent_acp.py"),
            mode.into(),
            log.to_string_lossy().into_owned(),
        ]),
        ..PlanOpts::default()
    };
    plan(&reg, &o, Gateway::default)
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

async fn started_model(rx: &mut mpsc::Receiver<Event>) -> Option<String> {
    loop {
        let e = tokio::time::timeout(Duration::from_secs(20), rx.recv())
            .await
            .ok()??;
        if let Body::SessionStarted { model_reported, .. } = e.body {
            return model_reported;
        }
    }
}

#[test]
fn an_offered_model_route_asks_the_driver_to_select_it_and_the_default_selects_nothing() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = planned("turn", "fake-model-2", &log, d.path()).unwrap();
    assert_eq!(p.spec.select_model.as_deref(), Some("fake-model-2"));
    assert_eq!(p.spec.model, None, "DSH's pinned model stays unset");
    assert_eq!(p.billing, "plan");
    let p = planned("turn", "default", &log, d.path()).unwrap();
    assert_eq!(p.spec.select_model, None);
    let e = planned("turn", "not-offered", &log, d.path())
        .unwrap_err()
        .to_string();
    assert!(e.contains("has no route"), "{e}");
}

#[tokio::test]
async fn set_model_is_sent_before_any_prompt_and_the_model_is_reported() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = planned("turn", "fake-model-2", &log, d.path()).unwrap();
    let (mut s, mut rx) = open(p, home.path()).await.unwrap();
    assert_eq!(
        started_model(&mut rx).await.as_deref(),
        Some("fake-model-2")
    );
    s.prompt("ok").await.unwrap();
    while let Some(e) = rx.recv().await {
        if matches!(e.body, Body::TurnEnd { .. }) {
            break;
        }
    }
    let m = methods(&log);
    let set = m.iter().position(|x| x == "session/set_model").unwrap();
    assert!(set < m.iter().position(|x| x == "session/prompt").unwrap());
    let sent = logged(&log)
        .into_iter()
        .find(|x| x["method"] == "session/set_model")
        .unwrap();
    assert_eq!(sent["params"]["modelId"], "fake-model-2");
    s.close().await.unwrap();
}

#[tokio::test]
async fn the_agents_current_model_needs_no_switch() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = planned("turn", "fake-model-1", &log, d.path()).unwrap();
    let (s, mut rx) = open(p, home.path()).await.unwrap();
    assert_eq!(
        started_model(&mut rx).await.as_deref(),
        Some("fake-model-1")
    );
    assert!(!methods(&log).contains(&"session/set_model".to_string()));
    s.close().await.unwrap();
}

#[tokio::test]
async fn a_config_option_agent_is_switched_through_its_option_and_confirmed_by_its_state() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = planned("plaincfg", "fake-model-2", &log, d.path()).unwrap();
    let (s, mut rx) = open(p, home.path()).await.unwrap();
    assert_eq!(
        started_model(&mut rx).await.as_deref(),
        Some("fake-model-2")
    );
    assert!(methods(&log).contains(&"session/set_config_option".to_string()));
    s.close().await.unwrap();
}

async fn fails(mode: &str, route: &str) -> (String, Vec<String>) {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = planned(mode, route, &log, d.path()).unwrap();
    let e = open(p, home.path())
        .await
        .err()
        .expect("the start must fail closed");
    (format!("{e:#}"), methods(&log))
}

#[tokio::test]
async fn a_switch_that_is_refused_or_not_confirmed_fails_the_start_with_no_prompt_sent() {
    for mode in ["setdeny", "setwrong", "plaincfgstick", "plaincfgempty"] {
        let (e, m) = fails(mode, "fake-model-2").await;
        assert!(
            e.to_lowercase()
                .contains("could not switch to fake-model-2; nothing was sent"),
            "{mode}: {e}"
        );
        assert!(!m.contains(&"session/prompt".to_string()), "{mode}: {m:?}");
    }
}

#[tokio::test]
async fn a_model_the_agent_stopped_offering_fails_the_start_without_asking_for_a_switch() {
    // the saved list says fake-model-3 exists; the live agent does not offer it
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let reg = Registry::builtin().unwrap();
    let o = PlanOpts {
        agent: "agy".into(),
        route: Some("fake-model-3".into()),
        cwd: d.path().to_path_buf(),
        catalogue: Some(offered(&["fake-model-3"])),
        argv_override: Some(vec![
            python().into(),
            fixture("agent_acp.py"),
            "turn".into(),
            log.to_string_lossy().into_owned(),
        ]),
        ..PlanOpts::default()
    };
    let p = plan(&reg, &o, Gateway::default).unwrap();
    let e = open(p, home.path()).await.err().expect("fails closed");
    assert!(format!("{e:#}").contains("could not switch to fake-model-3; nothing was sent"));
    let m = methods(&log);
    assert!(
        !m.contains(&"session/set_model".to_string()) && !m.contains(&"session/prompt".to_string())
    );
}

fn planned_banned(mode: &str, route: Option<&str>, log: &Path, dir: &Path) -> Planned {
    let reg = Registry::builtin().unwrap();
    let o = PlanOpts {
        agent: "agy".into(),
        route: route.map(str::to_string),
        cwd: dir.to_path_buf(),
        catalogue: Some(offered(&["alias-1", "fake-model-1"])),
        argv_override: Some(vec![
            python().into(),
            fixture("agent_acp.py"),
            mode.into(),
            log.to_string_lossy().into_owned(),
            muster_core::denylist::BANNED_FAMILY.into(),
        ]),
        ..PlanOpts::default()
    };
    plan(&reg, &o, Gateway::default).unwrap()
}

#[tokio::test]
async fn a_current_model_whose_advertised_name_is_banned_never_starts() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = planned_banned("bannedcur", Some("alias-1"), &log, d.path());
    let e = open(p, home.path())
        .await
        .err()
        .expect("the start must fail closed");
    let e = format!("{e:#}");
    assert!(e.contains("nothing was sent"), "{e}");
    assert!(!muster_core::denylist::is_banned(&e), "{e}");
    assert!(!methods(&log).contains(&"session/prompt".to_string()));
}

#[test]
fn a_manifest_route_is_selected_whether_or_not_the_cached_catalogue_lists_it() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let reg = Registry::builtin().unwrap();
    for cat in [vec![], offered(&["fake-model-1"])] {
        let o = PlanOpts {
            agent: "grok".into(),
            route: Some("grok-4.7".into()),
            cwd: d.path().to_path_buf(),
            catalogue: Some(cat),
            argv_override: Some(vec![
                python().into(),
                fixture("agent_acp.py"),
                "turn".into(),
                log.to_string_lossy().into_owned(),
            ]),
            ..PlanOpts::default()
        };
        let p = plan(&reg, &o, Gateway::default).unwrap();
        assert_eq!(p.spec.select_model.as_deref(), Some("grok-4.7"));
        assert!(!p.spec.verify_default);
    }
}

async fn default_fails(mode: &str) -> (String, Vec<String>) {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let reg = Registry::builtin().unwrap();
    let o = PlanOpts {
        agent: "agy".into(),
        route: Some("default".into()),
        cwd: d.path().to_path_buf(),
        catalogue: Some(vec![]),
        argv_override: Some(vec![
            python().into(),
            fixture("agent_acp.py"),
            mode.into(),
            log.to_string_lossy().into_owned(),
            muster_core::denylist::BANNED_FAMILY.into(),
        ]),
        ..PlanOpts::default()
    };
    let p = plan(&reg, &o, Gateway::default).unwrap();
    assert!(p.spec.verify_default && p.spec.select_model.is_none());
    let e = open(p, home.path())
        .await
        .err()
        .expect("the start must fail closed");
    (format!("{e:#}"), methods(&log))
}

#[tokio::test]
async fn the_default_route_reads_the_live_model_and_fails_closed_when_it_is_missing_or_banned() {
    let (e, m) = default_fails("nomodel").await;
    assert!(
        e.contains("did not say which model it runs; nothing was sent"),
        "{e}"
    );
    assert!(!m.contains(&"session/prompt".to_string()));
    for mode in ["bannedcur", "allbanned"] {
        let (e, m) = default_fails(mode).await;
        assert!(
            e.contains("runs a model that is not allowed; nothing was sent"),
            "{mode}: {e}"
        );
        assert!(!muster_core::denylist::is_banned(&e), "{e}");
        assert!(!m.contains(&"session/prompt".to_string()));
    }
}

#[tokio::test]
async fn the_default_route_of_an_allowed_live_model_starts() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = planned("turn", "default", &log, d.path()).unwrap();
    let (s, mut rx) = open(p, home.path()).await.unwrap();
    assert_eq!(
        started_model(&mut rx).await.as_deref(),
        Some("fake-model-1")
    );
    s.close().await.unwrap();
}

#[test]
fn an_agent_whose_every_advertised_model_was_filtered_has_no_default_route() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let reg = Registry::builtin().unwrap();
    let r = serde_json::json!({"models": {"currentModelId": format!("{}-x", muster_core::denylist::BANNED_FAMILY),
        "availableModels": [{"modelId": format!("{}-x", muster_core::denylist::BANNED_FAMILY)}]}});
    let cat = muster_core::catalogue::parse_session_new(&r);
    for route in [Some("default"), None] {
        let o = PlanOpts {
            agent: "agy".into(),
            route: route.map(str::to_string),
            cwd: d.path().to_path_buf(),
            catalogue: Some(cat.clone()),
            argv_override: Some(vec![
                python().into(),
                fixture("agent_acp.py"),
                "turn".into(),
                log.to_string_lossy().into_owned(),
            ]),
            ..PlanOpts::default()
        };
        let e = plan(&reg, &o, Gateway::default).expect_err("no default");
        assert!(e.to_string().contains("no allowed model"), "{e}");
    }
}

#[tokio::test]
async fn a_model_mismatch_stops_an_acp_session_instead_of_warning() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let mut p = planned("turn", "default", &log, d.path()).unwrap();
    // the route says one model while the agent reports another
    p.expected_model = Some("grok-4.7".into());
    let e = open(p, home.path())
        .await
        .err()
        .expect("the session must stop");
    assert!(format!("{e:#}").contains("model mismatch"), "{e:#}");
    assert!(!methods(&log).contains(&"session/prompt".to_string()));
}
