//! `muster run codex --json` streams Codex's own context reports (`context_usage`, from
//! `thread/tokenUsage/updated`, `mcpServerStatus/list`, `skills/list`, `config/read` and
//! `thread/start`), against the fake Codex in its `ctx` mode (shapes of codex-cli 0.167.2, fake
//! values); `muster run codex` never starts the real Codex here.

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
    let o = Command::new(env!("CARGO_BIN_EXE_muster"))
        .env("MUSTER_HOME", home.path())
        .env("MUSTER_CODEX_RATE_LIMITS", "off")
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
    // 2 enabled skills; 3 when the `skills/changed` the fake sends after the turn was answered
    // before the turn's snapshot went out (that snapshot waits for answers in flight)
    let skills = last["skills"]["count"].as_u64().unwrap();
    assert!(skills == 2 || skills == 3, "{skills}");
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

/// `muster chat codex`: `{"type":"context_usage"}` on stdin asks the live Codex again for its MCP
/// status and skills (no turn) and a fresh snapshot follows.
#[test]
fn chat_context_usage_asks_codex_again() {
    use std::io::{BufRead, BufReader, Write};
    let home = tempfile::tempdir().unwrap();
    let log = home.path().join("codex.log");
    let py = if cfg!(windows) { "python" } else { "python3" };
    let argv = serde_json::json!([py, fixture("agent_codex.py"), "ctx", log]).to_string();
    let mut child = Command::new(env!("CARGO_BIN_EXE_muster"))
        .env("MUSTER_HOME", home.path())
        .env("MUSTER_CODEX_RATE_LIMITS", "off")
        .args(["chat", "codex", "--json", "--cwd"])
        .arg(home.path())
        .args(["--test-argv", &argv])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    let stdout = child.stdout.take().unwrap();
    std::thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&l) {
                let _ = tx.send(v);
            }
        }
    });
    // never hangs: an muster that reports no snapshot fails here after 20 s
    let next_ctx = || -> Value {
        loop {
            let v = rx
                .recv_timeout(std::time::Duration::from_secs(20))
                .expect("no context_usage event in 20 s");
            if v["type"] == "context_usage" {
                return v;
            }
        }
    };
    let first = next_ctx();
    assert_eq!(first["snapshot"]["turn"], 0);
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{}", serde_json::json!({"type": "context_usage"})).unwrap();
    let again = next_ctx();
    assert_eq!(again["snapshot"]["mcp"]["servers"][0]["tools"], 2);
    drop(stdin);
    assert!(child.wait().unwrap().success());
    let sent = std::fs::read_to_string(&log).unwrap();
    let lists = sent
        .lines()
        .filter(|l| l.contains("\"mcpServerStatus/list\""))
        .count();
    assert_eq!(lists, 4, "two pages, asked twice");
    assert!(!sent.contains("\"turn/start\""));
}
