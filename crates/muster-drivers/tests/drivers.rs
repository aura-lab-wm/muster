//! The three drivers against fake agents that play full turns (tests/fixtures/agent_*.py).
//! Every child gets its mode and log path as argv, never through the environment.

use muster_core::event::*;
use muster_drivers::{AnyDriver, Command, Driver, ExitInfo, LaunchSpec, Policy};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// The interpreter of the fixture agents: `python3` on Unix, `python` on Windows runners.
fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn golden(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/golden")
        .join(name)
}

#[derive(Clone, Copy)]
enum Kind {
    Acp,
    Claude,
    Codex,
}

impl Kind {
    fn script(self) -> &'static str {
        match self {
            Kind::Acp => "agent_acp.py",
            Kind::Claude => "agent_claude.py",
            Kind::Codex => "agent_codex.py",
        }
    }
    fn driver(self) -> muster_core::manifest::Driver {
        match self {
            Kind::Acp => muster_core::manifest::Driver::Acp,
            Kind::Claude => muster_core::manifest::Driver::ClaudeStream,
            Kind::Codex => muster_core::manifest::Driver::CodexAppServer,
        }
    }
}

struct Rig {
    driver: AnyDriver,
    rx: mpsc::Receiver<Event>,
    log: PathBuf,
    _dir: tempfile::TempDir,
}

fn spec_for(kind: Kind, mode: &str, log: &Path, dir: &Path) -> LaunchSpec {
    let argv = vec![
        python().to_string(),
        fixture(kind.script()),
        mode.to_string(),
        log.to_string_lossy().into_owned(),
    ];
    let mut s = LaunchSpec::new("fake", "default", "sess-1", dir.to_path_buf(), argv);
    s.grace = Duration::from_millis(500);
    s.handshake_timeout = Duration::from_secs(10);
    s
}

fn rig(kind: Kind) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel(1024);
    Rig {
        driver: AnyDriver::new(kind.driver(), tx),
        rx,
        log: dir.path().join("agent.log"),
        _dir: dir,
    }
}

impl Rig {
    fn spec(&self, kind: Kind, mode: &str) -> LaunchSpec {
        spec_for(kind, mode, &self.log, self._dir.path())
    }

    /// Events until `pred` says stop (inclusive), or fail after 20 s.
    async fn until(&mut self, mut pred: impl FnMut(&Event) -> bool) -> Vec<Event> {
        let mut v = Vec::new();
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match tokio::time::timeout(left, self.rx.recv()).await {
                Ok(Some(e)) => {
                    let stop = pred(&e);
                    v.push(e);
                    if stop {
                        return v;
                    }
                }
                Ok(None) => return v,
                Err(_) => panic!(
                    "timed out; got {}",
                    v.iter().map(Event::to_line).collect::<Vec<_>>().join("\n")
                ),
            }
        }
    }

    /// Everything up to and including `Exited`.
    async fn rest(&mut self) -> Vec<Event> {
        self.until(|e| matches!(e.body, Body::Exited { .. })).await
    }

    fn logged(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

fn is_end(e: &Event) -> bool {
    matches!(e.body, Body::TurnEnd { .. })
}

/// Zero the clock-dependent fields so a stream can be compared with a golden file.
fn normalized(events: &[Event]) -> Vec<Value> {
    events
        .iter()
        .map(|e| {
            let mut v = serde_json::to_value(e).unwrap();
            v["t"] = json!(0);
            if v["type"] == "turn_end" && v["duration_ms"].as_u64().is_some_and(|d| d < 100) {
                v["duration_ms"] = json!(0);
            }
            v
        })
        .collect()
}

fn check_golden(name: &str, events: &[Event]) {
    let got: String = normalized(events)
        .iter()
        .map(|v| format!("{v}\n"))
        .collect();
    let path = golden(name);
    if muster_core::env::var_os("MUSTER_BLESS").is_some() {
        std::fs::write(&path, &got).unwrap();
    }
    let want = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("missing golden {}", path.display()));
    assert_eq!(
        got, want,
        "golden {name} differs (MUSTER_BLESS=1 rewrites it)"
    );
}

