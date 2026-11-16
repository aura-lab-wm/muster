//! The binary, end to end, with fake tools standing in for rocco-agents and agent-patcher.
//!
//! Unix only by nature: the fake tools are `#!/bin/sh` scripts with POSIX test syntax. The
//! cross-platform CLI checks live in `smoke.rs`.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn aura() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_aura"));
    c.env(
        "AURA_HOME",
        std::env::temp_dir().join(format!("aura-cli-{}", std::process::id())),
    );
    // never read the real Codex account from a test (no app-server is started)
    c.env("AURA_CODEX_RATE_LIMITS", "off");
    c
}

fn script(dir: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

const CATALOG: &str = r#"{"count":3,"models":[
 {"id":"claude-rocco-qwen3.8-27b","group":"rocco","label":"x","ctx":131072,"vision":false,"reasoning":true,"cost_per_token":{"in":null,"out":null,"cache_read":null},"billing":"local","api_base":"127.0.0.1:8003","upstream":"openai/q"},
 {"id":"claude-nearai-BANNEDX","group":"NEAR","label":"x","ctx":1,"vision":false,"reasoning":false,"cost_per_token":{"in":1e-7,"out":1e-6,"cache_read":null},"billing":"metered","api_base":"cloud-api.near.ai","upstream":"custom/BANNEDX"},
 {"id":"glm-5.2:cloud","group":"Ollama cloud","label":"x","ctx":200000,"vision":false,"reasoning":false,"cost_per_token":{"in":null,"out":null,"cache_read":null},"billing":"cloud","api_base":"127.0.0.1:11434","upstream":"ollama/glm"}]}"#;

fn run_json(c: &mut Command) -> serde_json::Value {
    let o = c.output().unwrap();
    assert!(
        o.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice(&o.stdout)
        .unwrap_or_else(|e| panic!("not JSON: {e}\n{}", String::from_utf8_lossy(&o.stdout)))
}

#[test]
fn routes_json_uses_rocco_agents_and_drops_banned_rows() {
    let d = tempfile::tempdir().unwrap();
    let banned = aura_core::denylist::BANNED_FAMILY;
    let cat = CATALOG.replace("BANNEDX", &format!("{banned}-v4"));
    std::fs::write(d.path().join("cat.json"), &cat).unwrap();
    let ra = script(
        d.path(),
        "rocco-agents",
        &format!(
            "[ \"$1 $2\" = \"catalog --json\" ] || exit 9\ncat {}",
            d.path().join("cat.json").display()
        ),
    );
    let v = run_json(
        aura()
            .env("AURA_ROCCO_AGENTS", ra)
            .args(["routes", "--json"]),
    );
    assert_eq!(v["gateway"]["models"], 3);
    assert_eq!(v["banned_ids"], 0);
    assert!(!aura_core::denylist::is_banned(&v.to_string()));
    let claude = v["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent"] == "claude")
        .unwrap();
    assert_eq!(claude["plan_routes"], 6); // five picker routes plus the friendly haiku-5.5 alias
    assert_eq!(claude["gateway_routes"], 2);
    assert_eq!(claude["banned_routes_dropped"], 1);
    let labels: Vec<_> = claude["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["label"].as_str().unwrap().to_string())
        .collect();
    assert!(
        labels.contains(&"Claude Code · Qwen3.8 27B · rocco".to_string()),
        "{labels:?}"
    );
    let agy = v["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent"] == "agy")
        .unwrap();
    assert_eq!(agy["gateway_routes"], 0);
}

#[test]
fn routes_reports_an_unavailable_catalogue_without_failing() {
    let d = tempfile::tempdir().unwrap();
    let ra = script(
        d.path(),
        "rocco-agents",
        "echo 'rocco-agents: no key' >&2; exit 1",
    );
    let v = run_json(
        aura()
            .env("AURA_ROCCO_AGENTS", ra)
            .args(["routes", "--json"]),
    );
    assert!(v["gateway"]["error"].as_str().unwrap().contains("failed"));
    assert_eq!(v["gateway"]["models"], 0);
}

