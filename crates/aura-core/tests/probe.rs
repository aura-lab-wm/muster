//! `aura probe` against fake agents under tests/fixtures/. No real agent is started.

use aura_core::manifest::Manifest;
use aura_core::probe::{probe_one, ProbeOpts};
use aura_core::{denylist, doctor, proc};
use serde_json::Value;
use std::path::PathBuf;
use std::time::Duration;

fn fixture(name: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn manifest(driver: &str) -> Manifest {
    Manifest::parse(&format!(
        "name=\"fake\"\ndisplay=\"Fake\"\ndriver=\"{driver}\"\nversion_args=[\"--version\"]\nheadless_args=[\"x\"]\n[binary]\nname=\"python3\"\n"
    ))
    .unwrap()
}

fn argv(script: &str, mode: &str) -> Vec<String> {
    vec!["python3".into(), fixture(script), mode.into()]
}

fn opts() -> ProbeOpts {
    ProbeOpts {
        timeout: Duration::from_secs(4),
        claude_init_wait: Duration::from_millis(800),
        grace: Duration::from_millis(800),
    }
}

fn log_path(tag: &str) -> PathBuf {
    let p = std::env::temp_dir().join(
        format!(
            "aura-test-{tag}-{}-{:?}.log",
            std::process::id(),
            std::thread::current().id()
        )
        .replace(['(', ')', ' '], ""),
    );
    let _ = std::fs::remove_file(&p);
    p
}

/// Probe with FAKE_LOG set for the child. The environment passes through unchanged.
fn probe_logged(m: &Manifest, args: &[String], log: &PathBuf) -> Value {
    std::env::set_var("FAKE_LOG", log);
    let v = probe_one(m, None, args, &opts());
    std::env::remove_var("FAKE_LOG");
    v
}

fn logged(log: &PathBuf) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

// Tests that set FAKE_LOG share the process environment, so they run one at a time.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn acp_ok_records_capabilities_and_clean_stdout() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let log = log_path("ok");
    let s = probe_logged(&manifest("acp"), &argv("fake_acp.py", "ok"), &log);
    assert_eq!(s["status"], "ok", "{s}");
    assert_eq!(s["stdout"]["clean"], true);
    assert_eq!(s["facts"]["load_session"], true);
    assert_eq!(s["facts"]["auth_methods"][0]["id"], "login");
    assert_eq!(
        s["facts"]["session_resume_keys"][0],
        "sessionCapabilities.resume"
    );
    assert_eq!(s["exit"]["behaviour"], "exited_on_stdin_close");
    assert_eq!(s["exit"]["reaped"], true);
    assert_eq!(s["prompt_sent"], false);
    assert_eq!(s["session_created"], false);
    assert!(s["latency_initialize_ms"].as_u64().is_some());
    // what aura wrote: exactly one message, initialize, with protocolVersion 1 and no capabilities
    let sent = logged(&log);
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0]["method"], "initialize");
    assert_eq!(sent[0]["params"]["protocolVersion"], 1);
    assert_eq!(
        sent[0]["params"]["clientCapabilities"]["fs"]["readTextFile"],
        false
    );
    assert_eq!(
        sent[0]["params"]["clientCapabilities"]["fs"]["writeTextFile"],
        false
    );
    assert_eq!(sent[0]["params"]["clientCapabilities"]["terminal"], false);
}

#[test]
fn garbage_before_json_is_reported_not_trusted() {
    let s = probe_one(
        &manifest("acp"),
        None,
        &argv("fake_acp.py", "garbage"),
        &opts(),
    );
    assert_eq!(s["status"], "ok", "{s}");
    assert_eq!(s["stdout"]["clean"], false);
    assert!(
        s["stdout"]["junk_before_first_frame_bytes"]
            .as_u64()
            .unwrap()
            > 0
    );
    assert_eq!(s["stdout"]["junk_lines"], 2);
    let sample = s["stdout"]["first_junk_sample"].as_str().unwrap();
    assert!(sample.starts_with("Loading agent"));
    assert!(
        !s.to_string().contains('\u{1b}'),
        "control bytes must not reach the sheet"
    );
}

#[test]
fn a_hanging_agent_times_out_and_is_reaped() {
    let started = std::time::Instant::now();
    let o = ProbeOpts {
        timeout: Duration::from_millis(1200),
        ..opts()
    };
    let s = probe_one(&manifest("acp"), None, &argv("fake_acp.py", "hang"), &o);
    assert_eq!(s["status"], "timeout", "{s}");
    assert!(started.elapsed() < Duration::from_secs(8));
    let pid = s["exit"]["pid"].as_u64().unwrap() as u32;
    assert!(!proc::pid_exists(pid), "child {pid} must be gone");
    assert_eq!(s["exit"]["reaped"], true);
}

