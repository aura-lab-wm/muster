//! A start refused for a missing sign-in says what to run, on the CLI and in the session's own
//! events (the web transcript), but only when the agent's own login was used: a gateway key
//! failure never tells the user to sign in to the agent. (Its own binary: it sets HOME.)

use muster_core::catalogue::Offered;
use muster_core::event::{Body, Event};
use muster_core::registry::Registry;
use muster_core::routes::{CostPerToken, Gateway, GatewayModel};
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts};
use std::path::Path;
use tokio::sync::mpsc;

/// Both tests set HOME (the login files a start is scoped to): one at a time.
static HOME_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn opts(agent: &str, route: &str, cwd: &Path, log: &Path) -> PlanOpts {
    let py = if cfg!(windows) { "python" } else { "python3" };
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/agent_acp.py");
    PlanOpts {
        agent: agent.into(),
        route: Some(route.into()),
        cwd: cwd.to_path_buf(),
        catalogue: Some(vec![Offered {
            id: route.into(),
            name: route.into(),
            current: true,
            endpoint: None,
        }]),
        argv_override: Some(vec![
            py.into(),
            fixture.to_string_lossy().into_owned(),
            "authreq".into(),
            log.to_string_lossy().into_owned(),
        ]),
        ..PlanOpts::default()
    }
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

async fn failed_start(p: muster_drivers::launch::Planned) -> (String, Vec<Event>) {
    let muster_home = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::channel(1024);
    let e = Session::open(
        p,
        SessionOpts {
            home: muster_home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .err()
    .expect("the start fails");
    let mut evs = Vec::new();
    while let Ok(ev) = rx.try_recv() {
        evs.push(ev);
    }
    (format!("{e:#}"), evs)
}

fn notices(evs: &[Event]) -> Vec<String> {
    evs.iter()
        .filter_map(|e| match &e.body {
            Body::Notice { message, .. } => Some(message.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_start_refused_for_sign_in_says_what_to_run() {
    let _home = HOME_LOCK.lock().await;
    let user = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", user.path());
    std::env::set_var("USERPROFILE", user.path());
    let d = tempfile::tempdir().unwrap();
    let reg = Registry::builtin().unwrap();

    // kimi on its own plan route: the agent's login is refused
    let p = plan(
        &reg,
        &opts("kimi", "kimi-code/k3", d.path(), &d.path().join("l1")),
        Gateway::default,
    )
    .unwrap();
    assert_eq!(p.billing, "plan");
    let (err, evs) = failed_start(p).await;
    let fix = "Kimi Code is not signed in: run `kimi login`";
    assert!(err.contains("Authentication required"), "{err}");
    assert!(err.contains(fix), "the CLI error says what to run: {err}");
    let n = notices(&evs);
    assert!(
        n.iter().any(|m| m == fix),
        "the session's events say what to run: {n:?}"
    );
    // it follows the agent's own error, so it reads as the answer to it
    let at_err = evs
        .iter()
        .position(|e| matches!(e.body, Body::Error { .. }))
        .unwrap();
    let at_fix = evs
        .iter()
        .position(|e| matches!(&e.body, Body::Notice { message, .. } if message == fix))
        .unwrap();
    assert!(at_err < at_fix && evs[at_err].seq < evs[at_fix].seq);

    // the same refusal on a gateway route is the gateway key's: no sign-in advice
    let p = plan(
        &reg,
        &opts("kimi", GW, d.path(), &d.path().join("l2")),
        gateway,
    )
    .unwrap();
    assert_eq!(p.auth, muster_core::accounts::AuthSource::GatewayKey);
    let (err, evs) = failed_start(p).await;
    assert!(err.contains("Authentication required"), "{err}");
    assert!(!err.contains("kimi login"), "{err}");
    assert!(notices(&evs).iter().all(|m| !m.contains("kimi login")));
}

#[tokio::test]
async fn a_key_refused_at_the_first_prompt_is_remembered_and_says_what_to_do() {
    // Qwen Code starts on an API key without checking it; DashScope refuses the key only when the
    // first prompt reaches it (PROVEN live 2026-11-16: `muster run qwen --route default`).
    let _home = HOME_LOCK.lock().await;
    let user = tempfile::tempdir().unwrap();
    std::env::set_var("HOME", user.path());
    std::env::set_var("USERPROFILE", user.path());
    std::fs::create_dir_all(user.path().join(".qwen")).unwrap();
    std::fs::write(
        user.path().join(".qwen/settings.json"),
        r#"{"security":{"auth":{"selectedType":"openai"}}}"#,
    )
    .unwrap();
    let d = tempfile::tempdir().unwrap();
    let reg = Registry::builtin().unwrap();
    let mut o = opts("qwen", "default", d.path(), &d.path().join("l3"));
    o.catalogue = Some(vec![]);
    o.argv_override.as_mut().unwrap()[2] = "keyerr".into();
    let p = plan(&reg, &o, Gateway::default).unwrap();
    assert_eq!(p.auth, muster_core::accounts::AuthSource::PlanLogin);
    let build = p.spec.build.clone();
    let m = reg.get("qwen").unwrap().clone();
    let env = muster_core::accounts::Env::from_process();
    let before =
        muster_core::accounts::resolve_state(&m, Some(&build), user.path(), d.path(), &env, None);
    assert_eq!(before.state, "signed_in");

    let muster_home = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::channel(1024);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: muster_home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .expect("the start itself succeeds");
    let _ = s.prompt("say ok").await;
    let mut evs = Vec::new();
    let t0 = std::time::Instant::now();
    while t0.elapsed() < std::time::Duration::from_secs(10) {
        if let Ok(Some(e)) =
            tokio::time::timeout(std::time::Duration::from_millis(500), rx.recv()).await
        {
            let end = matches!(e.body, Body::TurnEnd { .. });
            evs.push(e);
            if end {
                break;
            }
        }
    }
    // the notice trails the error; give it a moment past the turn end
    while let Ok(Some(e)) =
        tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv()).await
    {
        evs.push(e);
    }
    let _ = s.close().await;

    let fix = "Qwen Code's API key was refused: run `qwen, then choose an auth type`";
    let n = notices(&evs);
    assert!(
        n.iter().any(|x| x == fix),
        "the transcript says what to do: {n:?}"
    );
    let after = muster_core::accounts::resolve_state(
        &m,
        Some(&build),
        user.path(),
        muster_home.path(),
        &env,
        None,
    );
    assert_eq!(after.state, "not_signed_in", "{}", after.state_reason);
    assert!(after.state_reason.contains("Invalid API-key"));
    assert_eq!(after.fix.as_deref(), Some(fix));
    assert_eq!(after.label(), "API key");
}