fn types(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .map(|e| {
            serde_json::to_value(e).unwrap()["type"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

async fn one_turn(kind: Kind, mode: &str, policy: Policy) -> (Rig, Vec<Event>, ExitInfo) {
    let mut r = rig(kind);
    let mut spec = r.spec(kind, mode);
    spec.policy = policy;
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt {
            text: "Reply with exactly: pong".into(),
        })
        .await
        .unwrap();
    let mut evs = r.until(is_end).await;
    let exit = r.driver.close().await.unwrap();
    evs.extend(r.rest().await);
    (r, evs, exit)
}

// ---------------------------------------------------------------- ACP

#[tokio::test]
async fn acp_full_turn_matches_the_golden_stream() {
    let (r, evs, exit) = one_turn(Kind::Acp, "turn", Policy::Bypass).await;
    check_golden("acp_turn.jsonl", &evs);
    assert_eq!(exit.code, Some(0));
    assert!(!exit.killed);
    let log = r.logged();
    // all client capabilities false
    let init = &log[0];
    assert_eq!(init["method"], "initialize");
    assert_eq!(init["params"]["clientCapabilities"]["terminal"], false);
    assert_eq!(
        init["params"]["clientCapabilities"]["fs"]["readTextFile"],
        false
    );
    // the agent's fs request got -32601, and the agent got nothing else it did not ask for
    let reply = log
        .iter()
        .find(|m| m["id"] == "fs-1")
        .expect("reply to fs/read_text_file");
    assert_eq!(reply["error"]["code"], -32601);
    // unknown payloads are counted, not dropped silently, and not emitted without --raw
    assert_eq!(exit.unmapped.get("notification:_vendor/status"), Some(&1));
    assert_eq!(
        exit.unmapped.get("agent_request:fs/read_text_file"),
        Some(&1)
    );
    assert!(!types(&evs).contains(&"raw".to_string()));
}

#[tokio::test]
async fn acp_raw_flag_emits_unmapped_payloads() {
    let mut r = rig(Kind::Acp);
    let mut spec = r.spec(Kind::Acp, "turn");
    spec.raw = true;
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let mut evs = r.until(is_end).await;
    r.driver.close().await.unwrap();
    evs.extend(r.rest().await);
    let raws: Vec<_> = evs
        .iter()
        .filter(|e| matches!(e.body, Body::Raw { .. }))
        .collect();
    assert_eq!(raws.len(), 2, "{:?}", types(&evs));
}

#[tokio::test]
async fn acp_bypass_answers_allow_once_and_logs_the_policy_decision() {
    let (r, evs, _) = one_turn(Kind::Acp, "perm", Policy::Bypass).await;
    let req = evs
        .iter()
        .position(|e| matches!(e.body, Body::PermissionRequest { .. }))
        .unwrap();
    let Body::PermissionDecided { id, option, by } = &evs[req + 1].body else {
        panic!("{:?}", types(&evs))
    };
    assert_eq!(
        (id.as_str(), *option, *by),
        ("perm-1", PermKind::AllowOnce, Decider::Policy)
    );
    let said = evs
        .iter()
        .any(|e| matches!(&e.body, Body::Chunk { text, .. } if text == "chose:ok-once"));
    assert!(said, "the agent saw optionId ok-once");
    assert!(r
        .logged()
        .iter()
        .any(|m| m["id"] == "perm-1" && m["result"]["outcome"]["outcome"] == "selected"));
}

#[tokio::test]
async fn acp_ask_waits_for_the_user() {
    let mut r = rig(Kind::Acp);
    let mut spec = r.spec(Kind::Acp, "perm");
    spec.policy = Policy::Ask;
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let evs = r
        .until(|e| matches!(e.body, Body::PermissionRequest { .. }))
        .await;
    let Body::PermissionRequest {
        options,
        tool,
        title,
        ..
    } = &evs.last().unwrap().body
    else {
        unreachable!()
    };
    assert_eq!(
        options,
        &vec![
            PermKind::AllowOnce,
            PermKind::AllowAlways,
            PermKind::RejectOnce
        ]
    );
    assert_eq!((tool.as_str(), title.as_str()), ("execute", "rm build"));
    // Nothing moves while the request is open.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(r.rx.try_recv().is_err(), "the turn must wait");
    assert!(
        !r.logged().iter().any(|m| m["id"] == "perm-1"),
        "no answer was sent"
    );
    r.driver
        .send(Command::PermissionResponse {
            id: "perm-1".into(),
            option: PermKind::RejectOnce,
        })
        .await
        .unwrap();
    let evs = r.until(is_end).await;
    let Body::PermissionDecided { option, by, .. } = &evs[0].body else {
        panic!("{:?}", types(&evs))
    };
    assert_eq!((*option, *by), (PermKind::RejectOnce, Decider::User));
    assert!(evs
        .iter()
        .any(|e| matches!(&e.body, Body::Chunk { text, .. } if text == "chose:no-once")));
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn acp_without_usage_update_reads_the_prompt_result_meta() {
    let (_, evs, _) = one_turn(Kind::Acp, "nousage", Policy::Bypass).await;
    let usage: Vec<_> = evs
        .iter()
        .filter(|e| matches!(e.body, Body::Usage { .. }))
        .collect();
    assert_eq!(usage.len(), 1);
    let Body::Usage {
        input,
        output,
        thought,
        cache_read,
        context_used,
        cost_usd,
        ..
    } = &usage[0].body
    else {
        unreachable!()
    };
    assert_eq!(
        (*input, *output, *thought, *cache_read),
        (Some(100), Some(7), Some(3), Some(40))
    );
    assert_eq!((*context_used, *cost_usd), (None, None));
}

#[tokio::test]
async fn acp_turns_queue_and_cost_is_per_turn() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "turn");
    r.driver.start(&spec).await.unwrap();
    for _ in 0..2 {
        r.driver
            .send(Command::Prompt { text: "x".into() })
            .await
            .unwrap();
    }
    let mut evs = r.until(is_end).await;
    evs.extend(r.until(is_end).await);
    assert_eq!(evs.iter().filter(|e| is_end(e)).count(), 2);
    // the fake reports a cumulative cost that stays 0.0123, so the second turn adds nothing
    let costs: Vec<f64> = evs
        .iter()
        .filter_map(|e| match &e.body {
            Body::Usage {
                cost_usd: Some(c), ..
            } => Some(*c),
            _ => None,
        })
        .collect();
    assert_eq!(costs.len(), 2);
    assert!(
        (costs[0] - 0.0123).abs() < 1e-9 && costs[1].abs() < 1e-9,
        "{costs:?}"
    );
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn acp_auth_error_is_an_error_event_and_the_child_is_reaped() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "autherr");
    let e = r.driver.start(&spec).await.unwrap_err().to_string();
    assert!(e.contains("auth"), "{e}");
    let evs = r.rest().await;
    assert!(
        evs.iter().any(|e| matches!(
            &e.body,
            Body::Error {
                kind: ErrorKind::Auth,
                ..
            }
        )),
        "{:?}",
        types(&evs)
    );
    assert!(matches!(evs.last().unwrap().body, Body::Exited { .. }));
}

#[tokio::test]
async fn acp_crash_mid_turn_yields_error_then_exited_quickly() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "crash");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let t = Instant::now();
    let evs = r.rest().await;
    assert!(
        t.elapsed() < Duration::from_secs(2),
        "took {:?}",
        t.elapsed()
    );
    let n = evs.len();
    assert!(
        matches!(&evs[n - 2].body, Body::Error { kind: ErrorKind::Agent, message, .. } if message.contains("during a turn")),
        "{:?}",
        types(&evs)
    );
    assert!(matches!(
        &evs[n - 1].body,
        Body::Exited { code: Some(7), .. }
    ));
    assert!(!evs.iter().any(is_end));
    let exit = r.driver.close().await.unwrap();
    assert_eq!(exit.code, Some(7));
}

