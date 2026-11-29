//! Cross-platform CLI checks: no shell scripts, no signals. These run on macOS, Linux and
//! Windows in CI.

use std::process::Command;

fn aura(home: &std::path::Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_partita"));
    c.env("AURA_HOME", home);
    // never read the real Codex account from a test (no app-server is started)
    c.env("AURA_CODEX_RATE_LIMITS", "off");
    c
}

#[test]
fn agents_json_lists_the_nine_agents_on_every_os() {
    let home = tempfile::tempdir().unwrap();
    let o = aura(home.path())
        .args(["agents", "--json"])
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["agents"].as_array().map(Vec::len), Some(9), "{v}");
}

#[test]
fn aura_home_is_the_state_dir_and_the_home_resolves() {
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("AURA_HOME", home.path());
    assert_eq!(aura_core::paths::aura_home(), home.path());
    std::env::remove_var("AURA_HOME");
    assert!(aura_core::paths::aura_home().ends_with(".aura-ai"));
    assert!(aura_core::paths::home().is_absolute());
}

#[test]
fn money_json_is_the_api_document_and_reconciles_on_every_os() {
    let home = tempfile::tempdir().unwrap();
    for since in ["today", "7d"] {
        let o = aura(home.path())
            .args(["money", "--since", since, "--json"])
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["since"], since);
        assert_eq!(v["charged"]["reconciled"], true, "{v}");
        assert_eq!(v["history"]["days"].as_array().map(Vec::len), Some(7));
        assert!(v["source_details"].is_array());
    }
    let o = aura(home.path())
        .args(["money", "--since", "forever"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let o = aura(home.path()).arg("money").output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("Charged today:"));
}

#[test]
fn projects_cli_lists_adds_renames_removes_and_validates_on_every_os() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let dir = ws.path().join("visible-cache-student");
    std::fs::create_dir(&dir).unwrap();

    // Empty list via `aura projects --json` and `aura projects list --json`.
    for args in [
        &["projects", "--json"][..],
        &["projects", "list", "--json"][..],
    ] {
        let o = aura(home.path()).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["projects"], serde_json::json!([]));
    }

    // Add without `--name` uses basename.
    let o = aura(home.path())
        .args(["projects", "add", dir.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let added: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(added["project"]["name"], "visible-cache-student");
    assert_eq!(added["projects"].as_array().map(Vec::len), Some(1));

    // Re-add with `--name` updates display name cleanly.
    let o = aura(home.path())
        .args([
            "projects",
            "add",
            dir.to_str().unwrap(),
            "--name",
            "Cache Student",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let renamed: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(renamed["project"]["name"], "Cache Student");
    assert_eq!(renamed["projects"].as_array().map(Vec::len), Some(1));

    // Plain `aura projects` prints the display name and canonical path.
    let o = aura(home.path()).arg("projects").output().unwrap();
    assert!(o.status.success());
    let plain = String::from_utf8_lossy(&o.stdout);
    assert!(plain.contains("Cache Student"), "{plain}");

    // Delete folder on disk, then `aura projects remove` still removes it.
    std::fs::remove_dir(&dir).unwrap();
    let o = aura(home.path())
        .args(["projects", "remove", dir.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let removed: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(removed["removed"], true);
    assert_eq!(removed["projects"], serde_json::json!([]));

    // Adding a missing folder exits with code 2.
    let o = aura(home.path())
        .args(["projects", "add", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
}

/// `aura` is `partita` under its earlier name: the same version, help, documents, errors and exit
/// codes, and every one of them names `partita`.
#[test]
fn the_aura_alias_runs_exactly_as_partita() {
    let home = tempfile::tempdir().unwrap();
    let run = |bin: &str, args: &[&str]| {
        Command::new(bin)
            .env("AURA_HOME", home.path())
            .env("AURA_CODEX_RATE_LIMITS", "off")
            .args(args)
            .output()
            .unwrap()
    };
    let (partita, aura) = (env!("CARGO_BIN_EXE_partita"), env!("CARGO_BIN_EXE_aura"));
    let cases: [&[&str]; 5] = [
        &["--version"],
        &["--help"],
        &["sessions", "--json"],
        &["money", "--since", "forever"],
        &["sessions", "show", "0000"],
    ];
    for args in cases {
        let (p, a) = (run(partita, args), run(aura, args));
        assert_eq!(p.status.code(), a.status.code(), "{args:?}");
        assert_eq!(
            String::from_utf8_lossy(&p.stdout),
            String::from_utf8_lossy(&a.stdout),
            "{args:?}"
        );
        assert_eq!(
            String::from_utf8_lossy(&p.stderr),
            String::from_utf8_lossy(&a.stderr),
            "{args:?}"
        );
    }
    let version = String::from_utf8_lossy(&run(aura, &["--version"]).stdout).into_owned();
    assert!(version.starts_with("partita "), "{version}");
    let help = String::from_utf8_lossy(&run(aura, &["--help"]).stdout).into_owned();
    assert!(help.contains("Usage: partita"), "{help}");
    let e = run(aura, &["sessions", "show", "0000"]);
    let err = String::from_utf8_lossy(&e.stderr).into_owned();
    assert_eq!(e.status.code(), Some(2), "{err}");
    assert!(
        err.starts_with("partita: ") && err.contains("`partita sessions`"),
        "{err}"
    );
}
