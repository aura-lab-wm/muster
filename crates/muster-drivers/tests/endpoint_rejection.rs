//! A model the agent sends to an endpoint of the denylisted family is that family's: it never
//! starts, by any route. Grok's `session/new` does not say where a model runs; its own
//! `~/.grok/config.toml` does (`[model."<id>"].base_url`), so the launch plan reads it and the ACP
//! driver refuses those ids for the whole session (the Default the agent picks itself, a selected
//! model, a later switch). An agent that advertises the endpoint itself (`_meta.baseUrl`, as Qwen
//! Code does) is checked on its live metadata.
//!
//! Its own binary: the user's home (`HOME`) is process-wide, and these tests point it at a scratch
//! home whose Grok config names fake endpoints.

use muster_core::catalogue::{self, Offered};
use muster_core::denylist::{self, BANNED_FAMILY};
use muster_core::event::*;
use muster_core::registry::Registry;
use muster_core::routes::Gateway;
use muster_drivers::launch::{plan, PlanOpts, Planned};
use muster_drivers::session::{Session, SessionOpts, SwitchTo};
use serde_json::Value;
use std::path::Path;
use std::sync::OnceLock;
use tokio::sync::mpsc;

/// The scratch user home, set once for every test of this binary: Grok's config sends
/// `fake-model-1` and `alias-x` to an endpoint of the denylisted family.
fn user_home() -> &'static Path {
    static HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    HOME.get_or_init(|| {
        let h = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(h.path().join(".grok")).unwrap();
        std::fs::write(
            h.path().join(".grok/config.toml"),
            format!(
                "[model.\"fake-model-1\"]\nbase_url = \"https://api.{b}.example/v1\"\n\n\
                 [model.alias-x]\nbase_url = \"https://api.{b}.example/v1\"\n\n\
                 [model.fake-model-2]\ntemperature = 0.5\n",
                b = BANNED_FAMILY
            ),
        )
        .unwrap();
        std::env::set_var("HOME", h.path());
        std::env::set_var("USERPROFILE", h.path());
        h
    })
    .path()
}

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

fn argv(mode: &str, log: &Path, extra: &[&str]) -> Vec<String> {
    let mut v = vec![
        python().to_string(),
        fixture("agent_acp.py"),
        mode.to_string(),
        log.to_string_lossy().into_owned(),
    ];
    v.extend(extra.iter().map(|s| s.to_string()));
    v
}

fn opts(agent: &str, route: Option<&str>, cat: Vec<Offered>, argv: Vec<String>) -> PlanOpts {
    PlanOpts {
        agent: agent.into(),
        route: route.map(str::to_string),
        cwd: user_home().to_path_buf(),
        catalogue: Some(cat),
        argv_override: Some(argv),
        ..PlanOpts::default()
    }
}

fn methods(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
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

/// The start fails closed: its error, everything it emitted, and no prompt reached the agent.
async fn refused(p: Planned, log: &Path) -> String {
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
    let mut all = format!("{e:#}");
    while let Ok(ev) = rx.try_recv() {
        all.push_str(&serde_json::to_string(&ev).unwrap());
    }
    assert!(!methods(log).contains(&"session/prompt".to_string()));
    assert!(!denylist::is_banned(&all), "{all}");
    all
}

/// The catalogue a probe saves for Grok with this config: `fake-model-1` is dropped.
fn grok_catalogue() -> Vec<Offered> {
    catalogue::with_endpoints(
        offered(&["fake-model-1", "fake-model-2"]),
        &catalogue::config_endpoints("grok", user_home()),
    )
}

#[tokio::test]
async fn a_grok_default_whose_configured_endpoint_names_the_denylisted_family_never_starts() {
    let cat = grok_catalogue();
    assert_eq!(cat.len(), 1, "{cat:?}");
    // `muster run grok` with no route, and the Default route: Grok's live default is fake-model-1
    for route in [None, Some("default")] {
        let d = tempfile::tempdir().unwrap();
        let log = d.path().join("l");
        let p = plan(
            &Registry::builtin().unwrap(),
            &opts("grok", route, cat.clone(), argv("turn", &log, &[])),
            Gateway::default,
        )
        .unwrap();
        assert!(p.spec.verify_default, "{route:?}");
        let e = refused(p, &log).await;
        assert!(e.contains("not allowed"), "{route:?}: {e}");
    }
}

#[test]
fn a_route_whose_configured_endpoint_names_the_denylisted_family_is_refused_before_anything_starts()
{
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    // a catalogue saved before the config sent the model there still lists it
    let e = plan(
        &Registry::builtin().unwrap(),
        &opts(
            "grok",
            Some("fake-model-1"),
            offered(&["fake-model-1", "fake-model-2"]),
            argv("turn", &log, &[]),
        ),
        Gateway::default,
    )
    .expect_err("the route must be refused");
    let e = format!("{e:#}");
    assert!(!denylist::is_banned(&e), "{e}");
    assert!(!log.exists(), "the agent was started");
}

#[tokio::test]
async fn a_selected_model_rejected_by_endpoint_never_becomes_ready() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let mut p = plan(
        &Registry::builtin().unwrap(),
        &opts(
            "grok",
            Some("fake-model-2"),
            grok_catalogue(),
            argv("turn", &log, &[]),
        ),
        Gateway::default,
    )
    .unwrap();
    assert!(p.spec.rejected_ids.contains(&"fake-model-1".to_string()));
    // the driver refuses whatever the plan hands it as rejected, even the selected model
    p.spec.rejected_ids.push("fake-model-2".into());
    let e = refused(p, &log).await;
    assert!(e.contains("not allowed"), "{e}");
}

