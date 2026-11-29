//! `muster probe` against fake agents under tests/fixtures/. No real agent is started.

use muster_core::manifest::Manifest;
use muster_core::probe::{probe_one, ProbeOpts};
use muster_core::{denylist, doctor, proc};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The interpreter of the fixture agents: `python3` on Unix, `python` on Windows runners.
fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

fn fixture(name: &str) -> String {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn manifest(driver: &str) -> Manifest {
    Manifest::parse(&format!(
        "name=\"fake\"\ndisplay=\"Fake\"\ndriver=\"{driver}\"\nversion_args=[\"--version\"]\nheadless_args=[\"x\"]\n[binary]\nname=\"{}\"\n",
        python()
    ))
    .unwrap()
}

fn argv(script: &str, mode: &str) -> Vec<String> {
    vec![python().into(), fixture(script), mode.into()]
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
            "muster-test-{tag}-{}-{:?}.log",
            std::process::id(),
            std::thread::current().id()
        )
        .replace(['(', ')', ' '], ""),
    );
    let _ = std::fs::remove_file(&p);
    p
}

/// Probe with the log path handed to this one child as argv[2]. Nothing global is touched.
fn probe_logged(m: &Manifest, args: &[String], log: &Path) -> Value {
    let mut args = args.to_vec();
    args.push(log.to_string_lossy().into_owned());
    probe_one(m, None, &args, &opts())
}

