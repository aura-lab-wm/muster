//! A model an ACP agent sends to another endpoint (Grok's `qwen3.8-max`, set in its own config
//! to Alibaba's endpoint) is launched with the billing the route listing shows for it, never
//! as the agent's plan.

use muster_core::catalogue::Offered;
use muster_core::registry::Registry;
use muster_core::routes::Gateway;
use muster_drivers::launch::{plan, PlanOpts};
use std::path::{Path, PathBuf};

#[cfg(unix)]
fn fake_bin(dir: &Path, name: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, "#!/bin/sh\necho \"fake 1.2.3\"\n").unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[cfg(windows)]
fn fake_bin(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(format!("{name}.cmd"));
    std::fs::write(&p, "@echo off\r\necho fake 1.2.3\r\n").unwrap();
    p
}

#[test]
fn the_launch_bills_an_offered_model_as_the_listing_does() {
    let d = tempfile::tempdir().unwrap();
    let bin = fake_bin(d.path(), "grok");
    let mut reg = Registry::builtin().unwrap();
    let m = reg.agents.iter_mut().find(|m| m.name == "grok").unwrap();
    m.binary.candidates = vec![bin.to_string_lossy().into_owned()];
    let cat = vec![
        Offered {
            id: "grok-4.6".into(),
            name: "Grok 4.6".into(),
            current: true,
            endpoint: None,
        },
        Offered {
            id: "qwen3.8-max".into(),
            name: "Qwen 3.8 Max".into(),
            current: false,
            endpoint: Some("token-plan.ap-southeast-1.maas.aliyuncs.com".into()),
        },
    ];
    let listed =
        muster_core::routes::routes_with_catalogue(reg.get("grok").unwrap(), &[], Some(&cat));
    for (route, billing) in [("grok-4.6", "plan"), ("qwen3.8-max", "unknown")] {
        let row = listed.routes.iter().find(|r| r.id == route).unwrap();
        assert_eq!(row.billing, billing, "{route}: the listing");
        let o = PlanOpts {
            agent: "grok".into(),
            route: Some(route.into()),
            cwd: d.path().to_path_buf(),
            catalogue: Some(cat.clone()),
            ..PlanOpts::default()
        };
        let p = plan(&reg, &o, Gateway::default).unwrap();
        assert_eq!(p.billing, row.billing, "{route}: the launch");
        assert_eq!(p.spec.select_model.as_deref(), Some(route));
    }
}

/// Grok's own config can point a model the manifest already lists (`grok-4.7`) at another host.
/// That route is then billed and placed as that endpoint, in the listing and in the launch alike,
/// never as the agent's plan.
#[test]
fn a_manifest_route_the_agent_sends_to_another_endpoint_is_billed_there_in_listing_and_launch() {
    let d = tempfile::tempdir().unwrap();
    let bin = fake_bin(d.path(), "grok");
    let mut reg = Registry::builtin().unwrap();
    let m = reg.agents.iter_mut().find(|m| m.name == "grok").unwrap();
    m.binary.candidates = vec![bin.to_string_lossy().into_owned()];
    assert!(m.plan_routes.iter().any(|p| p.id == "grok-4.7"));
    let cat = vec![
        Offered {
            id: "grok-4.7".into(),
            name: "Grok 4.7".into(),
            current: true,
            endpoint: Some("token-plan.ap-southeast-1.maas.aliyuncs.com".into()),
        },
        Offered {
            id: "grok-4.6".into(),
            name: "Grok 4.6".into(),
            current: false,
            endpoint: None,
        },
    ];
    let listed =
        muster_core::routes::routes_with_catalogue(reg.get("grok").unwrap(), &[], Some(&cat));
    let rows: Vec<_> = listed
        .routes
        .iter()
        .filter(|r| r.id == "grok-4.7")
        .collect();
    assert_eq!(rows.len(), 1, "one row per route id");
    let row = rows[0];
    assert_eq!(
        (row.where_.as_str(), row.billing.as_str()),
        ("Alibaba Cloud", "unknown"),
        "the listing"
    );
    assert!(
        row.source
            .contains("token-plan.ap-southeast-1.maas.aliyuncs.com"),
        "{}",
        row.source
    );
    let o = PlanOpts {
        agent: "grok".into(),
        route: Some("grok-4.7".into()),
        cwd: d.path().to_path_buf(),
        catalogue: Some(cat.clone()),
        ..PlanOpts::default()
    };
    let p = plan(&reg, &o, Gateway::default).unwrap();
    assert_eq!(p.billing, row.billing, "the launch");
    assert_eq!(p.spec.select_model.as_deref(), Some("grok-4.7"));
    // without an endpoint the manifest route stays the agent's plan
    let plain = vec![Offered {
        endpoint: None,
        ..cat[0].clone()
    }];
    let listed =
        muster_core::routes::routes_with_catalogue(reg.get("grok").unwrap(), &[], Some(&plain));
    let row = listed.routes.iter().find(|r| r.id == "grok-4.7").unwrap();
    assert_eq!(
        (row.where_.as_str(), row.billing.as_str()),
        ("xAI plan", "plan")
    );
    let o = PlanOpts {
        catalogue: Some(plain),
        ..o
    };
    assert_eq!(plan(&reg, &o, Gateway::default).unwrap().billing, "plan");
}