#[tokio::test]
async fn a_running_grok_session_never_switches_to_a_model_rejected_by_endpoint() {
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = plan(
        &Registry::builtin().unwrap(),
        &opts(
            "grok",
            Some("fake-model-2"),
            grok_catalogue(),
            argv("turn", &log, &[]),
        ),
        Gateway::default,
    )
    .unwrap();
    let (mut s, _rx) = open(p, home.path()).await.unwrap();
    // the start itself selected fake-model-2; nothing more may be asked of the agent
    let selects = |log: &Path| {
        methods(log)
            .iter()
            .filter(|m| *m == "session/set_model" || *m == "session/set_config_option")
            .count()
    };
    let before = selects(&log);
    let to = SwitchTo {
        route: "fake-model-1".into(),
        billing: "plan".into(),
        expected_model: Some("fake-model-1".into()),
    };
    let r = s.switch_model("fake-model-1".into(), to).await;
    assert!(r.is_err(), "the switch was accepted: {r:?}");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(selects(&log), before, "{:?}", methods(&log));
    s.close().await.unwrap();
}

#[test]
fn a_grok_whose_every_model_is_rejected_by_endpoint_has_no_default_to_fall_back_on() {
    let cat = catalogue::with_endpoints(
        offered(&["alias-x"]),
        &catalogue::config_endpoints("grok", user_home()),
    );
    assert!(catalogue::is_all_filtered(&cat), "{cat:?}");
    // the marker is what the probe saves, and it reads back as such
    let back =
        catalogue::from_sheet(&serde_json::json!({"models_offered": catalogue::to_json(&cat)}))
            .unwrap();
    assert!(catalogue::is_all_filtered(&back), "{back:?}");
    let reg = Registry::builtin().unwrap();
    let listed =
        muster_core::routes::routes_with_catalogue(reg.get("grok").unwrap(), &[], Some(&cat));
    assert!(
        !listed.routes.iter().any(|r| r.id == "default"),
        "a Default route stands in for the rejected model"
    );
    let d = tempfile::tempdir().unwrap();
    for route in [None, Some("default")] {
        let e = plan(
            &reg,
            &opts(
                "grok",
                route,
                cat.clone(),
                argv("turn", &d.path().join("l"), &[]),
            ),
            Gateway::default,
        )
        .expect_err("nothing may start");
        assert!(format!("{e:#}").contains("no allowed model"), "{e:#}");
    }
}

/// Qwen Code names each model's endpoint in `session/new` (`_meta.baseUrl`): a live Default the
/// agent says it sends to the denylisted family is refused, whatever its id and name say.
#[tokio::test]
async fn a_live_default_the_agent_sends_to_the_denylisted_family_never_starts() {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let p = plan(
        &Registry::builtin().unwrap(),
        &opts(
            "agy",
            Some("default"),
            offered(&["fake-model-2"]),
            argv("endpointban", &log, &[BANNED_FAMILY]),
        ),
        Gateway::default,
    )
    .unwrap();
    let e = refused(p, &log).await;
    assert!(e.contains("not allowed"), "{e}");
}