fn logged(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

// Every test that sets MUSTER_HOME (on every platform) holds this lock while it does.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn acp_ok_records_capabilities_and_clean_stdout() {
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
    // what muster wrote: exactly one message, initialize, with protocolVersion 1 and no capabilities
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
    let log = log_path("fs");
    let s = probe_logged(&manifest("acp"), &argv("fake_acp.py", "fsreq"), &log);
    assert_eq!(s["status"], "ok", "{s}");
    assert_eq!(s["agent_requests_to_muster"][0], "fs/read_text_file");
    let sent = logged(&log);
    let reply = sent
        .iter()
        .find_map(|m| m.get("reply_to_agent"))
        .expect("muster answered the agent's request");
    assert_eq!(reply["id"], "agent-1");
    assert_eq!(reply["error"]["code"], -32601);
    assert!(
        reply.get("result").is_none(),
        "muster must never answer with file contents"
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
    let mut args = argv("fake_acp.py", "banned");
    args.push(String::new()); // no log
    args.push(format!("{}-acp", denylist::BANNED_FAMILY));
    let s = probe_one(&manifest("acp"), None, &args, &opts());
    assert_eq!(s["status"], "ok");
    assert_eq!(doctor::count_banned(&s), 0, "{s}");
    assert!(s.to_string().contains(denylist::BANNED_PLACEHOLDER));
}

#[test]
fn claude_stream_with_an_early_init_event() {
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
    let log = log_path("codex");
    let s = probe_logged(
        &manifest("codex-app-server"),
        &argv("fake_codex.py", ""),
        &log,
    );
    assert_eq!(s["status"], "ok", "{s}");
    assert_eq!(s["model_list"]["count"], 2);
    assert_eq!(s["model_list"]["ids"][0], "gpt-fake");
    // the models Codex offers are kept as its catalogue, its default first: its routes
    assert_eq!(
        s["models_offered"],
        serde_json::json!([
            {"id": "gpt-fake-mini", "name": "GPT Fake Mini", "current": true},
            {"id": "gpt-fake", "name": "GPT Fake", "current": false}
        ])
    );
    let methods: Vec<String> = logged(&log)
        .iter()
        .filter_map(|m| m["method"].as_str().map(str::to_string))
        .collect();
    assert_eq!(methods, ["initialize", "initialized", "model/list"]);
}

/// A Codex manifest whose binary is the fake app-server (python + the fixture as its args).
fn fake_codex_manifest(mode: &str, log: &Path) -> Manifest {
    Manifest::parse(&format!(
        "name=\"codex\"\ndisplay=\"Codex\"\ndriver=\"codex-app-server\"\nversion_args=[\"--version\"]\nheadless_args=['{}', '{mode}', '{}']\n[binary]\nname=\"{}\"\n",
        fixture("fake_codex.py"),
        log.display(),
        python()
    ))
    .unwrap()
}

#[test]
fn codex_rate_limits_is_one_read_with_no_thread_and_no_prompt() {
    let log = log_path("codex-rl");
    let r = muster_core::probe::codex_rate_limits(&fake_codex_manifest("", &log), &opts()).unwrap();
    assert_eq!(r["accountId"], "FAKE-ACCT-A");
    assert_eq!(r["rateLimits"]["primary"]["usedPercent"], 41);
    assert_eq!(
        r["rateLimitsByLimitId"]["codex"]["primary"]["windowDurationMins"],
        10080
    );
    let sent = logged(&log);
    let methods: Vec<&str> = sent.iter().filter_map(|m| m["method"].as_str()).collect();
    assert_eq!(
        methods,
        ["initialize", "initialized", "account/rateLimits/read"],
        "only the read: no thread/start, no turn/start"
    );
    assert_eq!(sent[2]["params"]["excludeResetCreditDetails"], true);
}

#[test]
fn codex_rate_limits_returns_the_agents_refusal_and_never_panics() {
    let log = log_path("codex-rl-err");
    let e = muster_core::probe::codex_rate_limits(&fake_codex_manifest("rl-error", &log), &opts())
        .unwrap_err();
    assert!(
        e.starts_with("account/rateLimits/read: not signed in"),
        "{e}"
    );
    // an agent of another protocol is never asked
    assert!(muster_core::probe::codex_rate_limits(&manifest("acp"), &opts()).is_err());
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

// Unix only by nature: Windows has no mode bits (the home is under the user profile's ACL).
#[cfg(unix)]
#[test]
fn sheets_are_saved_0700_dir_0600_file() {
    use std::os::unix::fs::PermissionsExt;
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("MUSTER_HOME", d.path().join("home"));
    let p = muster_core::probe::save_sheet("fake", &serde_json::json!({"agent": "fake"})).unwrap();
    std::env::remove_var("MUSTER_HOME");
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

#[test]
fn capture_models_reads_session_new_and_sends_no_prompt() {
    let log = log_path("models");
    // argv[2] is the log, argv[3] the name the fixture offers a model under
    let mut args = argv("agent_acp.py", "withbanned");
    args.push(log.to_string_lossy().into_owned());
    args.push(denylist::BANNED_FAMILY.into());
    let got = muster_core::probe::capture_models(&manifest("acp"), &args, &opts());
    let get = |k: &str| got.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
    assert_eq!(
        get("session_created"),
        Some(serde_json::json!(true)),
        "{got:?}"
    );
    let models = get("models_offered").unwrap();
    let ids: Vec<_> = models
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        ids,
        ["fake-model-1", "fake-model-2"],
        "the banned model is dropped"
    );
    assert_eq!(models[0]["current"], true);
    assert!(!denylist::is_banned(&models.to_string()));
    let sent: Vec<String> = logged(&log)
        .iter()
        .filter_map(|m| m["method"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        sent,
        ["initialize", "session/new"],
        "no prompt, no model switch"
    );
}

#[test]
fn capture_models_reads_the_config_option_shape_and_reports_a_refusal() {
    let got = muster_core::probe::capture_models(
        &manifest("acp"),
        &argv("agent_acp.py", "plaincfg"),
        &opts(),
    );
    let models = got
        .iter()
        .find(|(n, _)| *n == "models_offered")
        .unwrap()
        .1
        .clone();
    assert_eq!(models.as_array().unwrap().len(), 2);
    let got = muster_core::probe::capture_models(
        &manifest("acp"),
        &argv("agent_acp.py", "autherr"),
        &opts(),
    );
    assert!(got.iter().all(|(n, _)| *n != "models_offered"));
    let why = got
        .iter()
        .find(|(n, _)| *n == "models_offered_error")
        .unwrap()
        .1
        .clone();
    assert!(why.as_str().unwrap().contains("auth required"), "{why}");
}

#[cfg(unix)]
#[test]
fn a_failed_read_keeps_the_list_an_earlier_probe_saved() {
    let d = std::env::temp_dir().join(format!("muster-keep-{}", std::process::id()));
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("MUSTER_HOME", &d);
    let ok = serde_json::json!({"agent": "k", "models_offered": [{"id": "a", "name": "a", "current": true}]});
    muster_core::probe::save_sheet("k", &ok).unwrap();
    let bad =
        serde_json::json!({"agent": "k", "models_offered_error": "session/new: auth required"});
    muster_core::probe::save_sheet("k", &bad).unwrap();
    let text = std::fs::read_to_string(muster_core::probe::sheet_path("k")).unwrap();
    std::env::remove_var("MUSTER_HOME");
    let _ = std::fs::remove_dir_all(&d);
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["models_offered"][0]["id"], "a");
    assert!(v["models_offered_error"].is_string());
}

#[test]
fn a_credential_in_a_session_new_error_is_masked_in_the_result_and_in_the_saved_sheet() {
    let got = muster_core::probe::capture_models(
        &manifest("acp"),
        &argv("agent_acp.py", "secreterr"),
        &opts(),
    );
    let why = got
        .iter()
        .find(|(n, _)| *n == "models_offered_error")
        .unwrap()
        .1
        .clone();
    let why = why.as_str().unwrap();
    assert!(why.contains("auth required"), "{why}");
    for secret in ["00000000-1111-2222-3333-444444444444", "fakecookievalue1"] {
        assert!(!why.contains(secret), "{why}");
    }
    // whatever a caller hands save_sheet, the file never carries the secret
    let d = std::env::temp_dir().join(format!("muster-mask-{}", std::process::id()));
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("MUSTER_HOME", &d);
    let raw = serde_json::json!({"agent": "m", "models_offered_error":
        "session/new: refresh_token=00000000-1111-2222-3333-444444444444 Cookie: session=fakecookievalue1"});
    muster_core::probe::save_sheet("m", &raw).unwrap();
    let text = std::fs::read_to_string(muster_core::probe::sheet_path("m")).unwrap();
    std::env::remove_var("MUSTER_HOME");
    let _ = std::fs::remove_dir_all(&d);
    assert!(
        !text.contains("00000000-1111") && !text.contains("fakecookievalue1"),
        "{text}"
    );
    assert!(text.contains("[redacted]"), "{text}");
}

#[test]
fn an_initialize_error_is_masked_in_the_result_and_in_the_saved_sheet() {
    let sheet = probe_one(
        &manifest("acp"),
        None,
        &argv("agent_acp.py", "initerr"),
        &opts(),
    );
    assert_eq!(sheet["status"], "error_response", "{sheet}");
    let d = std::env::temp_dir().join(format!("muster-initerr-{}", std::process::id()));
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("MUSTER_HOME", &d);
    muster_core::probe::save_sheet("ie", &sheet).unwrap();
    // a sheet from another source with the same hole: every string is masked on the way to disk
    let raw = serde_json::json!({"agent": "ie2", "reason": "x Cookie: session=FAKE-COOKIE-123",
        "carried": {"refreshToken": "FAKE-REFRESH-456"}});
    muster_core::probe::save_sheet("ie2", &raw).unwrap();
    let t1 = std::fs::read_to_string(muster_core::probe::sheet_path("ie")).unwrap();
    let t2 = std::fs::read_to_string(muster_core::probe::sheet_path("ie2")).unwrap();
    std::env::remove_var("MUSTER_HOME");
    let _ = std::fs::remove_dir_all(&d);
    for (what, text) in [
        ("returned", sheet.to_string()),
        ("saved", t1),
        ("saved raw", t2),
    ] {
        for secret in [
            "FAKE-COOKIE-123",
            "FAKE-REFRESH-456",
            "FAKE-ARRAY-789",
            "RkFLRS1CQVNJQw",
        ] {
            assert!(!text.contains(secret), "{what} leaks {secret}: {text}");
        }
        assert!(text.contains("[redacted]"), "{what}: {text}");
    }
}

#[test]
fn a_probe_launches_the_agent_with_its_launch_env() {
    // `muster probe` and Doctor's refresh start the agent as muster's sessions do: with the
    // manifest's launch environment (Grok without Claude Code's imports)
    let mut m = manifest("acp");
    m.launch_env
        .insert("MUSTER_TEST_LAUNCH_ENV".into(), "on".into());
    let sheet = probe_one(&m, None, &argv("agent_acp.py", "envecho"), &opts());
    assert!(sheet.to_string().contains("\"version\":\"on\""), "{sheet}");
    let got = muster_core::probe::capture_models(&m, &argv("agent_acp.py", "envecho"), &opts());
    assert!(format!("{got:?}").contains("env-on"), "{got:?}");
    // without it the agent sees nothing
    let plain = manifest("acp");
    let got = muster_core::probe::capture_models(&plain, &argv("agent_acp.py", "envecho"), &opts());
    assert!(format!("{got:?}").contains("env-unset"), "{got:?}");
}

#[test]
fn a_saved_sheet_keeps_the_model_ids_and_names_the_agent_offers() {
    // the credential shape rule (a long run of letters and digits) turned real model ids into
    // "[redacted]", which then showed as a route that could not start
    let sheet = serde_json::json!({
        "agent": "agy",
        "models_offered": [
            {"id": "gemini-4-hydrogen-medium", "name": "Gemini 4 Hydrogen (Medium)", "current": true},
            {"id": "claude-sonnet-5-5-medium", "name": "claude-sonnet-5-5-medium", "current": false},
            {"id": "qwen3-coder-plus-2026-11(openai)", "name": "qwen3-coder-plus-2026-11(openai)", "current": false},
            {"id": "rocco/claude-rocco-qwen38-flash-next-uncensored", "name": "rocco · rocco · claude-rocco-qwen38-flash-next-uncensored", "current": false},
            {"id": "rocco/whiterabbitneo-70b-tools", "name": "rocco · Mac Ollama · whiterabbitneo-70b-tools", "current": false},
            {"id": "sk-FAKEFAKEFAKEFAKE1234567890", "name": "x", "current": false}
        ],
        "error": "upstream said token=FAKE-TOKEN-1234567890abcdefghij"
    });
    let out = muster_core::probe::sanitize_sheet(&sheet);
    let ids: Vec<_> = out["models_offered"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        &ids[..3],
        [
            "gemini-4-hydrogen-medium",
            "claude-sonnet-5-5-medium",
            "qwen3-coder-plus-2026-11(openai)"
        ]
    );
    assert_eq!(
        out["models_offered"][0]["name"],
        "Gemini 4 Hydrogen (Medium)"
    );
    // a secret-shaped "id" is still masked, and so is the rest of the sheet
    // a display name with the gateway's middle dots keeps its text too
    assert_eq!(
        out["models_offered"][3]["name"],
        "rocco · rocco · claude-rocco-qwen38-flash-next-uncensored"
    );
    assert_eq!(
        out["models_offered"][4]["name"],
        "rocco · Mac Ollama · whiterabbitneo-70b-tools"
    );
    assert!(!out.to_string().contains("sk-FAKEFAKE"), "{out}");
    assert!(!out.to_string().contains("FAKE-TOKEN-1234567890"), "{out}");
}

#[test]
fn a_saved_sheet_still_masks_credentials_and_emails_in_model_ids_and_names() {
    // ids and names skip only the shape rule: a credential header, an assignment, a known
    // credential prefix or an email address in them is masked as anywhere else in the sheet
    let sheet = serde_json::json!({
        "agent": "agy",
        "models_offered": [
            {"id": "gemini-4-hydrogen-medium", "name": "Authorization: Bearer FAKE-BEARER-TOKEN-1", "current": true},
            {"id": "token:FAKEsecret123", "name": "rocco · rocco · claude-rocco-qwen38-flash-next-uncensored", "current": false},
            {"id": "qwen3-coder-plus(openai)", "name": "shared by a@example.test", "current": false},
            {"id": "sk-FAKEFAKEFAKEFAKE1234567890", "name": "x", "current": false},
            {"id": "b@example.test", "name": "y", "current": false}
        ]
    });
    let out = muster_core::probe::sanitize_sheet(&sheet);
    let m = &out["models_offered"];
    // real ids and names keep their text
    assert_eq!(m[0]["id"], "gemini-4-hydrogen-medium");
    assert_eq!(
        m[1]["name"],
        "rocco · rocco · claude-rocco-qwen38-flash-next-uncensored"
    );
    assert_eq!(m[2]["id"], "qwen3-coder-plus(openai)");
    // credentials and emails in them do not
    let all = out.to_string();
    for secret in [
        "FAKE-BEARER-TOKEN-1",
        "FAKEsecret123",
        "a@example.test",
        "b@example.test",
        "sk-FAKE",
    ] {
        assert!(!all.contains(secret), "{secret} survived in {all}");
    }
    // the text around a masked value stays
    assert_eq!(m[0]["name"], "Authorization: Bearer [redacted]");
    assert_eq!(m[1]["id"], "token:[redacted]");
    assert_eq!(m[2]["name"], "shared by [redacted]");
}

#[test]
fn a_saved_sheet_masks_emails_set_off_by_unicode_punctuation() {
    // a closing curly quote, an em dash or a guillemet right after the address was read as part
    // of its domain, the domain then failed the check, and the whole address was kept
    let long = format!("{} “e@example.test”", "x".repeat(130));
    let sheet = serde_json::json!({
        "agent": "agy",
        "models_offered": [
            {"id": "gemini-4-hydrogen-medium", "name": "Shared by “a@example.test”", "current": true},
            {"id": "qwen3-coder-plus(openai)", "name": "b@example.test—team", "current": false},
            {"id": "rocco/whiterabbitneo-70b-tools", "name": "«c@example.test»", "current": false},
            {"id": "“d@example.test”", "name": "by d2@exämple.test", "current": false},
            {"id": "gemini-4-hydrogen-medium", "name": long, "current": false}
        ]
    });
    let out = muster_core::probe::sanitize_sheet(&sheet);
    let m = &out["models_offered"];
    assert_eq!(m[0]["name"], "Shared by “[redacted]”");
    assert_eq!(m[1]["name"], "[redacted]—team");
    assert_eq!(m[2]["name"], "«[redacted]»");
    // an id that is not a route id, and a name over the length bound, keep every rule
    assert_eq!(m[3]["id"], "“[redacted]”");
    assert_eq!(m[3]["name"], "by [redacted]");
    assert!(
        m[4]["name"].as_str().unwrap().ends_with(" “[redacted]”"),
        "{}",
        m[4]
    );
    let all = out.to_string();
    assert!(!all.contains("@example.test"), "an address survived: {all}");
    assert!(!all.contains("exämple"), "{all}");
}
