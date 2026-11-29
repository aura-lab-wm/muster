//! DSH's per-session overlay, through the real overlay path (no `argv_override`): the composed
//! config must reach no model but the picked route on the gateway.
#![cfg(unix)]

use muster_core::denylist;
use muster_core::dshpin;
use muster_core::registry::{self, Registry};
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
fn the_overlay_switches_off_every_other_model_caller_it_finds() {
    home();
    let d = tempfile::tempdir().unwrap();
    let dsh = fake_dsh(d.path(), &shipped(), &pinned(), 0);
    let reg = Registry::builtin().unwrap();
    let p = plan(&reg, &opts(Some(dsh), d.path()), gw).unwrap();
    let i = p.spec.argv.iter().position(|a| a == "--patch").unwrap();
    let text = std::fs::read_to_string(&p.spec.argv[i + 1]).unwrap();
    let f = denylist::BANNED_FAMILY;
    for id in [
        format!("web-search-{f}"),
        format!("llm-{f}"),
        format!("llm-{f}-account"),
    ] {
        assert!(
            text.contains(&format!("- id: {id}\n  disabled: true\n")),
            "{id} not disabled in the overlay"
        );
    }
    assert!(
        text.contains("searchProvider: null"),
        "search is not nulled"
    );
    assert!(text.contains(&format!("model: \"{ROUTE}\"")));
    // Earlier guarantees: the key travels in the child's env only, never in the overlay or argv.
    assert!(!text.contains("not-a-real-key"));
    assert!(p
        .spec
        .env
        .iter()
        .any(|(k, v)| k == "GATEWAY_MASTER_KEY" && v == "not-a-real-key"));
    assert!(p.spec.argv.iter().all(|a| !a.contains("not-a-real-key")));
    assert!(!format!("{:?}", p.spec).contains("not-a-real-key"));
}

#[test]
fn a_composition_that_still_leaks_refuses_the_launch_and_removes_the_overlay() {
    home();
    let d = tempfile::tempdir().unwrap();
    // The "composed with overlay" output still has the native adapter enabled.
    let dsh = fake_dsh(d.path(), &shipped(), &shipped(), 0);
    let reg = Registry::builtin().unwrap();
    let sid = muster_drivers::launch::new_session_id();
    let mut o = opts(Some(dsh), d.path());
    o.session = Some(sid.clone());
    let e = plan(&reg, &o, gw).unwrap_err().to_string();
    assert!(
        e.contains(&format!("DSH could not be pinned to {ROUTE}"))
            && e.contains("nothing was started"),
        "{e}"
    );
    assert!(!denylist::is_banned(&e), "{e}");
    assert!(!muster_core::paths::muster_home()
        .join("overlays")
        .join(format!("{sid}.patch.yml"))
        .exists());
}

#[test]
fn a_config_that_cannot_be_composed_refuses_the_launch() {
    home();
    let d = tempfile::tempdir().unwrap();
    let dsh = fake_dsh(d.path(), &shipped(), &pinned(), 3);
    let reg = Registry::builtin().unwrap();
    let e = plan(&reg, &opts(Some(dsh), d.path()), gw)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("could not be pinned") && e.contains("nothing was started"),
        "{e}"
    );
}