#[tokio::test]
async fn acp_cancel_ends_the_turn_with_stop_reason_cancelled() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "hang");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    r.until(|e| matches!(e.body, Body::Chunk { .. })).await;
    r.driver.send(Command::Cancel).await.unwrap();
    let evs = r.until(is_end).await;
    assert!(
        matches!(&evs.last().unwrap().body, Body::TurnEnd { stop_reason, .. } if stop_reason == "cancelled")
    );
    assert!(r.logged().iter().any(|m| m["method"] == "session/cancel"));
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn acp_switch_uses_the_latest_advertised_models_and_option_id() {
    for (mode, method) in [
        ("refreshmodels", "session/set_model"),
        ("plaincfgrefresh", "session/set_config_option"),
    ] {
        let mut r = rig(Kind::Acp);
        r.driver.start(&r.spec(Kind::Acp, mode)).await.unwrap();
        r.driver
            .send(Command::Prompt { text: "hi".into() })
            .await
            .unwrap();
        r.until(is_end).await;
        r.driver
            .send(Command::SetModel {
                model: "fake-model-2".into(),
            })
            .await
            .unwrap();
        let reply = r
            .until(|e| matches!(e.body, Body::Notice { .. } | Body::Error { .. }))
            .await;
        assert!(matches!(reply.last().unwrap().body, Body::Error { .. }));
        assert!(r
            .driver
            .switch_model("fake-model-2".into(), None)
            .await
            .is_err());
        assert_eq!(
            r.driver
                .switch_model("new-model".into(), None)
                .await
                .unwrap()
                .as_deref(),
            Some("new-model")
        );
        let changes: Vec<_> = r
            .logged()
            .into_iter()
            .filter(|m| m["method"] == method)
            .collect();
        assert_eq!(changes.len(), 1);
        if mode == "plaincfgrefresh" {
            assert_eq!(changes[0]["params"]["configId"], "updated-model-selector");
            assert_eq!(changes[0]["params"]["value"], "new-model");
        } else {
            assert_eq!(changes[0]["params"]["modelId"], "new-model");
        }
        r.driver.close().await.unwrap();
    }
}

#[tokio::test]
async fn acp_set_model_refuses_a_banned_model_without_asking_the_agent() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "turn");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::SetModel {
            model: format!("{}-flash", muster_core::denylist::BANNED_FAMILY),
        })
        .await
        .unwrap();
    let evs = r.until(|e| matches!(e.body, Body::Error { .. })).await;
    assert!(
        matches!(&evs.last().unwrap().body, Body::Error { message, .. } if message == "that model is not allowed")
    );
    assert!(!r
        .logged()
        .iter()
        .any(|m| m["method"].as_str().is_some_and(|x| x.contains("set_"))));
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn acp_set_model_uses_the_advertised_method_or_says_it_cannot() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "turn");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::SetModel {
            model: "fake-model-2".into(),
        })
        .await
        .unwrap();
    let evs = r.until(|e| matches!(e.body, Body::Notice { .. })).await;
    assert!(
        matches!(&evs.last().unwrap().body, Body::Notice { message, .. } if message.contains("fake-model-2"))
    );
    assert!(r
        .logged()
        .iter()
        .any(|m| m["method"] == "session/set_model" && m["params"]["modelId"] == "fake-model-2"));
    r.driver
        .send(Command::SetModel {
            model: "nope".into(),
        })
        .await
        .unwrap();
    let evs = r.until(|e| matches!(e.body, Body::Error { .. })).await;
    assert!(matches!(
        &evs.last().unwrap().body,
        Body::Error {
            kind: ErrorKind::Agent,
            ..
        }
    ));
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn a_child_that_ignores_stdin_close_is_killed_after_the_grace_period() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "stubborn");
    r.driver.start(&spec).await.unwrap();
    let t = Instant::now();
    let exit = r.driver.close().await.unwrap();
    assert!(exit.killed, "{exit:?}");
    assert!(t.elapsed() < Duration::from_secs(5));
    // Unix reports the killing signal; Windows has no signals (TerminateJobObject: plain exit code).
    #[cfg(unix)]
    assert_eq!(exit.signal, Some(9));
    #[cfg(windows)]
    assert_eq!(exit.signal, None);
}

#[tokio::test]
async fn a_silent_agent_times_out_in_the_handshake_and_is_reaped() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::channel(64);
    let mut d = AnyDriver::new(muster_core::manifest::Driver::Acp, tx);
    let mut spec = LaunchSpec::new(
        "fake",
        "default",
        "s",
        dir.path().to_path_buf(),
        vec![
            python().into(),
            "-c".into(),
            "import time; time.sleep(60)".into(),
        ],
    );
    spec.handshake_timeout = Duration::from_millis(400);
    let t = Instant::now();
    let e = d.start(&spec).await.unwrap_err().to_string();
    assert!(e.contains("timed out"), "{e}");
    assert!(t.elapsed() < Duration::from_secs(5));
    let mut last = None;
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
        last = Some(e);
    }
    assert!(matches!(last.unwrap().body, Body::Exited { .. }));
}

