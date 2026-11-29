//! The binary, end to end, with fake tools standing in for rocco-agents and agent-patcher.
//!
//! Unix only by nature: the fake tools are `#!/bin/sh` scripts with POSIX test syntax. The
//! cross-platform CLI checks live in `smoke.rs`.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;

fn muster() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_muster"));
    c.env(
        "MUSTER_HOME",
        std::env::temp_dir().join(format!("muster-cli-{}", std::process::id())),
    );
    // never read the real Codex account from a test (no app-server is started)
    c.env("MUSTER_CODEX_RATE_LIMITS", "off");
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
    let banned = muster_core::denylist::BANNED_FAMILY;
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
        muster()
            .env("MUSTER_ROCCO_AGENTS", ra)
            .args(["routes", "--json"]),
    );
    assert_eq!(v["gateway"]["models"], 3);
    assert_eq!(v["banned_ids"], 0);
    assert!(!muster_core::denylist::is_banned(&v.to_string()));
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
        muster()
            .env("MUSTER_ROCCO_AGENTS", ra)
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
        muster()
            .env("MUSTER_AGENT_PATCHER", ap)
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
    // the shipped registry has the stock build only; launchers of one machine come from the
    // user's overlay (see agents_and_routes_read_the_user_overlay)
    assert_eq!(claude["builds"].as_array().unwrap().len(), 1);
    assert_eq!(v["agents"][1]["patch"]["state"], "patched");
}

/// `<MUSTER_HOME>/agents.local.toml` adds a build, a binary location and a plan route to the
/// built-in manifests, for every command that reads the registry.
#[test]
fn agents_and_routes_read_the_user_overlay() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("muster-home");
    std::fs::create_dir_all(&home).unwrap();
    let launcher = script(d.path(), "my-claude-launcher", "exit 0");
    std::fs::write(
        home.join("agents.local.toml"),
        format!(
            r#"[agents.claude]
candidates = ["{bin}"]

[[agents.claude.builds]]
name = "mine"
description = "My launcher"
exec = ["{bin}", "--fast"]
probe = false

[[agents.claude.plan_routes]]
id = "my-alias"
model = "My alias"
where = "Anthropic plan"
billing = "subscription"
model_arg = "sonnet"
"#,
            bin = launcher.display()
        ),
    )
    .unwrap();
    let mut c = muster();
    c.env("MUSTER_HOME", &home);
    let v = run_json(c.args(["agents", "--json"]));
    let claude = &v["agents"][0];
    let builds: Vec<&str> = claude["builds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert_eq!(builds, ["standard", "mine"]);
    assert_eq!(claude["builds"][1]["present"], true);
    let mut c = muster();
    c.env("MUSTER_HOME", &home);
    let r = run_json(c.args(["routes", "claude", "--json"]));
    let ids: Vec<&str> = r["agents"][0]["routes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"my-alias"), "{ids:?}");
}

/// A mistake in the overlay stops the command with a message that names the file, instead of
/// running a build that is not what its name says.
#[test]
fn a_broken_user_overlay_is_reported_with_its_path() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("agents.local.toml"),
        "[[agents.claude.builds]]\nname = \"tor\"\nexe = [\"/bin/sh\"]\n",
    )
    .unwrap();
    let o = muster()
        .env("MUSTER_HOME", d.path())
        .args(["agents", "--json"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("agents.local.toml") && err.contains("unknown key \"exe\""),
        "{err}"
    );
}

#[test]
fn doctor_json_is_banned_free_and_complete() {
    let v = run_json(muster().args(["doctor", "--json"]));
    assert_eq!(v["agents"].as_array().unwrap().len(), 9);
    assert_eq!(v["summary"]["banned_ids"], 0);
    // the hub and the meter are listed only where their tools are installed
    assert!(v["services"].is_object());
    assert!(v["agent_patcher"]["found"].is_boolean());
    assert!(!muster_core::denylist::is_banned(&v.to_string()));
}

