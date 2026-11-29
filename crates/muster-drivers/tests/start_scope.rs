//! A failed start is remembered for the credential it actually ran with: a gateway route's auth
//! failure is the gateway key's, never the agent's own plan login. (Its own binary: it sets HOME.)

use muster_core::accounts::{resolve_state, resolve_state_planned, AuthSource, Env};
use muster_core::catalogue::Offered;
use muster_core::registry::Registry;
use muster_core::routes::{CostPerToken, Gateway, GatewayModel};
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts};
use std::path::Path;
use tokio::sync::mpsc;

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

#[tokio::test]
async fn a_gateway_start_that_fails_on_auth_does_not_blame_the_plan_login() {
    // the user's own grok login (fake): signed in
    let user = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(user.path().join(".grok")).unwrap();
    std::fs::write(
        user.path().join(".grok/auth.json"),
        r#"{"https://auth.example.test::1":{"email":"gk@example.test","first_name":"Gk","last_name":"Fake"}}"#,
    )
    .unwrap();
    std::env::set_var("HOME", user.path());
    std::env::set_var("USERPROFILE", user.path());

    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("l");
    let py = if cfg!(windows) { "python" } else { "python3" };
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/agent_acp.py");
    let reg = Registry::builtin().unwrap();
    let o = PlanOpts {
        agent: "grok".into(),
        route: Some(GW.into()),
        cwd: d.path().to_path_buf(),
        catalogue: Some(vec![Offered {
            id: "fake-model-1".into(),
            name: "fake-model-1".into(),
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
    };
    let p = plan(&reg, &o, gateway).unwrap();
    assert_eq!(p.billing, "metered");
    assert_eq!(
        p.auth,
        AuthSource::GatewayKey,
        "the route runs on the gateway key"
    );
    let build = p.spec.build.clone();

    let muster_home = tempfile::tempdir().unwrap();
    let (tx, _rx) = mpsc::channel(1024);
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
    assert!(
        format!("{e:#}").contains("Authentication required"),
        "{e:#}"
    );

    let m = reg.get("grok").unwrap();
    let env = Env::from_process();
    let plan_login = resolve_state(m, Some(&build), user.path(), muster_home.path(), &env, None);
    assert_eq!(
        plan_login.state, "signed_in",
        "the plan login is not blamed for the gateway key: {}",
        plan_login.state_reason
    );
    let gw = resolve_state_planned(
        m,
        Some(&build),
        AuthSource::GatewayKey,
        user.path(),
        muster_home.path(),
        &env,
        None,
    );
    assert_eq!(
        gw.state, "not_signed_in",
        "the gateway start's own context records the failure"
    );
}

#[test]
fn every_shipped_plan_route_runs_on_the_plan_login() {
    use muster_core::accounts::{current_scope, current_scope_planned, resolve_planned};
    // the user's own Claude login (fake); explicit home paths, no process env
    let user = tempfile::tempdir().unwrap();
    std::fs::write(
        user.path().join(".claude.json"),
        r#"{"oauthAccount":{"emailAddress":"a@example.test"}}"#,
    )
    .unwrap();
    let d = tempfile::tempdir().unwrap();
    let py = if cfg!(windows) { "python" } else { "python3" };
    let reg = Registry::builtin().unwrap();
    let claude = reg.get("claude").unwrap();
    assert!(
        claude
            .plan_routes
            .iter()
            .any(|r| r.billing == "subscription"),
        "Claude ships subscription-billed plan routes"
    );
    let env = Env::default();
    for r in &claude.plan_routes {
        let o = PlanOpts {
            agent: "claude".into(),
            route: Some(r.id.clone()),
            cwd: d.path().to_path_buf(),
            argv_override: Some(vec![py.into(), "-c".into(), "pass".into()]),
            ..PlanOpts::default()
        };
        let p = plan(&reg, &o, Gateway::default).unwrap();
        let l = resolve_planned(
            &p.manifest,
            Some(&p.spec.build),
            p.auth,
            user.path(),
            &env,
            None,
        );
        let a = muster_core::accounts::Identity::new(
            Some("a@example.test".into()),
            None,
            None,
            None,
            None,
        )
        .map(|i| i.key());
        assert_eq!(
            l.key(),
            a,
            "route {} ({}) captures the plan account",
            r.id,
            r.billing
        );
        assert_eq!(
            current_scope_planned(
                &p.manifest,
                Some(&p.spec.build),
                p.auth,
                user.path(),
                &env,
                None
            ),
            current_scope(&p.manifest, Some(&p.spec.build), user.path(), &env),
            "a failure on route {} ({}) is the plan login's",
            r.id,
            r.billing
        );
    }
}