#[tokio::test]
async fn a_missing_executable_is_an_error_not_a_panic() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, _rx) = mpsc::channel(8);
    let mut d = AnyDriver::new(muster_core::manifest::Driver::Acp, tx);
    let spec = LaunchSpec::new(
        "fake",
        "default",
        "s",
        dir.path().to_path_buf(),
        vec!["/no/such/agent".into()],
    );
    assert!(d
        .start(&spec)
        .await
        .unwrap_err()
        .to_string()
        .contains("cannot start"));
}

// Windows has no `/bin/sh`; the same stray lines come from a python wrapper there.
#[tokio::test]
async fn stray_stdout_lines_are_counted_not_trusted() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::channel(256);
    let mut d = AnyDriver::new(muster_core::manifest::Driver::Acp, tx);
    let script = fixture("agent_acp.py");
    let spec = LaunchSpec::new(
        "fake",
        "default",
        "s",
        dir.path().to_path_buf(),
        stray_then_fixture(&script),
    );
    d.start(&spec).await.unwrap();
    let exit = d.close().await.unwrap();
    assert_eq!(exit.unmapped.get("stray_stdout_line"), Some(&2));
    while rx.try_recv().is_ok() {}
}

/// An agent that prints two stray stdout lines, then becomes the `agent_acp.py` fixture.
#[cfg(unix)]
fn stray_then_fixture(script: &str) -> Vec<String> {
    vec![
        "/bin/sh".into(),
        "-c".into(),
        format!("echo 'Loading v1.2...'; printf '\\033]0;x\\007not json\\n'; exec python3 {script} turn"),
    ]
}

#[cfg(windows)]
fn stray_then_fixture(script: &str) -> Vec<String> {
    let code = format!(
        "import sys,subprocess; sys.stdout.write('Loading v1.2...\\n\\x1b]0;x\\x07not json\\n'); \
         sys.stdout.flush(); sys.exit(subprocess.call(['python', r'{script}', 'turn']))"
    );
    vec!["python".into(), "-c".into(), code]
}

// ---------------------------------------------------------------- Claude stream-json

/// Each API call's `usage` event is complete: Claude's `message_delta` usage may carry only the
/// output tokens, so the call's input and cache numbers come from its `message_start`. The turn's
/// aggregate (the `result` usage) is the last `usage` event before `turn_end`.
#[tokio::test]
async fn claude_per_call_usage_is_assembled_from_message_start_and_output_only_deltas() {
    let mut r = rig(Kind::Claude);
    let spec = r.spec(Kind::Claude, "partial");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "hi".into() })
        .await
        .unwrap();
    let mut evs = r.until(is_end).await;
    r.driver.close().await.unwrap();
    evs.extend(r.rest().await);
    let usage: Vec<_> = evs
        .iter()
        .filter_map(|e| match &e.body {
            Body::Usage {
                input,
                output,
                cache_read,
                cache_write,
                ..
            } => Some((*input, *output, *cache_read, *cache_write)),
            _ => None,
        })
        .collect();
    // call 1, call 2, then the turn's aggregate
    assert_eq!(
        usage,
        vec![
            (Some(3), Some(40), Some(1000), Some(500)),
            (Some(4), Some(9), Some(1500), Some(0)),
            (Some(7), Some(49), Some(2500), Some(500)),
        ]
    );
}

