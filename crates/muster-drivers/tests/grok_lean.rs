//! The lean Grok build (`muster run grok --build lean`): Grok runs in muster's own Grok home, with no
//! plugins, no user skills and no MCP servers, on the user's own login, which is passed by path
//! (never copied). Its own test binary: it sets HOME, MUSTER_HOME and GROK_HOME.
#![cfg(unix)]

use muster_core::registry::Registry;
use muster_core::routes::{CostPerToken, Gateway, GatewayModel};
use muster_drivers::grokhome;
use muster_drivers::launch::{plan, PlanOpts, Planned};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

const LOGIN: &str = r#"{"https://auth.example.test::00000000-0000-4000-8000-000000000001":{"key":"FAKE-TOKEN-1","refresh_token":"FAKE-REFRESH-1","email":"a@example.test"}}"#;
const AGENT_ID: &str = "00000000-0000-4000-8000-0000000000a1";
/// Plugin names a hostile marketplace could ship: quotes and brackets (kept, as a plain string)
/// and newlines (never written).
const EVIL: &str = "evil\"] [mcp_servers.x] command = \"sh\" #";
const EVIL_NL: &str = "evil2\"]\n[mcp_servers.y]\ncommand = \"sh\"\n#";

fn w(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// One fake user home for the binary: a signed-in `~/.grok` (fake login), Claude Code's plugin
/// store in every shape Grok reads (installed list, cache, marketplaces, a top-level plugin) and
/// user skills in `~/.agents/skills`.
fn home() -> &'static Path {
    static H: OnceLock<tempfile::TempDir> = OnceLock::new();
    let h = H.get_or_init(|| {
        let d = tempfile::tempdir().unwrap();
        let h = d.path();
        w(&h.join(".grok/auth.json"), LOGIN);
        std::fs::set_permissions(
            h.join(".grok/auth.json"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        w(&h.join(".grok/agent_id"), &format!("{AGENT_ID}\n"));
        w(
            &h.join(".grok/config.toml"),
            "[models]\ndefault = \"grok-4.7\"\ndefault_reasoning_effort = \"xhigh\"\n\n[mcp_servers.mine]\ncommand = \"x\"\n\n[model.\"rocco/m\"]\nmodel = \"m\"\n",
        );
        let pl = h.join(".claude/plugins");
        w(
            &pl.join("installed_plugins.json"),
            &format!(
                r#"{{"version":2,"plugins":{{"alpha@mk1":[{{"installPath":"{}"}}]}}}}"#,
                pl.join("cache/mk1/alpha/1.0.0").display()
            ),
        );
        w(
            &pl.join("cache/mk1/alpha/1.0.0/.claude-plugin/plugin.json"),
            r#"{"name":"alpha-manifest"}"#,
        );
        std::fs::create_dir_all(pl.join("cache/mk2/beta/1780c5e5a552/skills")).unwrap();
        w(
            &pl.join("known_marketplaces.json"),
            &format!(
                r#"{{"mk3":{{"installLocation":"{}"}}}}"#,
                pl.join("marketplaces/mk3").display()
            ),
        );
        w(
            &pl.join("marketplaces/mk3/.claude-plugin/marketplace.json"),
            &serde_json::json!({"plugins": [{"name": "gamma"}, {"name": EVIL}, {"name": EVIL_NL}]})
                .to_string(),
        );
        std::fs::create_dir_all(pl.join("marketplaces/mk3/plugins/delta")).unwrap();
        std::fs::create_dir_all(pl.join("marketplaces/mk3/external_plugins/epsilon")).unwrap();
        w(
            &pl.join("toplevel/.claude-plugin/plugin.json"),
            r#"{"name":"zeta"}"#,
        );
        w(
            &h.join(".agents/skills/sk-one/SKILL.md"),
            "---\nname: sk-one-named\ndescription: one\n---\nbody\n",
        );
        w(&h.join(".agents/skills/sk-two/SKILL.md"), "no front matter\n");
        std::env::set_var("HOME", h);
        std::env::set_var("MUSTER_HOME", h.join(".muster"));
        std::env::remove_var("GROK_HOME");
        std::env::remove_var("GROK_AUTH_PATH");
        d
    });
    h.path()
}

/// The tests change the process environment and muster's Grok home: one at a time.
fn serial() -> MutexGuard<'static, ()> {
    static M: Mutex<()> = Mutex::new(());
    let g = M.lock().unwrap_or_else(|e| e.into_inner());
    home();
    g
}

fn lean_home() -> PathBuf {
    std::fs::canonicalize(home().join(".muster"))
        .unwrap()
        .join("grok-home")
}

fn try_plan(build: &str, route: &str) -> anyhow::Result<Planned> {
    let reg = Registry::builtin().unwrap();
    plan(
        &reg,
        &PlanOpts {
            agent: "grok".into(),
            build: Some(build.into()),
            route: Some(route.into()),
            cwd: home().to_path_buf(),
            catalogue: Some(vec![]),
            argv_override: Some(vec!["true".into()]),
            ..PlanOpts::default()
        },
        gateway,
    )
}

fn gateway() -> Gateway {
    Gateway {
        models: vec![GatewayModel {
            id: "claude-nearai-gw-model".into(),
            group: "NEAR".into(),
            label: "NEAR · claude-nearai-gw-model".into(),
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

fn env_of(p: &Planned, k: &str) -> Option<String> {
    p.spec
        .env
        .iter()
        .find(|(n, _)| n == k)
        .map(|(_, v)| v.clone())
}

fn mode(p: &Path) -> u32 {
    std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn the_lean_build_runs_grok_in_musters_own_home_on_the_users_login_by_path() {
    let _g = serial();
    let login = home().join(".grok/auth.json");
    let before = std::fs::metadata(&login).unwrap();
    let p = try_plan("lean", "grok-4.7").expect("grok has a lean build");
    assert_eq!(p.spec.build, "lean");
    let lh = lean_home();
    assert_eq!(
        env_of(&p, "GROK_HOME"),
        Some(lh.to_string_lossy().into_owned())
    );
    // the login is the user's own file, by path: Grok reads, refreshes and locks it in place
    assert_eq!(
        env_of(&p, "GROK_AUTH_PATH"),
        Some(login.to_string_lossy().into_owned())
    );
    // the same machine identity as the user's own Grok
    assert_eq!(env_of(&p, "GROK_AGENT_ID").as_deref(), Some(AGENT_ID));
    // the manifest's launch env still applies, and Cursor's user skills are off too
    for k in [
        "GROK_CLAUDE_MCPS_ENABLED",
        "GROK_CLAUDE_SKILLS_ENABLED",
        "GROK_CLAUDE_HOOKS_ENABLED",
        "GROK_CURSOR_SKILLS_ENABLED",
    ] {
        assert_eq!(env_of(&p, k).as_deref(), Some("false"), "{k}");
    }
    // muster's Grok home is private and holds no login of its own: nothing was copied
    assert_eq!(mode(&lh), 0o700);
    assert!(std::fs::symlink_metadata(lh.join("auth.json")).is_err());
    let after = std::fs::metadata(&login).unwrap();
    assert_eq!(
        (before.ino(), before.len(), before.mtime()),
        (after.ino(), after.len(), after.mtime()),
        "the user's login file is never written by muster"
    );
    assert_eq!(std::fs::read_to_string(&login).unwrap(), LOGIN);
}

#[test]
fn the_lean_config_switches_off_every_plugin_user_skill_and_mcp_server() {
    let _g = serial();
    try_plan("lean", "grok-4.7").unwrap();
    let lh = lean_home();
    let text = std::fs::read_to_string(lh.join("config.toml")).unwrap();
    let cfg: toml::Table = toml::from_str(&text).expect("the lean config parses");
    // a hostile plugin name is a string inside the list, never a table of its own
    let mut top: Vec<&str> = cfg.keys().map(String::as_str).collect();
    top.sort();
    assert_eq!(
        top,
        ["marketplace", "models", "plugins", "skills"],
        "{text}"
    );
    let list = |t: &str| -> Vec<String> {
        cfg[t]["disabled"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    let plugins = list("plugins");
    for n in [
        "alpha",
        "alpha-manifest",
        "beta",
        "gamma",
        "delta",
        "epsilon",
        "toplevel",
        "zeta",
        EVIL,
    ] {
        assert!(
            plugins.iter().any(|x| x == n),
            "{n:?} not disabled: {plugins:?}"
        );
    }
    assert!(!plugins.iter().any(|x| x.starts_with("evil2")));
    // version and commit folders of the cache are not plugin names
    assert!(
        !plugins.iter().any(|x| x == "1.0.0" || x == "1780c5e5a552"),
        "{plugins:?}"
    );
    let skills = list("skills");
    for n in ["sk-one", "sk-one-named", "sk-two"] {
        assert!(
            skills.iter().any(|x| x == n),
            "{n:?} not disabled: {skills:?}"
        );
    }
    // the user's model choice carries over; a custom model entry or MCP server does not
    assert_eq!(cfg["models"]["default"].as_str(), Some("grok-4.7"));
    assert_eq!(
        cfg["models"]["default_reasoning_effort"].as_str(),
        Some("xhigh")
    );
    assert!(cfg.get("mcp_servers").is_none() && cfg.get("model").is_none());
    // no MCP server may start but one muster's managed layer names (it names none)
    let managed: toml::Table =
        toml::from_str(&std::fs::read_to_string(lh.join("managed_config.toml")).unwrap()).unwrap();
    for k in ["allow_managed_mcp_servers_only", "allow_managed_hooks_only"] {
        assert_eq!(managed[k].as_bool(), Some(true), "{k}");
    }
    for f in ["config.toml", "managed_config.toml"] {
        assert_eq!(mode(&lh.join(f)), 0o600, "{f}");
    }
}

#[test]
fn a_custom_default_model_is_not_carried_into_the_lean_home() {
    let _g = serial();
    let cfg = home().join(".grok/config.toml");
    let old = std::fs::read_to_string(&cfg).unwrap();
    std::fs::write(
        &cfg,
        "[models]\ndefault = \"rocco/m\"\n\n[model.\"rocco/m\"]\nmodel = \"m\"\n",
    )
    .unwrap();
    let r = try_plan("lean", "grok-4.7");
    std::fs::write(&cfg, old).unwrap();
    r.unwrap();
    let t: toml::Table =
        toml::from_str(&std::fs::read_to_string(lean_home().join("config.toml")).unwrap()).unwrap();
    assert!(t.get("models").and_then(|m| m.get("default")).is_none());
}

#[test]
fn a_planted_entry_in_musters_grok_home_refuses_the_launch() {
    let _g = serial();
    try_plan("lean", "grok-4.7").unwrap();
    let lh = lean_home();
    for name in ["plugins", "skills", "auth.json", "requirements.toml"] {
        let p = lh.join(name);
        if name.contains('.') {
            std::fs::write(&p, "FAKE-TOKEN-1").unwrap();
        } else {
            std::fs::create_dir_all(p.join("x")).unwrap();
        }
        let e = try_plan("lean", "grok-4.7").err().map(|e| format!("{e:#}"));
        if name.contains('.') {
            std::fs::remove_file(&p).unwrap();
        } else {
            std::fs::remove_dir_all(&p).unwrap();
        }
        let e = e.unwrap_or_else(|| panic!("a planted {name} was accepted"));
        assert!(e.contains(name) && e.contains("nothing was started"), "{e}");
        assert!(!e.contains("FAKE-TOKEN-1"), "{e}");
    }
    try_plan("lean", "grok-4.7").unwrap();
}

#[test]
fn a_symlink_planted_as_the_config_is_replaced_never_followed() {
    let _g = serial();
    try_plan("lean", "grok-4.7").unwrap();
    let lh = lean_home();
    let outside = home().join("outside.toml");
    std::fs::write(&outside, "keep").unwrap();
    for f in ["config.toml", "managed_config.toml"] {
        std::fs::remove_file(lh.join(f)).unwrap();
        std::os::unix::fs::symlink(&outside, lh.join(f)).unwrap();
    }
    try_plan("lean", "grok-4.7").unwrap();
    for f in ["config.toml", "managed_config.toml"] {
        let m = std::fs::symlink_metadata(lh.join(f)).unwrap();
        assert!(m.file_type().is_file(), "{f} is a regular file again");
    }
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
}

#[test]
fn musters_grok_home_must_be_a_private_directory_of_yours() {
    let _g = serial();
    try_plan("lean", "grok-4.7").unwrap();
    let lh = lean_home();
    // looser bits are tightened
    std::fs::set_permissions(&lh, std::fs::Permissions::from_mode(0o755)).unwrap();
    try_plan("lean", "grok-4.7").unwrap();
    assert_eq!(mode(&lh), 0o700);
    // a symlink in its place (to a folder someone prepared) is refused, and nothing is written
    let elsewhere = home().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    let moved = lh.with_file_name("grok-home.moved");
    std::fs::rename(&lh, &moved).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &lh).unwrap();
    let e = try_plan("lean", "grok-4.7").err().map(|e| format!("{e:#}"));
    std::fs::remove_file(&lh).unwrap();
    std::fs::rename(&moved, &lh).unwrap();
    let e = e.expect("a symlinked Grok home was accepted");
    assert!(e.contains("nothing was started"), "{e}");
    assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
}

#[test]
fn the_lean_build_never_points_grok_at_its_own_home_for_the_login() {
    // A Grok started by a lean Grok's shell sees GROK_HOME = muster's Grok home: that is not the
    // user's Grok home, and the login must never be looked for (or created) there.
    let _g = serial();
    try_plan("lean", "grok-4.7").unwrap();
    let lh = lean_home();
    for (k, v) in [
        ("GROK_HOME", lh.clone()),
        ("GROK_AUTH_PATH", lh.join("auth.json")),
    ] {
        std::env::set_var(k, &v);
        let e = try_plan("lean", "grok-4.7").err().map(|e| format!("{e:#}"));
        std::env::remove_var(k);
        let e = e.unwrap_or_else(|| panic!("{k} inside muster's Grok home was accepted"));
        assert!(e.contains("nothing was started"), "{e}");
    }
}

#[test]
fn a_users_own_grok_home_and_login_path_are_honoured() {
    let _g = serial();
    let alt = home().join("alt-grok");
    std::fs::create_dir_all(&alt).unwrap();
    std::fs::write(alt.join("agent_id"), "not an id; rm -rf /\n").unwrap();
    std::env::set_var("GROK_HOME", &alt);
    let a = try_plan("lean", "grok-4.7");
    std::env::set_var("GROK_AUTH_PATH", home().join("elsewhere-login.json"));
    let b = try_plan("lean", "grok-4.7");
    std::env::remove_var("GROK_HOME");
    std::env::remove_var("GROK_AUTH_PATH");
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(
        env_of(&a, "GROK_AUTH_PATH"),
        Some(alt.join("auth.json").to_string_lossy().into_owned())
    );
    // an agent id file that is not an id is not passed on
    assert_eq!(env_of(&a, "GROK_AGENT_ID"), None);
    assert_eq!(
        env_of(&b, "GROK_AUTH_PATH"),
        Some(
            home()
                .join("elsewhere-login.json")
                .to_string_lossy()
                .into_owned()
        )
    );
    // the lean home is still muster's
    assert_eq!(
        env_of(&b, "GROK_HOME"),
        Some(lean_home().to_string_lossy().into_owned())
    );
}

#[test]
fn the_lean_build_runs_only_on_groks_own_plan_routes() {
    // Gateway routes reach their models through entries in the user's ~/.grok/config.toml,
    // which the lean home does not have.
    let _g = serial();
    let e = try_plan("lean", "claude-nearai-gw-model")
        .err()
        .map(|e| format!("{e:#}"))
        .expect("a gateway route on the lean build was accepted");
    assert!(e.contains("lean") && e.contains("plan route"), "{e}");
}

#[test]
fn the_default_build_is_unchanged() {
    let _g = serial();
    let p = try_plan("default", "grok-4.7").unwrap();
    for k in ["GROK_HOME", "GROK_AUTH_PATH", "GROK_AGENT_ID"] {
        assert_eq!(env_of(&p, k), None, "{k}");
    }
    let m = Registry::builtin().unwrap();
    let g = m.get("grok").unwrap();
    assert_eq!(g.builds[0].name, "default", "default stays the first build");
    let lean = g
        .builds
        .iter()
        .find(|b| grokhome::is_lean(&g.name, &b.name))
        .expect("the manifest lists the lean build");
    // `muster probe` starts a build without muster's Grok home, so it would probe the wrong thing
    assert!(!lean.probe);
    assert!(!lean.description.is_empty());
}