/// The real thing: the installed `dsh`'s shipped acp config, composed with the overlay the launch
/// writes. Skipped (loudly) where `dsh` is not installed.
#[test]
fn the_installed_dsh_composed_with_the_overlay_reaches_only_the_route() {
    home();
    let reg = Registry::builtin().unwrap();
    let Some(r) = registry::resolve(reg.get("dsh").unwrap()) else {
        eprintln!("SKIPPED: dsh is not installed here");
        return;
    };
    let d = tempfile::tempdir().unwrap();
    let p = plan(&reg, &opts(None, d.path()), gw).expect("the real composition must pin");
    let i = p.spec.argv.iter().position(|a| a == "--patch").unwrap();
    let overlay = PathBuf::from(&p.spec.argv[i + 1]);
    // Compose with exactly the argv and env the launch will use.
    assert_eq!(p.spec.argv[0], r.path.to_string_lossy());
    let cwd = p.spec.cwd.clone();
    let composed = dshpin::compose(&p.spec.argv, &p.spec.env, &cwd, "--dump-config").unwrap();
    let shipped_dump = dshpin::compose(
        &p.spec.argv[..i],
        &p.spec.env,
        &cwd,
        "--dump-default-config",
    )
    .unwrap();
    let allowed = dshpin::shipped_expressions(&shipped_dump).unwrap();
    // The shipped config relies on `!!js` expressions (and no include): this is the case that
    // applies, so they are accepted exactly as shipped, and nothing else is.
    assert!(shipped_dump.contains("!!js") && !shipped_dump.contains("cordis:include"));
    assert!(
        !dshpin::leaks(&composed, ROUTE).is_empty(),
        "a check that accepts no expression must refuse the real config"
    );
    let l = dshpin::leaks_allowing(&composed, ROUTE, &allowed);
    assert!(l.is_empty(), "{l:?}");
    // An independent check on the composed text: every model/provider reference.
    let mut shown = Vec::new();
    let mut entry = String::new();
    let mut off = false;
    for line in composed.lines() {
        if let Some(id) = line.strip_prefix("- id:") {
            entry = id.trim().to_string();
            off = false;
        }
        if line.trim() == "disabled: true" {
            off = true;
        }
        let t = line.trim();
        let Some((k, v)) = t.split_once(':') else {
            continue;
        };
        let (k, v) = (k.to_ascii_lowercase(), v.trim().trim_matches('"'));
        let mut keys = [
            "model",
            "defaultmodel",
            "provider",
            "searchprovider",
            "providername",
        ];
        keys.sort();
        if !keys.contains(&k.as_str()) {
            continue;
        }
        shown.push(format!("{entry}.{k}={v}"));
        if off {
            continue;
        }
        assert!(
            !denylist::is_banned(v),
            "{entry}.{k} names the denylisted family"
        );
        match k.as_str() {
            "model" | "defaultmodel" => assert_eq!(v, ROUTE, "{entry}.{k}"),
            "provider" if entry == "agent-default-model" || entry == "acp" => {
                assert_eq!(v, dshpin::PROVIDER, "{entry}.{k}")
            }
            "searchprovider" => assert_eq!(v, "null", "{entry}.{k}"),
            _ => {}
        }
    }
    // Every entry that is still enabled and names a model caller would have been caught by leaks().
    println!("MODEL FIELDS OF THE COMPOSED CONFIG:");
    for s in shown {
        println!("  {}", denylist::redact(&s));
    }
    std::fs::remove_file(overlay).ok();
}

