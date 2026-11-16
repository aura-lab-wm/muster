//! Cross-platform CLI checks: no shell scripts, no signals. These run on macOS, Linux and
//! Windows in CI.

use std::process::Command;

fn aura(home: &std::path::Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_aura"));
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