#[test]
fn agents_json_has_nine_agents_and_parses_patch_state() {
    let d = tempfile::tempdir().unwrap();
    let ap = script(d.path(), "agent-patcher", "echo 'claude stock 2.1.325 binary 2.1.326, tweakcc record 2.1.325'\necho 'codex patched 0.1 cxstatusline'\necho 'meter  x'");
    let v = run_json(
        aura()
            .env("AURA_AGENT_PATCHER", ap)
            .args(["agents", "--json"]),
    );
    assert_eq!(v["total"], 9);
    let names: Vec<_> = v["agents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        ["claude", "codex", "grok", "agy", "qwen", "kimi", "dsh", "copilot", "muse"]
    );
    let claude = &v["agents"][0];
    assert_eq!(claude["patch"]["state"], "stock");
    assert!(claude["patch"]["drift"]
        .as_str()
        .unwrap()
        .contains("differs"));
    assert_eq!(claude["builds"].as_array().unwrap().len(), 5);
    assert_eq!(v["agents"][1]["patch"]["state"], "patched");
}

#[test]
fn doctor_json_is_banned_free_and_complete() {
    let v = run_json(aura().args(["doctor", "--json"]));
    assert_eq!(v["agents"].as_array().unwrap().len(), 9);
    assert_eq!(v["summary"]["banned_ids"], 0);
    assert!(v["services"]["hub"]["addr"].is_string());
    assert!(!aura_core::denylist::is_banned(&v.to_string()));
}

#[test]
fn probe_needs_an_agent_or_all() {
    let o = aura().arg("probe").output().unwrap();
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn probe_of_an_unknown_agent_is_reported_not_run() {
    let v = run_json(aura().args(["probe", "nope", "--json", "--no-save"]));
    assert_eq!(v["sheets"][0]["status"], "unknown_agent");
}

#[test]
fn accounts_json_reads_identity_fields_from_a_fake_home_and_never_a_secret() {
    let d = tempfile::tempdir().unwrap();
    let secret = "FAKE-SECRET-VALUE-0000";
    std::fs::write(
        d.path().join(".claude.json"),
        format!(r#"{{"oauthAccount":{{"emailAddress":"zed@example.test","displayName":"Zed","planDisplayName":"Max"}},"primaryApiKey":"{secret}"}}"#),
    )
    .unwrap();
    std::fs::create_dir_all(d.path().join(".gemini")).unwrap();
    std::fs::write(
        d.path().join(".gemini/google_accounts.json"),
        r#"{"active":"g@example.test","old":[]}"#,
    )
    .unwrap();
    let run = |extra: &[&str]| {
        let o = aura()
            .env("HOME", d.path())
            .env("PATH", "/usr/bin:/bin")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .args(["accounts", "--json"])
            .args(extra)
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8(o.stdout).unwrap()
    };
    // masked by default, the JSON too: no full address, no key made of one
    let text = run(&[]);
    assert!(!text.contains(secret));
    for full in ["zed@example.test", "g@example.test\""] {
        assert!(!text.contains(full), "{full} in the default output");
    }
    // --reveal shows the addresses; the keys stay the same
    let shown = run(&["--reveal"]);
    assert!(!shown.contains(secret));
    let full: serde_json::Value = serde_json::from_str(&shown).unwrap();
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let claude = v["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent"] == "claude")
        .unwrap();
    let max = claude["builds"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["build"] == "max")
        .unwrap();
    assert_eq!(max["kind"], "account");
    assert_eq!(max["account"]["email"], "z***@example.test");
    assert_eq!(max["account"]["label"], "Zed (Max)");
    let max_full = full["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent"] == "claude")
        .and_then(|a| a["builds"].as_array()?.iter().find(|b| b["build"] == "max"))
        .unwrap();
    assert_eq!(max_full["account"]["email"], "zed@example.test");
    assert_eq!(max_full["account"]["key"], max["account"]["key"]);
    assert!(!max["account"]["key"].as_str().unwrap().contains('@'));
    let mut keys: Vec<&str> = max["account"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["email", "key", "label", "name", "org", "plan"]);
    let gem = v["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent"] == "agy")
        .unwrap();
    // Antigravity has no token file of its own here: the shared Google account is its account
    assert_eq!(gem["builds"][0]["account"]["email"], "g***@example.test");
    // the hub is not installed in this fake home: reported, not invented
    assert_eq!(v["hub"]["accounts"].as_array().unwrap().len(), 0);
}