#[tokio::test]
async fn claude_full_turn_matches_the_golden_stream() {
    let mut r = rig(Kind::Claude);
    let spec = r.spec(Kind::Claude, "turn");
    let info = r.driver.start(&spec).await.unwrap();
    // PROVEN with the real claude: nothing is known (and nothing is emitted) before the first user frame.
    assert!(info.model_reported.is_none());
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(r.rx.try_recv().is_err());
    r.driver
        .send(Command::Prompt {
            text: "Reply with exactly: pong".into(),
        })
        .await
        .unwrap();
    let mut evs = r.until(is_end).await;
    let exit = r.driver.close().await.unwrap();
    evs.extend(r.rest().await);
    check_golden("claude_turn.jsonl", &evs);
    // closing stdin ended the child by itself
    assert_eq!((exit.code, exit.killed), (Some(0), false));
    // muster writes the user frame, and after the turn's result its two context requests
    let logged = r.logged();
    assert_eq!(logged[0]["type"], "user");
    let rest: Vec<(&str, &str)> = logged[1..]
        .iter()
        .map(|m| {
            (
                m["type"].as_str().unwrap_or(""),
                m["request"]["subtype"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert_eq!(
        rest,
        [
            ("control_request", "get_context_usage"),
            ("control_request", "mcp_status")
        ]
    );
    assert!(exit.unmapped.contains_key("system:hook_started"));
}

#[tokio::test]
async fn claude_cost_is_per_turn_not_the_running_total() {
    let mut r = rig(Kind::Claude);
    let spec = r.spec(Kind::Claude, "turn");
    r.driver.start(&spec).await.unwrap();
    let mut evs = Vec::new();
    for _ in 0..2 {
        r.driver
            .send(Command::Prompt { text: "x".into() })
            .await
            .unwrap();
        evs.extend(r.until(is_end).await);
    }
    let costs: Vec<f64> = evs
        .iter()
        .filter_map(|e| match &e.body {
            Body::Usage {
                cost_usd: Some(c), ..
            } => Some(*c),
            _ => None,
        })
        .collect();
    assert_eq!(costs.len(), 2);
    assert!(costs.iter().all(|c| (c - 0.01).abs() < 1e-9), "{costs:?}");
    // one SessionStarted for the whole session
    assert_eq!(
        evs.iter()
            .filter(|e| matches!(e.body, Body::SessionStarted { .. }))
            .count(),
        1
    );
    r.driver.close().await.unwrap();
}

fn permission_reply(log: &[Value]) -> Value {
    log.iter()
        .find(|m| m["type"] == "control_response")
        .expect("a control_response")["response"]
        .clone()
}

#[tokio::test]
async fn claude_permissions_flow_through_muster_under_both_policies() {
    let (r, evs, _) = one_turn(Kind::Claude, "perm", Policy::Bypass).await;
    let i = evs
        .iter()
        .position(|e| matches!(e.body, Body::PermissionRequest { .. }))
        .unwrap();
    assert!(
        matches!(&evs[i].body, Body::PermissionRequest { id, tool, options, .. }
        if id == "req-1" && tool == "Bash" && options.contains(&PermKind::AllowAlways))
    );
    assert!(matches!(
        &evs[i + 1].body,
        Body::PermissionDecided {
            by: Decider::Policy,
            option: PermKind::AllowOnce,
            ..
        }
    ));
    let reply = permission_reply(&r.logged());
    assert_eq!(reply["request_id"], "req-1");
    assert_eq!(reply["response"]["behavior"], "allow");
    assert_eq!(reply["response"]["updatedInput"]["command"], "ls -la");

    let mut r = rig(Kind::Claude);
    let mut spec = r.spec(Kind::Claude, "perm");
    spec.policy = Policy::Ask;
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    r.until(|e| matches!(e.body, Body::PermissionRequest { .. }))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!r.logged().iter().any(|m| m["type"] == "control_response"));
    r.driver
        .send(Command::PermissionResponse {
            id: "req-1".into(),
            option: PermKind::RejectOnce,
        })
        .await
        .unwrap();
    let evs = r.until(is_end).await;
    assert!(evs.iter().any(|e| matches!(
        &e.body,
        Body::PermissionDecided {
            by: Decider::User,
            option: PermKind::RejectOnce,
            ..
        }
    )));
    assert_eq!(
        permission_reply(&r.logged())["response"]["behavior"],
        "deny"
    );
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn claude_crash_hang_cancel_and_api_errors() {
    // crash mid-turn
    let mut r = rig(Kind::Claude);
    let spec = r.spec(Kind::Claude, "crash");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let t = Instant::now();
    let evs = r.rest().await;
    assert!(t.elapsed() < Duration::from_secs(2));
    let n = evs.len();
    assert!(
        matches!(&evs[n - 2].body, Body::Error { message, .. } if message.contains("during a turn"))
    );
    assert!(matches!(
        &evs[n - 1].body,
        Body::Exited { code: Some(9), .. }
    ));
    r.driver.close().await.unwrap();

    // SIGINT cancels: the fake ends the turn with an error result. Unix only by nature: on
    // Windows the interrupt is Ctrl-Break to the child's process group, which needs a console
    // shared with muster; CI has none, so that path is UNVERIFIED there (see README).
    #[cfg(unix)]
    {
        let mut r = rig(Kind::Claude);
        let spec = r.spec(Kind::Claude, "hang");
        r.driver.start(&spec).await.unwrap();
        r.driver
            .send(Command::Prompt { text: "x".into() })
            .await
            .unwrap();
        r.until(|e| {
            matches!(
                &e.body,
                Body::Chunk {
                    role: Role::Agent,
                    ..
                }
            )
        })
        .await;
        r.driver.send(Command::Cancel).await.unwrap();
        let evs = r.until(|e| matches!(e.body, Body::Error { .. })).await;
        assert!(
            matches!(&evs.last().unwrap().body, Body::Error { message, .. } if message == "interrupted")
        );
        r.driver.close().await.unwrap();
    }

    // a rate-limited result is a retryable rate_limit error, not a turn end
    let (_, evs, _) = one_turn_until_error(Kind::Claude, "error").await;
    let e = evs.iter().find_map(|e| match &e.body {
        Body::Error {
            kind, retryable, ..
        } => Some((*kind, *retryable)),
        _ => None,
    });
    assert_eq!(e, Some((ErrorKind::RateLimit, true)));
    // the failed turn still ends: a consumer is never left waiting for it
    assert!(evs
        .iter()
        .any(|e| matches!(&e.body, Body::TurnEnd { stop_reason, .. } if stop_reason == "error")));
}

async fn one_turn_until_error(kind: Kind, mode: &str) -> (Rig, Vec<Event>, ExitInfo) {
    let mut r = rig(kind);
    let spec = r.spec(kind, mode);
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let mut evs = r.until(is_end).await;
    let exit = r.driver.close().await.unwrap();
    evs.extend(r.rest().await);
    (r, evs, exit)
}

// ---------------------------------------------------------------- Codex app-server

#[tokio::test]
async fn codex_renders_completed_reasoning_summaries_once() {
    let mut r = rig(Kind::Codex);
    r.driver
        .start(&r.spec(Kind::Codex, "completedreasoning"))
        .await
        .unwrap();
    for _ in 0..2 {
        r.driver
            .send(Command::Prompt { text: "hi".into() })
            .await
            .unwrap();
        let events = r.until(is_end).await;
        let thoughts: Vec<_> = events
            .iter()
            .filter_map(|e| match &e.body {
                Body::Chunk {
                    role: Role::Thought,
                    text,
                } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            thoughts,
            ["thinking", "first paragraph\n\nsecond paragraph"]
        );
    }
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn codex_full_turn_matches_the_golden_stream() {
    let (r, evs, exit) = one_turn(Kind::Codex, "turn", Policy::Bypass).await;
    check_golden("codex_turn.jsonl", &evs);
    assert_eq!((exit.code, exit.killed), (Some(0), false));
    let log = r.logged();
    let methods: Vec<_> = log
        .iter()
        .map(|m| m["method"].as_str().unwrap_or("-"))
        .collect();
    // after the thread opens, the context inventory (no model call; this fake answers none of it)
    assert_eq!(
        methods,
        [
            "initialize",
            "initialized",
            "thread/start",
            "config/read",
            "skills/list",
            "mcpServerStatus/list",
            "turn/start"
        ]
    );
    assert_eq!(log[2]["params"]["approvalPolicy"], "on-request");
}

#[tokio::test]
async fn codex_remembers_cancel_until_either_start_frame_identifies_the_turn() {
    for mode in ["earlycancel-notification", "earlycancel-response"] {
        let mut r = rig(Kind::Codex);
        r.driver.start(&r.spec(Kind::Codex, mode)).await.unwrap();
        r.driver
            .send(Command::Prompt {
                text: "first".into(),
            })
            .await
            .unwrap();
        r.driver.send(Command::Cancel).await.unwrap();
        r.driver.send(Command::Cancel).await.unwrap();
        std::fs::write(r.log.with_extension("log.release"), []).unwrap();
        let events = r.until(is_end).await;
        assert!(events.iter().any(
            |e| matches!(&e.body, Body::TurnEnd { stop_reason, .. } if stop_reason == "interrupted")
        ));
        r.driver
            .send(Command::Prompt {
                text: "second".into(),
            })
            .await
            .unwrap();
        let events = r.until(is_end).await;
        assert!(events.iter().any(
            |e| matches!(&e.body, Body::TurnEnd { stop_reason, .. } if stop_reason == "completed")
        ));
        r.driver.close().await.unwrap();
        let ids: Vec<_> = r
            .logged()
            .into_iter()
            .filter(|v| v["method"] == "turn/interrupt")
            .map(|v| v["params"]["turnId"].clone())
            .collect();
        assert_eq!(ids, [serde_json::json!("turn-1")]);
    }
}

#[tokio::test]
async fn codex_usage_is_per_turn_not_the_thread_total() {
    let mut r = rig(Kind::Codex);
    let spec = r.spec(Kind::Codex, "turn");
    r.driver.start(&spec).await.unwrap();
    let mut evs = Vec::new();
    for _ in 0..2 {
        r.driver
            .send(Command::Prompt { text: "x".into() })
            .await
            .unwrap();
        evs.extend(r.until(is_end).await);
    }
    let inputs: Vec<_> = evs
        .iter()
        .filter_map(|e| match &e.body {
            Body::Usage { input, .. } => *input,
            _ => None,
        })
        .collect();
    // each turn's own 1,000 input tokens, of which 600 were read from the cache: 400 uncached
    assert_eq!(inputs, [400, 400]);
    r.driver.close().await.unwrap();
}

/// (input, cache_read, cache_write, context_used, context_cache_read, context_cache_write) of
/// each usage event.
type CacheRow = (
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
    Option<u64>,
);

fn cache_rows(evs: &[Event]) -> Vec<CacheRow> {
    evs.iter()
        .filter_map(|e| match &e.body {
            Body::Usage {
                input,
                cache_read,
                cache_write,
                context_used,
                context_cache_read,
                context_cache_write,
                ..
            } => Some((
                *input,
                *cache_read,
                *cache_write,
                *context_used,
                *context_cache_read,
                *context_cache_write,
            )),
            _ => None,
        })
        .collect()
}

/// Codex's `inputTokens` holds the cache (OpenAI counts `cachedInputTokens` and
/// `cacheWriteInputTokens` inside it): the usage event's `input` is the uncached rest. A live turn
/// of gpt-6.2-astra (2026-11-28, python-slugify): 205,218 input with 168,960 read from the cache
/// is 36,258 uncached, and the call's context is still its whole input and output. It sent no
/// `cacheWriteInputTokens`: the writes are unknown (`None`, not 0), in the event and in the turn
/// ledger's row.
#[tokio::test]
async fn codex_input_is_the_uncached_rest_and_an_absent_count_stays_unknown() {
    let (_r, evs, _) = one_turn(Kind::Codex, "live", Policy::Bypass).await;
    assert_eq!(
        cache_rows(&evs),
        [(
            Some(36_258),
            Some(168_960),
            None,
            Some(205_218 + 1_830),
            Some(168_960),
            None
        )]
    );
    let mut rec = muster_core::record::TurnRecorder::default();
    rec.begin_turn();
    let mut rows = Vec::new();
    for e in &evs {
        rows.extend(rec.feed(e));
    }
    rows.extend(rec.flush());
    let [row] = &rows[..] else {
        panic!("one turn row: {rows:?}")
    };
    assert_eq!(
        (
            row["input"].clone(),
            row["cache_read"].clone(),
            row["cache_write"].clone()
        ),
        (json!(36_258), json!(168_960), Value::Null)
    );
    assert_eq!(row["stop_reason"], "completed");
}

/// OpenAI's documented example: 12,000 input of which 4,000 were read from the cache and 7,000
/// written to it leaves 1,000 uncached; the writes are the call's own too.
#[tokio::test]
async fn codex_cache_writes_come_out_of_the_input_too() {
    let (_r, evs, _) = one_turn(Kind::Codex, "writes", Policy::Bypass).await;
    assert_eq!(
        cache_rows(&evs),
        [(
            Some(1_000),
            Some(4_000),
            Some(7_000),
            Some(12_050),
            Some(4_000),
            Some(7_000)
        )]
    );
}

/// Codex's tool-like items (`mcpToolCall`, `webSearch`, `dynamicToolCall`, read from the schema
/// of codex-cli 0.167.2) become tool calls named the way muster counts them; an item that only
/// arrives complete is announced first; an item nobody maps stays unmapped.
#[tokio::test]
async fn codex_tool_like_items_become_tool_calls() {
    let (_r, evs, exit) = one_turn(Kind::Codex, "tools", Policy::Bypass).await;
    let calls: Vec<(String, Option<String>, ToolKind)> = evs
        .iter()
        .filter_map(|e| match &e.body {
            Body::ToolCall { id, tool, kind, .. } => Some((id.clone(), tool.clone(), *kind)),
            _ => None,
        })
        .collect();
    let named = |id: &str| {
        calls
            .iter()
            .find(|c| c.0 == id)
            .unwrap_or_else(|| panic!("{id}: {calls:?}"))
    };
    assert_eq!(named("c2").1.as_deref(), Some("shell"));
    assert_eq!(named("f1").1.as_deref(), Some("apply_patch"));
    assert_eq!(
        named("k1-1").1.as_deref(),
        Some("mcp__fake_docs__read_page")
    );
    assert_eq!(named("k2-1").1.as_deref(), Some("web_search"));
    assert_eq!(named("k2-1").2, ToolKind::Fetch);
    assert_eq!(named("k3-1").1.as_deref(), Some("ns__lookup"));
    // Two start notifications for the same shell item announce one tool call.
    assert_eq!(calls.iter().filter(|c| c.0 == "c2").count(), 1);
    assert_eq!(calls.iter().filter(|c| c.0 == "k1-1").count(), 1);
    let failed = evs.iter().any(|e| matches!(&e.body, Body::ToolUpdate { id, status: ToolStatus::Failed, .. } if id == "k3-1"));
    assert!(failed, "the failed dynamic call's status is kept");
    // `sleep` is not a tool call and is not mapped
    assert!(
        exit.unmapped.contains_key("item/completed:sleep"),
        "{:?}",
        exit.unmapped
    );
    assert!(!exit
        .unmapped
        .keys()
        .any(|k| k.contains("mcpToolCall") || k.contains("webSearch")));
}

#[tokio::test]
async fn codex_approvals_under_both_policies() {
    let (r, evs, _) = one_turn(Kind::Codex, "approval", Policy::Bypass).await;
    let i = evs
        .iter()
        .position(|e| matches!(e.body, Body::PermissionRequest { .. }))
        .unwrap();
    assert!(
        matches!(&evs[i].body, Body::PermissionRequest { id, title, .. } if id == "100" && title == "rm -r build")
    );
    assert!(matches!(
        &evs[i + 1].body,
        Body::PermissionDecided {
            by: Decider::Policy,
            option: PermKind::AllowOnce,
            ..
        }
    ));
    assert!(evs
        .iter()
        .any(|e| matches!(&e.body, Body::Chunk { text, .. } if text == "decision:accept")));
    assert!(r
        .logged()
        .iter()
        .any(|m| m["id"] == 100 && m["result"]["decision"] == "accept"));

    let mut r = rig(Kind::Codex);
    let mut spec = r.spec(Kind::Codex, "approval");
    spec.policy = Policy::Ask;
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    r.until(|e| matches!(e.body, Body::PermissionRequest { .. }))
        .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!r.logged().iter().any(|m| m["id"] == 100));
    r.driver
        .send(Command::PermissionResponse {
            id: "100".into(),
            option: PermKind::AllowAlways,
        })
        .await
        .unwrap();
    let evs = r.until(is_end).await;
    assert!(evs.iter().any(
        |e| matches!(&e.body, Body::Chunk { text, .. } if text == "decision:acceptForSession")
    ));
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn codex_model_goes_into_thread_start_and_is_reported_back() {
    let mut r = rig(Kind::Codex);
    let mut spec = r.spec(Kind::Codex, "turn");
    spec.model = Some("gpt-6-astra".into());
    let info = r.driver.start(&spec).await.unwrap();
    assert_eq!(info.model_reported.as_deref(), Some("gpt-6-astra"));
    assert_eq!(info.agent_session_id.as_deref(), Some("thread-1"));
    assert!(r
        .logged()
        .iter()
        .any(|m| m["method"] == "thread/start" && m["params"]["model"] == "gpt-6-astra"));
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn codex_crash_and_failed_turn() {
    let mut r = rig(Kind::Codex);
    let spec = r.spec(Kind::Codex, "crash");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let t = Instant::now();
    let evs = r.rest().await;
    assert!(t.elapsed() < Duration::from_secs(2));
    assert!(matches!(
        &evs[evs.len() - 1].body,
        Body::Exited { code: Some(5), .. }
    ));
    assert!(evs.iter().any(
        |e| matches!(&e.body, Body::Error { message, .. } if message.contains("during a turn"))
    ));
    r.driver.close().await.unwrap();

    let (_, evs, _) = one_turn_until_error(Kind::Codex, "failed").await;
    assert!(evs.iter().any(|e| matches!(
        &e.body,
        Body::Error {
            kind: ErrorKind::Auth,
            ..
        }
    )));
    assert!(evs
        .iter()
        .any(|e| matches!(&e.body, Body::TurnEnd { stop_reason, .. } if stop_reason == "error")));
}

#[tokio::test]
async fn acp_prompt_failure_ends_the_turn_with_a_retryable_error() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "promptfail");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let evs = r.until(is_end).await;
    let n = evs.len();
    assert!(
        matches!(
            &evs[n - 2].body,
            Body::Error {
                kind: ErrorKind::RateLimit,
                retryable: true,
                ..
            }
        ),
        "{:?}",
        types(&evs)
    );
    assert!(
        matches!(&evs[n - 1].body, Body::TurnEnd { stop_reason, .. } if stop_reason == "error")
    );
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn acp_generic_internal_error_shows_the_real_reason_from_the_error_data() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "refused");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let evs = r.until(is_end).await;
    let msg = evs
        .iter()
        .find_map(|e| match &e.body {
            Body::Error { message, .. } => Some(message.clone()),
            _ => None,
        })
        .expect("an error event");
    assert!(msg.contains("402 spend guard"), "{msg}");
    assert!(msg.contains("no confirmed price"), "{msg}");
    assert!(
        !msg.contains("sk-or-v1-0123456789abcdef"),
        "secret leaked: {msg}"
    );
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn acp_reply_is_done_when_the_agent_says_so_not_when_the_held_prompt_result_arrives() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "holdend");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let evs = r.until(is_end).await;
    let end = evs.len() - 1;
    let last_agent_end = evs
        .iter()
        .rposition(|e| matches!(&e.body, Body::MessageEnd { role: Role::Agent }))
        .expect("a message_end for the reply");
    assert!(last_agent_end < end, "{:?}", types(&evs));
    assert!(
        evs[end].t - evs[last_agent_end].t >= 1000,
        "the reply closed {} ms before the turn, expected the 1.5 s hold",
        evs[end].t - evs[last_agent_end].t
    );
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn acp_cumulative_cost_that_trails_a_turn_is_charged_to_that_turn() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "latecost");
    r.driver.start(&spec).await.unwrap();
    for _ in 0..2 {
        r.driver
            .send(Command::Prompt { text: "x".into() })
            .await
            .unwrap();
    }
    let mut evs = r.until(is_end).await;
    evs.extend(r.until(is_end).await);
    tokio::time::sleep(Duration::from_millis(300)).await;
    while let Ok(e) = r.rx.try_recv() {
        evs.push(e);
    }
    let costs: Vec<f64> = evs
        .iter()
        .filter_map(|e| match &e.body {
            Body::Usage {
                cost_usd: Some(c), ..
            } => Some(*c),
            _ => None,
        })
        .collect();
    assert_eq!(costs.len(), 2, "{costs:?}");
    assert!(
        (costs[0] - 1.0).abs() < 1e-9 && (costs[1] - 2.0).abs() < 1e-9,
        "{costs:?}"
    );
    r.driver.close().await.unwrap();
}

#[tokio::test]
async fn a_credential_in_a_protocol_error_never_reaches_an_event() {
    let mut r = rig(Kind::Acp);
    let spec = r.spec(Kind::Acp, "leak");
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let mut evs = r.until(is_end).await;
    r.driver.close().await.unwrap();
    evs.extend(r.rest().await);
    let all: String = evs.iter().map(Event::to_line).collect();
    assert!(!all.contains("0123456789abcdef"), "{all}");
    assert!(all.contains("401 from upstream") && all.contains("[redacted]"));
}

#[test]
fn rpc_error_details_with_cookies_and_refresh_tokens_are_masked_at_the_source() {
    use serde_json::json;
    let uuid = "00000000-1111-2222-3333-444444444444";
    for (details, secret) in [
        (
            "Cookie: session=fakecookie1; theme=x".to_string(),
            "fakecookie1",
        ),
        ("Set-Cookie: sid=fakesid22; Path=/".to_string(), "fakesid22"),
        (
            "Authorization: Bearer fake-bearer-abc".to_string(),
            "fake-bearer-abc",
        ),
        (format!("refresh_token={uuid}"), uuid),
        ("access_token=fakeaccess".to_string(), "fakeaccess"),
        ("api_key=fakeapikey".to_string(), "fakeapikey"),
        ("password=fakepass".to_string(), "fakepass"),
        ("client_secret=fakeclient".to_string(), "fakeclient"),
    ] {
        let e = json!({"code": -32603, "message": "Internal error", "data": {"details": details}});
        let t = muster_drivers::proto::rpc_error_text(&e, "x");
        assert!(
            !t.contains(secret) && t.contains("[redacted]"),
            "{details} -> {t}"
        );
    }
}

/// Codex reroutes a turn of a session on `gpt-6-astra` to another model: the session ends with a
/// plain error before anything more of the turn is read, and it takes no more prompts.
#[tokio::test]
async fn codex_a_turn_rerouted_to_another_model_ends_the_session() {
    let mut r = rig(Kind::Codex);
    let mut spec = r.spec(Kind::Codex, "reroute");
    spec.model = Some("gpt-6-astra".into());
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let evs = r.rest().await;
    assert!(
        evs.iter().any(|e| matches!(&e.body, Body::Error { message, .. }
            if message.contains("gpt-fake-rerouted") && message.contains("gpt-6-astra") && message.contains("stopped"))),
        "{}",
        evs.iter().map(Event::to_line).collect::<Vec<_>>().join("\n")
    );
    // the rest of the rerouted turn is not taken in
    assert!(
        !evs.iter().any(|e| matches!(
            &e.body,
            Body::Chunk { .. } | Body::ToolCall { .. } | Body::TurnEnd { .. }
        )),
        "{}",
        evs.iter()
            .map(Event::to_line)
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(r
        .driver
        .send(Command::Prompt { text: "y".into() })
        .await
        .is_err());
    let _ = r.driver.close().await;
}

/// Control: a reroute that names the model the session already runs goes on.
#[tokio::test]
async fn codex_a_reroute_to_the_session_s_own_model_goes_on() {
    let mut r = rig(Kind::Codex);
    let mut spec = r.spec(Kind::Codex, "reroutesame");
    spec.model = Some("gpt-6-astra".into());
    r.driver.start(&spec).await.unwrap();
    r.driver
        .send(Command::Prompt { text: "x".into() })
        .await
        .unwrap();
    let evs = r.until(is_end).await;
    assert!(
        matches!(evs.last().map(|e| &e.body), Some(Body::TurnEnd { .. })),
        "{}",
        evs.iter()
            .map(Event::to_line)
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(!evs.iter().any(|e| matches!(&e.body, Body::Error { .. })));
    r.driver.close().await.unwrap();
}