#[test]
fn a_stubborn_agent_is_killed_after_the_grace_period() {
    let s = probe_one(
        &manifest("acp"),
        None,
        &argv("fake_acp.py", "stubborn"),
        &opts(),
    );
    assert_eq!(s["status"], "ok", "{s}");
    assert_eq!(s["exit"]["behaviour"], "killed_after_grace");
    assert!(!proc::pid_exists(s["exit"]["pid"].as_u64().unwrap() as u32));
}

#[test]
fn fs_requests_from_the_agent_get_method_not_found() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let log = log_path("fs");
    let s = probe_logged(&manifest("acp"), &argv("fake_acp.py", "fsreq"), &log);
    assert_eq!(s["status"], "ok", "{s}");
    assert_eq!(s["agent_requests_to_aura"][0], "fs/read_text_file");
    let sent = logged(&log);
    let reply = sent
        .iter()
        .find_map(|m| m.get("reply_to_agent"))
        .expect("aura answered the agent's request");
    assert_eq!(reply["id"], "agent-1");
    assert_eq!(reply["error"]["code"], -32601);
    assert!(
        reply.get("result").is_none(),
        "aura must never answer with file contents"
    );
}

#[test]
fn an_auth_error_is_recorded() {
    let s = probe_one(
        &manifest("acp"),
        None,
        &argv("fake_acp.py", "authreq"),
        &opts(),
    );
    assert_eq!(s["status"], "error_response");
    assert!(s["error"]["message"]
        .as_str()
        .unwrap()
        .contains("auth required"));
}

#[test]
fn a_banned_name_from_an_agent_is_redacted_everywhere() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var(
        "FAKE_BANNED_NAME",
        format!("{}-acp", denylist::BANNED_FAMILY),
    );
    let s = probe_one(
        &manifest("acp"),
        None,
        &argv("fake_acp.py", "banned"),
        &opts(),
    );
    std::env::remove_var("FAKE_BANNED_NAME");
    assert_eq!(s["status"], "ok");
    assert_eq!(doctor::count_banned(&s), 0, "{s}");
    assert!(s.to_string().contains(denylist::BANNED_PLACEHOLDER));
}

#[test]
fn claude_stream_with_an_early_init_event() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let log = log_path("claude-init");
    let s = probe_logged(
        &manifest("claude-stream"),
        &argv("fake_claude_stream.py", "init"),
        &log,
    );
    assert_eq!(s["status"], "ok", "{s}");
    assert_eq!(s["facts"]["init_before_first_message"], true);
    assert_eq!(s["facts"]["tools"], 2);
    assert_eq!(s["facts"]["model"], "fake-model");
    assert!(
        logged(&log).is_empty() && std::fs::read_to_string(&log).unwrap_or_default().is_empty(),
        "no user message may be written"
    );
}

#[test]
fn claude_stream_without_an_init_records_that_and_writes_nothing() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let log = log_path("claude-late");
    let s = probe_logged(
        &manifest("claude-stream"),
        &argv("fake_claude_stream.py", "late"),
        &log,
    );
    assert_eq!(s["status"], "no_init_before_first_message", "{s}");
    assert_eq!(s["facts"]["init_before_first_message"], false);
    assert!(
        std::fs::read_to_string(&log).unwrap_or_default().is_empty(),
        "no user message may be written"
    );
    let s = probe_one(
        &manifest("claude-stream"),
        None,
        &argv("fake_claude_stream.py", "silent"),
        &opts(),
    );
    assert_eq!(s["status"], "no_init_before_first_message");
    assert!(!proc::pid_exists(s["exit"]["pid"].as_u64().unwrap() as u32));
}

#[test]
fn codex_initialize_then_model_list_and_nothing_else() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let log = log_path("codex");
    let s = probe_logged(
        &manifest("codex-app-server"),
        &argv("fake_codex.py", ""),
        &log,
    );
    assert_eq!(s["status"], "ok", "{s}");
    assert_eq!(s["model_list"]["count"], 2);
    assert_eq!(s["model_list"]["ids"][0], "gpt-fake");
    let methods: Vec<String> = logged(&log)
        .iter()
        .filter_map(|m| m["method"].as_str().map(str::to_string))
        .collect();
    assert_eq!(methods, ["initialize", "initialized", "model/list"]);
}

#[test]
fn a_missing_executable_is_a_spawn_failure_not_a_panic() {
    let s = probe_one(
        &manifest("acp"),
        None,
        &["/nonexistent/agent".into(), "acp".into()],
        &opts(),
    );
    assert_eq!(s["status"], "spawn_failed");
}

#[test]
fn sheets_are_saved_0700_dir_0600_file() {
    use std::os::unix::fs::PermissionsExt;
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("AURA_HOME", d.path().join("home"));
    let p = aura_core::probe::save_sheet("fake", &serde_json::json!({"agent": "fake"})).unwrap();
    std::env::remove_var("AURA_HOME");
    assert_eq!(
        std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(p.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        std::fs::metadata(p.parent().unwrap().parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}
