//! `aura run codex --json` streams Codex's own context reports (`context_usage`, from
//! `thread/tokenUsage/updated`, `mcpServerStatus/list`, `skills/list`, `config/read` and
//! `thread/start`), against the fake Codex in its `ctx` mode (shapes of codex-cli 0.167.2, fake
//! values); `aura run codex` never starts the real Codex here.

use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

#[test]
fn run_json_streams_codex_s_own_context_reports() {
    let home = tempfile::tempdir().unwrap();
    let py = if cfg!(windows) { "python" } else { "python3" };
    let argv = serde_json::json!([py, fixture("agent_codex.py"), "ctx"]).to_string();
    let o = Command::new(env!("CARGO_BIN_EXE_aura"))
        .env("AURA_HOME", home.path())
        .env("AURA_CODEX_RATE_LIMITS", "off")
        .args(["run", "codex", "--json", "--prompt", "go", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let evs: Vec<Value> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let snaps: Vec<&Value> = evs
        .iter()
        .filter(|e| e["type"] == "context_usage")
        .map(|e| &e["snapshot"])
        .collect();
    let last = snaps
        .iter()
        .find(|s| s["turn"] == 1)
        .unwrap_or_else(|| panic!("{evs:?}"));
    assert_eq!(
        (last["total"].clone(), last["max"].clone()),
        (serde_json::json!(30_500), serde_json::json!(258_400))
    );
    assert_eq!(last["mcp"]["servers"][0]["name"], "fake docs");
    assert_eq!(last["mcp"]["servers"][0]["tools"], 2);
    assert_eq!(last["skills"]["count"], 2);
    assert_eq!(last["autocompact_threshold"], 200_000);
    assert_eq!(last["memory_files"].as_array().unwrap().len(), 2);
    // the turn's snapshot follows its turn end
    let end = evs.iter().position(|e| e["type"] == "turn_end").unwrap();
    let at = evs
        .iter()
        .position(|e| e["type"] == "context_usage" && e["snapshot"]["turn"] == 1)
        .unwrap();
    assert!(at > end);
    assert!(!String::from_utf8_lossy(&o.stdout).contains("FAKE-TOKEN-1"));
}