#[test]
fn probe_needs_an_agent_or_all() {
    let o = muster().arg("probe").output().unwrap();
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn probe_of_an_unknown_agent_is_reported_not_run() {
    let v = run_json(muster().args(["probe", "nope", "--json", "--no-save"]));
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
        let o = muster()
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
        .find(|b| b["build"] == "standard")
        .unwrap();
    assert_eq!(max["kind"], "account");
    assert_eq!(max["account"]["email"], "z***@example.test");
    assert_eq!(max["account"]["label"], "Zed (Max)");
    let max_full = full["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["agent"] == "claude")
        .and_then(|a| {
            a["builds"]
                .as_array()?
                .iter()
                .find(|b| b["build"] == "standard")
        })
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

/// `muster sessions statusline`: a recorded Claude session, a FAKE status line command from the
/// session folder's own settings (never the user's), and a HOME with no `.claude`.
#[test]
fn sessions_statusline_runs_the_configured_command_for_a_recorded_session() {
    let d = tempfile::tempdir().unwrap();
    let (home, repo, user) = (
        d.path().join("muster"),
        d.path().join("repo"),
        d.path().join("user"),
    );
    for p in [&home, &repo, &user] {
        std::fs::create_dir_all(p).unwrap();
    }
    let id = "11111111-2222-3333-4444-555555555555";
    std::fs::write(
        user.join(".claude.json"),
        serde_json::json!({"projects": {std::fs::canonicalize(&repo).unwrap().to_string_lossy(): {"hasTrustDialogAccepted": true}}}).to_string(),
    )
    .unwrap();
    let tool = script(
        d.path(),
        "fake-statusline",
        "in=$(cat)\nprintf '\\033[1mrow\\033[0m cols=%s\\n' \"$COLUMNS\"\nprintf '%s\\n' \"$in\" | tr ',' '\\n' | grep -E 'used_percentage|display_name' | tr -d ' ' | head -2\nprintf '\\033]0;pwned\\007\\n'",
    );
    std::fs::create_dir_all(repo.join(".claude")).unwrap();
    std::fs::write(
        repo.join(".claude/settings.local.json"),
        serde_json::json!({"statusLine": {"type": "command", "command": tool.to_string_lossy()}})
            .to_string(),
    )
    .unwrap();
    std::fs::write(
        home.join("launches.jsonl"),
        format!(
            "{}\n",
            serde_json::json!({"session": id, "agent": "claude", "build": "standard", "route": "default",
                "billing": "subscription", "cwd": repo, "start": "2026-11-16T10:00:00Z"})
        ),
    )
    .unwrap();
    let sdir = home.join("sessions").join(id);
    std::fs::create_dir_all(&sdir).unwrap();
    let rows = [
        serde_json::json!({"session": id, "t": 1, "seq": 1, "type": "session_started", "agent": "claude", "build": "standard",
            "route": null, "model_reported": "claude-opus-5-5", "agent_session_id": "claude-sid", "capabilities": null}),
        serde_json::json!({"session": id, "t": 2, "seq": 2, "type": "usage", "input": 100, "output": 50, "cache_read": 1000,
            "cache_write": 200, "context_used": 1300, "context_size": 10000, "cost_usd": 0.5, "source": "stream"}),
    ];
    std::fs::write(
        sdir.join("events.jsonl"),
        rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
    let run = |args: &[&str]| {
        muster()
            .env("MUSTER_HOME", &home)
            .env("HOME", &user)
            .env("USERPROFILE", &user)
            .args(args)
            .output()
            .unwrap()
    };
    let o = run(&["sessions", "statusline", "1111", "--cols", "90"]);
    let out = String::from_utf8_lossy(&o.stdout).to_string();
    assert!(
        o.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    // SGR kept, the OSC stripped, the input rebuilt from the transcript, --cols is COLUMNS
    assert!(
        out.starts_with("\u{1b}[1mrow\u{1b}[0m cols=90\n"),
        "{out:?}"
    );
    assert!(out.contains("\"display_name\":\"Opus5.5\""), "{out:?}");
    assert!(out.contains("\"used_percentage\":13"), "{out:?}");
    assert!(!out.contains("pwned"), "{out:?}");
    // --json is the endpoint's document
    let o = run(&["sessions", "statusline", id, "--json"]);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["supported"], true);
    assert_eq!(v["error"], serde_json::Value::Null);
    assert!(v["ansi"].as_str().unwrap().contains("cols=120"));
    // no setting anywhere: a quiet message and a failing exit
    std::fs::remove_file(repo.join(".claude/settings.local.json")).unwrap();
    let o = run(&["sessions", "statusline", id]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("statusLine"));
    assert!(o.stdout.is_empty());
}