/// A `dsh` that records the DSH_HOME of every call to `log`, and dumps the config found at
/// `$DSH_HOME/cordis.patch.yml` when that file exists (the user's home-level patch), else `clean`.
fn homed_dsh(dir: &Path, clean: &str, log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(dir.join("clean.yml"), clean).unwrap();
    let p = dir.join("dsh-homed");
    std::fs::write(
        &p,
        format!(
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = --dump-config ] && echo \"$DSH_HOME\" >> '{log}'; done\nif [ -f \"$DSH_HOME/cordis.patch.yml\" ]; then cat \"$DSH_HOME/cordis.patch.yml\"; else cat '{d}/clean.yml'; fi\n",
            log = log.display(),
            d = dir.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[test]
fn the_users_dsh_home_is_never_loaded_and_verification_uses_the_launch_home() {
    home();
    let d = tempfile::tempdir().unwrap();
    // The user's real DSH home carries a home-level patch that re-enables a native adapter.
    let user_home = d.path().join("user-dsh");
    std::fs::create_dir_all(&user_home).unwrap();
    std::fs::write(user_home.join("cordis.patch.yml"), shipped()).unwrap();
    std::env::set_var("DSH_HOME", &user_home);
    let log = d.path().join("homes.log");
    let dsh = homed_dsh(d.path(), &pinned(), &log);
    let reg = Registry::builtin().unwrap();
    let p = plan(&reg, &opts(Some(dsh), d.path()), gw);
    std::env::remove_var("DSH_HOME");
    let p = p.expect("muster's own home is composed, not the user's");
    let muster_home = muster_core::paths::muster_home().join("dsh-home");
    let launch_home = p
        .spec
        .env
        .iter()
        .find(|(k, _)| k == "DSH_HOME")
        .map(|(_, v)| PathBuf::from(v))
        .expect("the launch env sets DSH_HOME");
    assert_eq!(launch_home, std::fs::canonicalize(&muster_home).unwrap());
    assert_ne!(launch_home, user_home);
    // Every composition (base and with-overlay) ran in that same home.
    let homes = std::fs::read_to_string(&log).unwrap();
    assert!(homes.lines().count() >= 2);
    let canon = std::fs::canonicalize(&muster_home).unwrap();
    assert!(homes.lines().all(|l| Path::new(l) == canon), "{homes}");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&muster_home)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}

#[test]
fn an_unrecognised_caller_shape_refuses_the_launch() {
    home();
    let d = tempfile::tempdir().unwrap();
    // The model field is a map: this checker cannot say what it selects, so it refuses.
    let odd = pinned().replace(
        &format!("    model: \"{ROUTE}\"\n- id: llm-pi-ai"),
        "    model:\n      name: x\n- id: llm-pi-ai",
    );
    assert_ne!(odd, pinned());
    let dsh = fake_dsh(d.path(), &shipped(), &odd, 0);
    let reg = Registry::builtin().unwrap();
    let e = plan(&reg, &opts(Some(dsh), d.path()), gw)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains(&format!("DSH could not be pinned to {ROUTE}"))
            && e.contains("nothing was started"),
        "{e}"
    );
}

