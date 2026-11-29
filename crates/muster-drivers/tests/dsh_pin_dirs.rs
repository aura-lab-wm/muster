//! The private-directory guarantees, in their own test binary: this test swaps muster's overlays
//! directory for a symlink, so it must not share an MUSTER_HOME with any other test.
#![cfg(unix)]

use muster_core::denylist;
use muster_core::dshpin;
use muster_core::registry::Registry;
use muster_core::routes::{CostPerToken, Gateway, GatewayModel};
use muster_drivers::launch::{plan, PlanOpts};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const ROUTE: &str = "claude-nearai-qwen3.8-27b-abliterated";

/// One shared fake home for the whole binary: the gateway key file muster reads, muster's own home
/// and an empty `~/.dsh` (so the shipped acp profile is composed in a scratch directory).
fn home() -> &'static Path {
    static H: OnceLock<tempfile::TempDir> = OnceLock::new();
    let h = H.get_or_init(|| {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".config/rocco")).unwrap();
        std::fs::write(
            d.path().join(".config/rocco/gateway.env"),
            "GATEWAY_MASTER_KEY=not-a-real-key\n",
        )
        .unwrap();
        std::env::set_var("HOME", d.path());
        std::env::set_var("MUSTER_HOME", d.path().join(".muster"));
        std::env::remove_var("DSH_HOME");
        d
    });
    h.path()
}

fn gw() -> Gateway {
    Gateway {
        models: vec![GatewayModel {
            id: ROUTE.into(),
            group: "NEAR".into(),
            label: format!("NEAR · {ROUTE}"),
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
            upstream: "custom_openai/Qwen/Q".into(),
        }],
        ..Gateway::default()
    }
}

fn opts(dsh: Option<PathBuf>, cwd: &Path) -> PlanOpts {
    PlanOpts {
        agent: "dsh".into(),
        route: Some(ROUTE.into()),
        cwd: cwd.to_path_buf(),
        dsh_bin: dsh,
        session: Some(muster_drivers::launch::new_session_id()),
        ..PlanOpts::default()
    }
}

/// DSH's shipped ACP config in the shape that matters here (the denylisted family comes from the
/// constant, never typed).
fn shipped() -> String {
    let f = denylist::BANNED_FAMILY;
    format!(
        "- id: agent-default-model\n  name: '@{f}-ai/dsh-agent-default-model'\n  config:\n    provider: {f}-official\n    model: {f}-flash\n\
- id: llm-pi-ai\n  name: '@{f}-ai/dsh-llm-pi-ai'\n\
- id: web\n  name: '@{f}-ai/dsh-web'\n  config:\n    searchProvider: {f}-official\n    fetchProvider: http\n\
- id: web-search-{f}\n  name: '@{f}-ai/dsh-web-search-{f}'\n  config:\n    apiKeyEnv: KEY\n\
- id: llm-{f}\n  name: '@{f}-ai/dsh-llm-{f}-api-key'\n\
- id: llm-{f}-account\n  name: '@{f}-ai/dsh-llm-{f}-account'\n\
- id: acp\n  name: '@{f}-ai/dsh-acp'\n  config:\n    provider: {f}-official\n    model: {f}-v4-flash\n"
    )
}

/// A `dsh` that prints `base` for `--dump-config` and `with_overlay` when `--patch` is given.
fn fake_dsh(dir: &Path, base: &str, with_overlay: &str, exit: i32) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(dir.join("base.yml"), base).unwrap();
    std::fs::write(dir.join("patched.yml"), with_overlay).unwrap();
    let p = dir.join("dsh");
    std::fs::write(
        &p,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = --patch ] && P=1; done\n[ {exit} -ne 0 ] && exit {exit}\nif [ -n \"$P\" ]; then cat '{d}/patched.yml'; else cat '{d}/base.yml'; fi\n",
            d = dir.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn pinned() -> String {
    let f = denylist::BANNED_FAMILY;
    format!(
        "- id: agent-default-model\n  name: '@{f}-ai/dsh-agent-default-model'\n  config:\n    provider: {}\n    model: \"{ROUTE}\"\n\
- id: llm-pi-ai\n  name: '@{f}-ai/dsh-llm-pi-ai'\n\
- id: web\n  name: '@{f}-ai/dsh-web'\n  config:\n    searchProvider: null\n    fetchProvider: http\n\
- id: acp\n  name: '@{f}-ai/dsh-acp'\n  config:\n    provider: {}\n    model: \"{ROUTE}\"\n",
        dshpin::PROVIDER,
        dshpin::PROVIDER
    )
}

#[test]
fn a_symlinked_or_loose_private_directory_is_not_used() {
    use std::os::unix::fs::PermissionsExt;
    home();
    let d = tempfile::tempdir().unwrap();
    let dsh = fake_dsh(d.path(), &shipped(), &pinned(), 0);
    let reg = Registry::builtin().unwrap();
    let overlays = muster_core::paths::muster_home().join("overlays");
    // Loose mode is tightened.
    std::fs::create_dir_all(&overlays).unwrap();
    std::fs::set_permissions(&overlays, std::fs::Permissions::from_mode(0o777)).unwrap();
    plan(&reg, &opts(Some(dsh.clone()), d.path()), gw).unwrap();
    assert_eq!(muster_core::fsx::mode_bits(&overlays), Some(0o700));
    // A symlink in its place is refused, and nothing is written through it.
    let elsewhere = tempfile::tempdir().unwrap();
    let moved = overlays.with_extension("moved");
    std::fs::rename(&overlays, &moved).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), &overlays).unwrap();
    let e = plan(&reg, &opts(Some(dsh), d.path()), gw)
        .unwrap_err()
        .to_string();
    assert!(e.contains("not a private directory of yours"), "{e}");
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    std::fs::remove_file(&overlays).unwrap();
    std::fs::rename(&moved, &overlays).unwrap();
}
