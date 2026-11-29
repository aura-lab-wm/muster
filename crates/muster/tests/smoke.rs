//! Cross-platform CLI checks: no shell scripts, no signals. These run on macOS, Linux and
//! Windows in CI.

use std::path::Path;
use std::process::Command;

fn muster(home: &std::path::Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
    c.env("MUSTER_HOME", home);
    // never read the real Codex account from a test (no app-server is started)
    c.env("MUSTER_CODEX_RATE_LIMITS", "off");
    c
}

#[test]
fn agents_json_lists_the_nine_agents_on_every_os() {
    let home = tempfile::tempdir().unwrap();
    let o = muster(home.path())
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
fn muster_home_is_the_state_dir_and_the_home_resolves() {
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("MUSTER_HOME", home.path());
    assert_eq!(muster_core::paths::muster_home(), home.path());
    std::env::remove_var("MUSTER_HOME");
    assert!(muster_core::paths::muster_home().ends_with(".muster"));
    assert!(muster_core::paths::home().is_absolute());
}

#[test]
fn money_json_is_the_api_document_and_reconciles_on_every_os() {
    let home = tempfile::tempdir().unwrap();
    for since in ["today", "7d"] {
        let o = muster(home.path())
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
    let o = muster(home.path())
        .args(["money", "--since", "forever"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let o = muster(home.path()).arg("money").output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).starts_with("Charged today:"));
}

#[test]
fn projects_cli_lists_adds_renames_removes_and_validates_on_every_os() {
    let home = tempfile::tempdir().unwrap();
    let ws = tempfile::tempdir().unwrap();
    let dir = ws.path().join("visible-cache-student");
    std::fs::create_dir(&dir).unwrap();

    // Empty list via `muster projects --json` and `muster projects list --json`.
    for args in [
        &["projects", "--json"][..],
        &["projects", "list", "--json"][..],
    ] {
        let o = muster(home.path()).args(args).output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["projects"], serde_json::json!([]));
    }

    // Add without `--name` uses basename.
    let o = muster(home.path())
        .args(["projects", "add", dir.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let added: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(added["project"]["name"], "visible-cache-student");
    assert_eq!(added["projects"].as_array().map(Vec::len), Some(1));

    // Re-add with `--name` updates display name cleanly.
    let o = muster(home.path())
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

    // Plain `muster projects` prints the display name and canonical path.
    let o = muster(home.path()).arg("projects").output().unwrap();
    assert!(o.status.success());
    let plain = String::from_utf8_lossy(&o.stdout);
    assert!(plain.contains("Cache Student"), "{plain}");

    // Delete folder on disk, then `muster projects remove` still removes it.
    std::fs::remove_dir(&dir).unwrap();
    let o = muster(home.path())
        .args(["projects", "remove", dir.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let removed: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(removed["removed"], true);
    assert_eq!(removed["projects"], serde_json::json!([]));

    // Adding a missing folder exits with code 2.
    let o = muster(home.path())
        .args(["projects", "add", dir.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
}

/// `partita` and `aura` are `muster` under its earlier names: the same version, help, documents, errors and exit
/// codes, and every one of them names `muster`.
#[test]
fn the_alias_binaries_run_exactly_as_muster() {
    let home = tempfile::tempdir().unwrap();
    let run = |bin: &str, args: &[&str]| {
        Command::new(bin)
            .env("MUSTER_HOME", home.path())
            .env("MUSTER_CODEX_RATE_LIMITS", "off")
            .args(args)
            .output()
            .unwrap()
    };
    let muster = env!("CARGO_BIN_EXE_muster");
    for alias in [env!("CARGO_BIN_EXE_partita"), env!("CARGO_BIN_EXE_aura")] {
        alias_matches(&run, muster, alias);
    }
    let version = String::from_utf8_lossy(&run(muster, &["--version"]).stdout).into_owned();
    assert!(version.starts_with("muster "), "{version}");
    let help = String::from_utf8_lossy(&run(muster, &["--help"]).stdout).into_owned();
    assert!(help.contains("Usage: muster"), "{help}");
    let e = run(muster, &["sessions", "show", "0000"]);
    let err = String::from_utf8_lossy(&e.stderr).into_owned();
    assert_eq!(e.status.code(), Some(2), "{err}");
    assert!(
        err.starts_with("muster: ") && err.contains("`muster sessions`"),
        "{err}"
    );
}

fn alias_matches(run: &dyn Fn(&str, &[&str]) -> std::process::Output, muster: &str, alias: &str) {
    let cases: [&[&str]; 5] = [
        &["--version"],
        &["--help"],
        &["sessions", "--json"],
        &["money", "--since", "forever"],
        &["sessions", "show", "0000"],
    ];
    for args in cases {
        let (p, a) = (run(alias, args), run(muster, args));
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
}

/// The state folder of the earlier name is moved on the first start: `~/.aura-ai` becomes
/// `~/.muster`, its files come along, one line is logged, and the old folder is not left behind.
/// Both folders present: `~/.muster` is used and `~/.aura-ai` is left alone. The user home is a
/// private temp folder; the real one is never touched.
#[test]
fn the_old_state_folder_is_moved_once_and_never_deleted() {
    let run = |user: &Path| {
        Command::new(env!("CARGO_BIN_EXE_muster"))
            .env("HOME", user)
            .env("USERPROFILE", user)
            .env_remove("MUSTER_HOME")
            .env_remove("AURA_HOME")
            .env("MUSTER_CODEX_RATE_LIMITS", "off")
            .args(["sessions", "--json"])
            .output()
            .unwrap()
    };
    let user = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(user.path().join(".aura-ai")).unwrap();
    std::fs::write(user.path().join(".aura-ai/marker.txt"), "kept").unwrap();
    let o = run(user.path());
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    assert_eq!(err.matches("moved ").count(), 1, "{err}");
    assert!(!user.path().join(".aura-ai").exists());
    assert_eq!(
        std::fs::read_to_string(user.path().join(".muster/marker.txt")).unwrap(),
        "kept"
    );
    // The second start says nothing.
    let o = run(user.path());
    assert!(!String::from_utf8_lossy(&o.stderr).contains("moved "));

    let both = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(both.path().join(".aura-ai")).unwrap();
    std::fs::write(both.path().join(".aura-ai/old.txt"), "old").unwrap();
    std::fs::create_dir_all(both.path().join(".muster")).unwrap();
    let o = run(both.path());
    assert!(o.status.success());
    assert!(both.path().join(".aura-ai/old.txt").exists());
    assert!(!both.path().join(".muster/old.txt").exists());
}

/// `MUSTER_HOME` names the state folder; for one release `AURA_HOME` does when it is unset, and
/// `MUSTER_HOME` wins when both are set. Neither is migrated or created under the user home.
#[test]
fn the_state_folder_variable_has_both_names() {
    let user = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let sessions = |envs: &[(&str, &Path)]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
        c.env("HOME", user.path())
            .env("USERPROFILE", user.path())
            .env_remove("MUSTER_HOME")
            .env_remove("AURA_HOME")
            .env("MUSTER_CODEX_RATE_LIMITS", "off")
            .args(["sessions", "--json"]);
        for (k, v) in envs {
            c.env(k, v);
        }
        let o = c.output().unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        o
    };
    // The session ledger is read from the folder the variable names: a launch row there is listed.
    let id = "22222222-2222-4222-8222-222222222222";
    let row = serde_json::json!({"schema": "muster.launch.v1", "phase": "end", "session": id,
        "agent": "claude", "build": "default", "route": null, "billing": "plan", "cwd": "/x",
        "start": "2026-11-01T10:00:00Z", "end": "2026-11-01T10:05:00Z", "exit": {"code": 0}});
    let listed = |o: &std::process::Output| String::from_utf8_lossy(&o.stdout).contains(id);
    assert!(!listed(&sessions(&[("MUSTER_HOME", state.path())])));
    std::fs::write(state.path().join("launches.jsonl"), format!("{row}\n")).unwrap();
    assert!(listed(&sessions(&[("MUSTER_HOME", state.path())])));
    assert!(listed(&sessions(&[("AURA_HOME", state.path())])));
    let other = tempfile::tempdir().unwrap();
    assert!(!listed(&sessions(&[
        ("MUSTER_HOME", other.path()),
        ("AURA_HOME", state.path())
    ])));
    assert!(!user.path().join(".muster").exists());
}