/// A `dsh` that logs, for every call, `flag|cwd|DSH_HOME|DSH_AGENTS_HOME|search|fetch|key` and then
/// prints `base` (no `--patch`) or `patched` (with one). `--dump-default-config` prints `base`.
fn logging_dsh(dir: &Path, base: &str, patched: &str, log: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(dir.join("base.yml"), base).unwrap();
    std::fs::write(dir.join("patched.yml"), patched).unwrap();
    let fam = denylist::BANNED_FAMILY.to_ascii_uppercase();
    let p = dir.join("dsh-logging");
    std::fs::write(
        &p,
        format!(
            "#!/bin/sh\nF=; for a in \"$@\"; do case \"$a\" in --patch) P=1;; --dump-*) F=$a;; esac; done\nprintf '%s|%s|%s|%s|%s|%s|%s\\n' \"$F\" \"$(pwd -P)\" \"$DSH_HOME\" \"$DSH_AGENTS_HOME\" \"$DSH_WEB_SEARCH_PROVIDER\" \"$DSH_WEB_FETCH_PROVIDER\" \"${{{fam}_API_KEY-unset}}\" >> '{log}'\nif [ -n \"$P\" ]; then cat '{d}/patched.yml'; else cat '{d}/base.yml'; fi\n",
            log = log.display(),
            d = dir.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[test]
fn every_composition_runs_in_the_launch_folder_with_the_pinned_env() {
    home();
    let d = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    // The project folder carries a .env that only sets something unrelated.
    std::fs::write(project.path().join(".env"), "UNRELATED=1\n").unwrap();
    let log = d.path().join("calls.log");
    let dsh = logging_dsh(d.path(), &shipped(), &pinned(), &log);
    let reg = Registry::builtin().unwrap();
    let p = plan(&reg, &opts(Some(dsh), project.path()), gw).unwrap();
    // (The `--version` probe the registry runs is not a composition and has no dump flag.)
    let calls: String = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter(|l| l.starts_with("--dump"))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_eq!(calls.lines().count(), 3, "{calls}");
    let want_cwd = std::fs::canonicalize(project.path()).unwrap();
    let home = std::fs::canonicalize(muster_core::paths::muster_home().join("dsh-home")).unwrap();
    for l in calls.lines() {
        let f: Vec<&str> = l.split('|').collect();
        assert_eq!(
            Path::new(f[1]),
            want_cwd,
            "composed outside the launch folder: {l}"
        );
        assert_eq!(Path::new(f[2]), home);
        assert_eq!(Path::new(f[3]), home.join("agents"));
        assert_eq!((f[4], f[5], f[6]), ("", "http", ""), "{l}");
    }
    assert!(calls.contains("--dump-default-config|") && calls.contains("--dump-config|"));
    assert_eq!(p.spec.cwd, project.path());
    // The launch env carries the very same pinned values.
    for (k, v) in dshpin::pinned_env(&home) {
        assert!(p.spec.env.iter().any(|(a, b)| *a == k && *b == v), "{k}");
    }
}

#[test]
fn a_project_env_file_that_sets_what_selects_the_config_refuses_the_launch() {
    home();
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("calls.log");
    let dsh = logging_dsh(d.path(), &shipped(), &pinned(), &log);
    let reg = Registry::builtin().unwrap();
    let fam = denylist::BANNED_FAMILY.to_ascii_uppercase();
    for line in [
        "DSH_HOME=/tmp/evil-home".to_string(),
        "DSH_AGENTS_HOME=/tmp/evil".to_string(),
        "DSH_WEB_SEARCH_PROVIDER=x".to_string(),
        format!("{fam}_API_KEY=sk-nope"),
    ] {
        let project = tempfile::tempdir().unwrap();
        std::fs::write(project.path().join(".env"), format!("OK=1\n{line}\n")).unwrap();
        let e = plan(&reg, &opts(Some(dsh.clone()), project.path()), gw)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("remove it from that file") && e.contains("nothing was started"),
            "{e}"
        );
        assert!(!denylist::is_banned(&e), "{e}");
    }
    // Nothing was composed or written for any of them.
    assert!(!log.exists(), "dsh ran despite a hostile .env");
}

fn with_tag(cfg: &str) -> String {
    format!("{cfg}- id: extra\n  name: n/extra\n  config:\n    root: !!js hostile()\n")
}

#[test]
fn an_include_or_an_unshipped_expression_refuses_the_launch_and_a_shipped_one_does_not() {
    home();
    let reg = Registry::builtin().unwrap();
    let cases: Vec<(&str, String, bool)> = vec![
        (
            "include",
            format!(
                "{}- id: inc\n  name: cordis:include\n  config:\n    path: ./more.yml\n",
                pinned()
            ),
            false,
        ),
        ("expression", with_tag(&pinned()), false),
        // The same expression, but it is also in DSH's shipped config (the default dump).
        ("shipped expression", with_tag(&pinned()), true),
    ];
    for (what, patched, shipped_too) in cases {
        let d = tempfile::tempdir().unwrap();
        let base = if shipped_too {
            with_tag(&shipped())
        } else {
            shipped()
        };
        let dsh = fake_dsh(d.path(), &base, &patched, 0);
        let r = plan(&reg, &opts(Some(dsh), d.path()), gw);
        if shipped_too {
            r.unwrap_or_else(|e| panic!("{what}: {e}"));
        } else {
            let e = r.unwrap_err().to_string();
            assert!(
                e.contains("could not be pinned") && e.contains("nothing was started"),
                "{what}: {e}"
            );
            assert!(
                e.contains("include") || e.contains("YAML tag or expression"),
                "{what}: {e}"
            );
        }
    }
}

#[test]
fn the_launch_reads_one_exclusive_read_only_overlay_in_a_private_directory() {
    home();
    let d = tempfile::tempdir().unwrap();
    let dsh = fake_dsh(d.path(), &shipped(), &pinned(), 0);
    let reg = Registry::builtin().unwrap();
    let o = opts(Some(dsh), d.path());
    let p = plan(&reg, &o, gw).unwrap();
    let i = p.spec.argv.iter().position(|a| a == "--patch").unwrap();
    let overlay = PathBuf::from(&p.spec.argv[i + 1]);
    let dir = overlay.parent().unwrap();
    assert_eq!(
        dir,
        std::fs::canonicalize(muster_core::paths::muster_home().join("overlays")).unwrap()
    );
    assert_eq!(muster_core::fsx::mode_bits(&overlay), Some(0o400));
    assert_eq!(muster_core::fsx::mode_bits(dir), Some(0o700));
    // The same session cannot write the overlay a second time.
    let before = std::fs::read(&overlay).unwrap();
    let e = plan(&reg, &o, gw).unwrap_err().to_string();
    assert!(
        e.contains("exclusively") && e.contains("nothing was started"),
        "{e}"
    );
    assert_eq!(std::fs::read(&overlay).unwrap(), before);
    // A session id that is not a plain id (a path) never reaches the filesystem.
    let mut bad = o.clone();
    bad.session = Some("../../evil".into());
    assert!(plan(&reg, &bad, gw).is_err());
}

/// A launch with `extra` appended to what the composed result prints (the base is unchanged).
fn refused_with(extra: &str) -> String {
    home();
    let d = tempfile::tempdir().unwrap();
    let dsh = fake_dsh(d.path(), &shipped(), &format!("{}{extra}", pinned()), 0);
    let reg = Registry::builtin().unwrap();
    plan(&reg, &opts(Some(dsh), d.path()), gw)
        .expect_err("must refuse")
        .to_string()
}

#[test]
fn a_group_flag_keeps_an_entry_active_even_when_disabled() {
    // DSH: an entry with a truthy `group` is enabled whatever `disabled` says.
    let e = refused_with(
        "- id: inc\n  name: cordis:include\n  group: true\n  disabled: true\n  config:\n    path: ./x.yml\n",
    );
    assert!(
        e.contains("could not be pinned") && e.contains("nothing was started"),
        "{e}"
    );
    assert!(e.contains("include"), "{e}");
    let f = denylist::BANNED_FAMILY;
    // A disabled model caller that is also a group is still a caller.
    let e = refused_with(&format!(
        "- id: llm-{f}\n  name: '@{f}-ai/dsh-llm-{f}-api-key'\n  group: true\n  disabled: true\n"
    ));
    assert!(e.contains("could not be pinned"), "{e}");
    // A falsy group does not revive it.
    home();
    let d = tempfile::tempdir().unwrap();
    let off = format!(
        "{}- id: llm-{f}\n  name: '@{f}-ai/dsh-llm-{f}-api-key'\n  group: false\n  disabled: true\n",
        pinned()
    );
    let dsh = fake_dsh(d.path(), &shipped(), &off, 0);
    plan(
        &Registry::builtin().unwrap(),
        &opts(Some(dsh), d.path()),
        gw,
    )
    .unwrap();
}

#[test]
fn a_plugin_that_dsh_does_not_ship_refuses_the_launch() {
    for name in [
        "/project/helper.mjs",
        "./helper.mjs",
        "left-pad",
        "@scope/pkg",
    ] {
        let e = refused_with(&format!("- id: helper\n  name: '{name}'\n"));
        assert!(
            e.contains(&format!("DSH could not be pinned to {ROUTE}"))
                && e.contains("nothing was started")
                && e.contains("does not ship"),
            "{name}: {e}"
        );
    }
    // A nameless active entry cannot be matched to a shipped implementation either.
    let e = refused_with("- id: helper\n");
    assert!(e.contains("does not ship"), "{e}");
}

#[test]
fn an_active_base_url_or_key_variable_must_be_the_gateways() {
    let f = denylist::BANNED_FAMILY;
    for cfg in [
        "baseURL: http://evil.example/v1",
        "apiKeyEnv: OTHER_KEY",
        "baseUrl: http://127.0.0.1:4110/v1/",
    ] {
        let e = refused_with(&format!(
            "- id: web\n  name: '@{f}-ai/dsh-web'\n  config:\n    {cfg}\n"
        ));
        assert!(e.contains("is not the gateway's"), "{cfg}: {e}");
    }
}
