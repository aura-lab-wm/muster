//! "Switch model" through the real HTTP endpoint, against fixture agents only: a verified switch
//! to another plan route of the same agent and build makes that route the session's recorded
//! route, and the agent's next request uses it. Anything else (a gateway route, an id that is not
//! a route of the agent, a banned id, a DSH session, a Default session) is refused and nothing is
//! sent to the agent. MUSTER_HOME is a temp dir and the registry's agents run fixtures, so no
//! installed agent is started; this is its own test binary because MUSTER_HOME is process-wide.

mod common;
use common::*;
use muster_core::denylist::BANNED_FAMILY;
use muster_core::registry::Registry;
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

const GW: &str = "claude-nearai-gw-model";

struct Env {
    _muster_home: tempfile::TempDir,
    scratch: tempfile::TempDir,
}

static ENV: std::sync::OnceLock<Env> = std::sync::OnceLock::new();

/// The process-wide environment, built once for all tests of this binary.
fn shared() -> &'static Env {
    ENV.get_or_init(env)
}

/// A scratch directory for one test's agent logs.
fn logs() -> tempfile::TempDir {
    tempfile::tempdir_in(shared().scratch.path()).unwrap()
}

/// MUSTER_HOME with grok's model catalogue (`grok-4.7` plus a plain model it also offers) and
/// Codex's (two models its `model/list` offered), and a fake `rocco-agents` whose gateway
/// catalogue holds one model.
fn env() -> Env {
    let muster_home = tempfile::tempdir().unwrap();
    std::env::set_var("MUSTER_HOME", muster_home.path());
    // how long a switch waits for the agent's confirmation (20 s by default)
    std::env::set_var("MUSTER_SWITCH_WAIT_MS", "2000");
    std::fs::create_dir_all(muster_home.path().join("probe")).unwrap();
    let sheet = json!({"models_offered": [
        {"id": "grok-4.7", "name": "grok-4.7", "current": false},
        {"id": "fake-model-2", "name": "Two", "current": false}]});
    std::fs::write(
        muster_home.path().join("probe/grok.json"),
        sheet.to_string(),
    )
    .unwrap();
    let sheet = json!({"models_offered": [
        {"id": "gpt-6-astra", "name": "GPT-6-Astra", "current": true},
        {"id": "gpt-6-nova", "name": "GPT-6-Nova", "current": false}]});
    std::fs::write(
        muster_home.path().join("probe/codex.json"),
        sheet.to_string(),
    )
    .unwrap();
    let scratch = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = scratch.path().join("rocco-agents");
        let cat = json!({"models": [{"id": GW, "group": "NEAR", "label": "NEAR gw", "ctx": 1000,
            "cost_per_token": {"input": 1e-8, "out": 1e-8, "cache_read": null},
            "billing": "metered", "api_base": "x.test", "upstream": "u/u"}]});
        std::fs::write(&bin, format!("#!/bin/sh\ncat <<'EOF'\n{cat}\nEOF\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("MUSTER_ROCCO_AGENTS", &bin);
    }
    Env {
        _muster_home: muster_home,
        scratch,
    }
}

/// The builtin agents (Codex's routes are the two models of its catalogue in MUSTER_HOME).
fn registry() -> Registry {
    Registry::builtin().unwrap()
}

fn argv(script: &str, mode: &str, log: &Path, extra: &[&str]) -> Vec<String> {
    let mut v = fake(script, mode);
    v.push(log.to_string_lossy().into_owned());
    v.extend(extra.iter().map(|s| s.to_string()));
    v
}

fn logged(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

async fn start(s: &Srv, agent: &str, route: Option<&str>) -> String {
    let mut b = json!({"agent": agent, "cwd": s.repo.path(), "permission": "bypass"});
    if let Some(r) = route {
        b["route"] = json!(r);
    }
    let v = s.post_json("/api/v1/sessions", b).await;
    let id = v["id"].as_str().unwrap().to_string();
    for _ in 0..200 {
        let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
        match d["status"].as_str() {
            Some("starting") => tokio::time::sleep(Duration::from_millis(50)).await,
            Some("error") => panic!("the session did not start: {d}"),
            _ => return id,
        }
    }
    panic!("the session never opened");
}

async fn switch(s: &Srv, id: &str, model: &str) -> (u16, Value) {
    let r = s
        .post(
            &format!("/api/v1/sessions/{id}/model"),
            json!({"model": model}),
        )
        .await;
    let code = r.status().as_u16();
    (code, r.json().await.unwrap_or(Value::Null))
}

async fn route_of(s: &Srv, id: &str) -> String {
    let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    d["route"].as_str().unwrap().to_string()
}

fn sent(log: &Path, pred: impl Fn(&Value) -> bool) -> usize {
    logged(log).iter().filter(|m| pred(m)).count()
}

/// Wait (up to 5 s) until at least `n` logged messages match: the fixture logs what it reads.
async fn wait_sent(log: &Path, n: usize, pred: impl Fn(&Value) -> bool + Copy) -> usize {
    for _ in 0..100 {
        if sent(log, pred) >= n {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    sent(log, pred)
}

fn claude_set_model(m: &Value) -> bool {
    m["request"]["subtype"] == "set_model"
}

fn acp_select(m: &Value) -> bool {
    matches!(
        m["method"].as_str(),
        Some("session/set_model" | "session/set_config_option")
    )
}

/// Every refusal: an error status, the recorded route unchanged and nothing more sent to the agent.
async fn refuses(
    s: &Srv,
    id: &str,
    model: &str,
    log: &Path,
    count: impl Fn(&Value) -> bool,
    route: &str,
    why: &str,
) {
    let before = sent(log, &count);
    let (code, body) = switch(s, id, model).await;
    assert!(
        code >= 400,
        "{why}: the switch was accepted ({code} {body})"
    );
    assert!(body["error"].is_string(), "{why}: {body}");
    assert!(
        !muster_core::denylist::is_banned(&body.to_string()),
        "{why}: {body}"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        sent(log, &count),
        before,
        "{why}: something reached the agent"
    );
    assert_eq!(route_of(s, id).await, route, "{why}: the route changed");
}

async fn server(overrides: &[(&str, Vec<String>)]) -> Srv {
    shared();
    Srv::with(overrides, |c| c.registry = Some(registry())).await
}

#[tokio::test]
async fn claude_follows_a_switch_to_another_plan_route_and_refuses_the_rest() {
    let d = logs();
    let log = d.path().join("claude.log");
    let s = server(&[("claude", argv("agent_claude.py", "ctlok", &log, &[]))]).await;
    let id = start(&s, "claude", Some("haiku-5.5")).await;
    assert_eq!(route_of(&s, &id).await, "haiku-5.5");
    let (code, body) = switch(&s, &id, "sonnet").await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(
        route_of(&s, &id).await,
        "sonnet",
        "the recorded route follows"
    );
    assert_eq!(wait_sent(&log, 1, claude_set_model).await, 1);
    let sm: Vec<Value> = logged(&log).into_iter().filter(claude_set_model).collect();
    assert_eq!(sm[0]["request"]["model"], "sonnet", "{sm:?}");
    // the switch is in the replay, and the list shows the new route
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert!(ev.to_string().contains("model switched to sonnet"), "{ev}");
    let list = s.get_json("/api/v1/sessions").await;
    assert!(list
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["id"] == id && x["route"] == "sonnet"));
    // refusals: nothing more reaches the agent
    refuses(
        &s,
        &id,
        GW,
        &log,
        claude_set_model,
        "sonnet",
        "claude gateway route",
    )
    .await;
    refuses(
        &s,
        &id,
        "no-such-model",
        &log,
        claude_set_model,
        "sonnet",
        "claude unknown id",
    )
    .await;
    refuses(
        &s,
        &id,
        &format!("{BANNED_FAMILY}-x"),
        &log,
        claude_set_model,
        "sonnet",
        "claude banned id",
    )
    .await;
    // a Default session has no recorded route to follow
    let dflt = start(&s, "claude", None).await;
    let (code, _) = switch(&s, &dflt, "sonnet").await;
    assert!(code >= 400, "a Default session was switched");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(sent(&log, claude_set_model), 1);
    s.stop().await;
}

async fn status_of(s: &Srv, id: &str) -> String {
    let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
    d["status"].as_str().unwrap_or("?").to_string()
}

#[tokio::test]
async fn claude_switch_the_agent_refuses_records_nothing_and_keeps_the_session() {
    let d = logs();
    let log = d.path().join("claude.log");
    let s = server(&[("claude", argv("agent_claude.py", "ctlrefuse", &log, &[]))]).await;
    let id = start(&s, "claude", Some("haiku-5.5")).await;
    let (code, body) = switch(&s, &id, "sonnet").await;
    assert!(code >= 400, "a refused switch was accepted ({code} {body})");
    assert!(
        body["error"].as_str().unwrap().contains("refused"),
        "{body}"
    );
    assert_eq!(route_of(&s, &id).await, "haiku-5.5", "the route changed");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!["exited", "error"].contains(&status_of(&s, &id).await.as_str()));
    s.stop().await;
}

#[tokio::test]
async fn claude_switch_completes_only_when_the_agent_confirms() {
    let d = logs();
    let log = d.path().join("claude.log");
    let s = server(&[("claude", argv("agent_claude.py", "ctldelay", &log, &[]))]).await;
    let id = start(&s, "claude", Some("haiku-5.5")).await;
    let t = std::time::Instant::now();
    let (code, body) = switch(&s, &id, "sonnet").await;
    assert_eq!(code, 200, "{body}");
    assert!(
        t.elapsed() >= Duration::from_millis(500),
        "the switch was reported before the agent answered: {:?}",
        t.elapsed()
    );
    assert_eq!(route_of(&s, &id).await, "sonnet");
    s.stop().await;
}

#[tokio::test]
async fn claude_switch_never_acknowledged_ends_the_session_and_records_nothing() {
    let d = logs();
    let log = d.path().join("claude.log");
    let s = server(&[("claude", argv("agent_claude.py", "ctlnever", &log, &[]))]).await;
    let id = start(&s, "claude", Some("haiku-5.5")).await;
    let (code, body) = switch(&s, &id, "sonnet").await;
    assert!(
        code >= 400,
        "an unconfirmed switch was accepted ({code} {body})"
    );
    assert_eq!(route_of(&s, &id).await, "haiku-5.5", "the route changed");
    let mut st = String::new();
    for _ in 0..100 {
        st = status_of(&s, &id).await;
        if ["exited", "error"].contains(&st.as_str()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(["exited", "error"].contains(&st.as_str()), "still {st}");
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert!(!ev.to_string().contains("model switched"), "{ev}");
    let r = s
        .post(
            &format!("/api/v1/sessions/{id}/prompt"),
            json!({"text": "hi"}),
        )
        .await;
    assert!(
        r.status().as_u16() >= 400,
        "the ended session took a prompt"
    );
    s.stop().await;
}

#[tokio::test]
async fn codex_follows_a_switch_and_its_next_turn_asks_for_the_new_model() {
    let d = logs();
    let log = d.path().join("codex.log");
    let s = server(&[("codex", argv("agent_codex.py", "turn", &log, &[]))]).await;
    let id = start(&s, "codex", Some("gpt-6-astra")).await;
    let (code, body) = switch(&s, &id, "gpt-6-nova").await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(route_of(&s, &id).await, "gpt-6-nova");
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "hello"}),
    )
    .await;
    let turns = |m: &Value| m["method"] == "turn/start";
    assert_eq!(wait_sent(&log, 1, turns).await, 1);
    let turn = logged(&log).into_iter().find(turns).unwrap();
    assert_eq!(turn["params"]["model"], "gpt-6-nova", "{turn}");
    let starts = |m: &Value| m["method"] == "thread/start" || m["method"] == "turn/start";
    refuses(
        &s,
        &id,
        GW,
        &log,
        starts,
        "gpt-6-nova",
        "codex gateway route",
    )
    .await;
    refuses(
        &s,
        &id,
        "no-such-model",
        &log,
        starts,
        "gpt-6-nova",
        "codex unknown id",
    )
    .await;
    refuses(
        &s,
        &id,
        &format!("{BANNED_FAMILY}-x"),
        &log,
        starts,
        "gpt-6-nova",
        "codex banned id",
    )
    .await;
    s.stop().await;
}

#[tokio::test]
async fn an_acp_agent_confirms_the_switch_then_is_pinned_to_it() {
    let d = logs();
    let log = d.path().join("grok.log");
    let s = server(&[("grok", argv("agent_acp.py", "turn", &log, &["grok-4.7"]))]).await;
    let id = start(&s, "grok", Some("grok-4.7")).await;
    let before = sent(&log, acp_select);
    let (code, body) = switch(&s, &id, "fake-model-2").await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(route_of(&s, &id).await, "fake-model-2");
    let sel: Vec<Value> = logged(&log)
        .into_iter()
        .filter(acp_select)
        .skip(before)
        .collect();
    assert_eq!(sel.len(), 1, "{sel:?}");
    assert_eq!(sel[0]["params"]["modelId"], "fake-model-2");
    refuses(
        &s,
        &id,
        GW,
        &log,
        acp_select,
        "fake-model-2",
        "grok gateway route",
    )
    .await;
    refuses(
        &s,
        &id,
        "no-such-model",
        &log,
        acp_select,
        "fake-model-2",
        "grok unknown id",
    )
    .await;
    refuses(
        &s,
        &id,
        &format!("{BANNED_FAMILY}-x"),
        &log,
        acp_select,
        "fake-model-2",
        "grok banned id",
    )
    .await;
    let dflt = start(&s, "grok", None).await;
    let n = sent(&log, acp_select);
    let (code, _) = switch(&s, &dflt, "fake-model-2").await;
    assert!(code >= 400, "a Default session was switched");
    assert_eq!(sent(&log, acp_select), n);
    // the session still works on the new route
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "hello"}),
    )
    .await;
    assert_eq!(
        wait_sent(&log, 1, |m| m["method"] == "session/prompt").await,
        1
    );
    s.stop().await;
}

// DSH runs on a gateway route: the fake `rocco-agents` that serves the gateway catalogue is a
// shell script, set up on Unix only (see `env`).
#[cfg(unix)]
#[tokio::test]
async fn a_dsh_session_is_pinned_by_its_overlay_and_never_switches() {
    let d = logs();
    let log = d.path().join("dsh.log");
    let s = server(&[("dsh", argv("agent_acp.py", "cfgmodel", &log, &[GW]))]).await;
    let id = start(&s, "dsh", Some(GW)).await;
    refuses(&s, &id, "fake-model-2", &log, acp_select, GW, "dsh").await;
    refuses(&s, &id, GW, &log, acp_select, GW, "dsh same route").await;
    s.stop().await;
}

/// Prompt and wait (up to 10 s) until the session has finished `n` turns.
async fn turn(s: &Srv, id: &str, n: usize) {
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "say ok"}),
    )
    .await;
    for _ in 0..200 {
        let d = s.get_json(&format!("/api/v1/sessions/{id}")).await;
        let done = d["turns"].as_array().map_or(0, Vec::len);
        if done >= n && d["status"] == "idle" {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("turn {n} never ended");
}

/// The model `turns.jsonl` records for one turn of a session (waits up to 5 s for the row).
async fn turn_model(s: &Srv, id: &str, n: u64) -> Value {
    let p = s.home.path().join("turns.jsonl");
    for _ in 0..100 {
        let rows: Vec<Value> = std::fs::read_to_string(&p)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        if let Some(r) = rows.iter().find(|r| r["session"] == id && r["turn"] == n) {
            return r["model_reported"].clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no turn row {n} for {id}");
}

/// The warn notices about the model that came after the switch's own notice.
async fn mismatches_after_switch(s: &Srv, id: &str) -> Vec<String> {
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let all = ev["events"].as_array().cloned().unwrap_or_default();
    let at = all
        .iter()
        .position(|e| {
            e["type"] == "notice"
                && e["message"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("model switched"))
        })
        .expect("the switch notice");
    all[at..]
        .iter()
        .filter(|e| e["type"] == "notice" && e["level"] == "warn")
        .filter_map(|e| e["message"].as_str().map(str::to_string))
        .filter(|m| m.contains("mismatch"))
        .collect()
}

async fn model_reported(s: &Srv, id: &str) -> Value {
    s.get_json(&format!("/api/v1/sessions/{id}")).await["model_reported"].clone()
}

// PROVEN on the installed claude 2.1.325 (2026-11-16, haiku -> sonnet through this endpoint): the
// set_model reply names the resolved model (claude-sonnet-5-5) and the next turn's system/init
// names it too. The session reports that model, and the turn is recorded on it, not on the alias
// the route asked for or the model the session started on. The fixture plays those real strings.
#[tokio::test]
async fn claude_switch_reports_the_model_claude_confirmed_and_records_the_next_turn_on_it() {
    let d = logs();
    let log = d.path().join("claude.log");
    let s = server(&[(
        "claude",
        argv("agent_claude.py", "real", &log, &["claude-haiku-5-5"]),
    )])
    .await;
    let id = start(&s, "claude", Some("haiku-5.5")).await;
    turn(&s, &id, 1).await;
    assert_eq!(turn_model(&s, &id, 1).await, "claude-haiku-5-5");
    let (code, body) = switch(&s, &id, "sonnet").await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(
        model_reported(&s, &id).await,
        "claude-sonnet-5-5",
        "the session reports the model claude confirmed, not the route's alias"
    );
    turn(&s, &id, 2).await;
    assert_eq!(model_reported(&s, &id).await, "claude-sonnet-5-5");
    assert_eq!(
        turn_model(&s, &id, 2).await,
        "claude-sonnet-5-5",
        "the turn after the switch is recorded on the new model"
    );
    let warned = mismatches_after_switch(&s, &id).await;
    assert!(warned.is_empty(), "{warned:?}");
    s.stop().await;
}

/// A success that names another model than the one asked for leaves the agent's model unknown:
/// the session ends and nothing is recorded.
#[tokio::test]
async fn claude_switch_confirmed_with_another_model_ends_the_session() {
    let d = logs();
    let log = d.path().join("claude.log");
    let s = server(&[("claude", argv("agent_claude.py", "ctlother", &log, &[]))]).await;
    let id = start(&s, "claude", Some("haiku-5.5")).await;
    let (code, body) = switch(&s, &id, "sonnet").await;
    assert!(
        code >= 400,
        "a switch confirmed with another model was accepted ({code} {body})"
    );
    assert_eq!(route_of(&s, &id).await, "haiku-5.5", "the route changed");
    let mut st = String::new();
    for _ in 0..100 {
        st = status_of(&s, &id).await;
        if ["exited", "error"].contains(&st.as_str()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(["exited", "error"].contains(&st.as_str()), "still {st}");
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    assert!(!ev.to_string().contains("model switched"), "{ev}");
    s.stop().await;
}

/// Claude names the model of every turn in that turn's system/init: a turn after a confirmed switch
/// that runs another model than the switched-to one ends the session with a plain error naming
/// both, and nothing more reaches claude.
#[tokio::test]
async fn claude_turn_after_a_switch_that_reports_another_model_ends_the_session() {
    let d = logs();
    let log = d.path().join("claude.log");
    let s = server(&[(
        "claude",
        argv("agent_claude.py", "realstay", &log, &["claude-haiku-5-5"]),
    )])
    .await;
    let id = start(&s, "claude", Some("haiku-5.5")).await;
    turn(&s, &id, 1).await;
    let (code, body) = switch(&s, &id, "sonnet").await;
    assert_eq!(code, 200, "{body}");
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "say ok"}),
    )
    .await;
    let mut st = String::new();
    for _ in 0..100 {
        st = status_of(&s, &id).await;
        if ["exited", "error"].contains(&st.as_str()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(["exited", "error"].contains(&st.as_str()), "still {st}");
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let ended = ev["events"].as_array().into_iter().flatten().any(|e| {
        e["type"] == "error"
            && e["message"].as_str().is_some_and(|m| {
                m.contains("claude-haiku-5-5") && m.contains("sonnet") && m.contains("stopped")
            })
    });
    assert!(ended, "{ev}");
    s.post(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "again"}),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        sent(&log, |m| m["type"] == "user"),
        2,
        "a prompt reached claude after the session ended"
    );
    s.stop().await;
}

/// The first turn of a session runs another model than its route's (claude names it in that
/// turn's system/init): the session ends with a plain error naming both, none of that turn is in
/// the replay, and a later prompt never reaches claude.
#[tokio::test]
async fn claude_first_turn_on_another_model_than_the_route_ends_the_session() {
    let d = logs();
    let log = d.path().join("claude.log");
    let s = server(&[(
        "claude",
        argv("agent_claude.py", "real", &log, &["claude-sonnet-5-5"]),
    )])
    .await;
    let id = start(&s, "claude", Some("haiku-5.5")).await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "say ok"}),
    )
    .await;
    let mut st = String::new();
    for _ in 0..100 {
        st = status_of(&s, &id).await;
        if ["exited", "error"].contains(&st.as_str()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(["exited", "error"].contains(&st.as_str()), "still {st}");
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let events = ev["events"].as_array().cloned().unwrap_or_default();
    assert!(
        events.iter().any(|e| e["type"] == "error"
            && e["message"].as_str().is_some_and(|m| {
                m.contains("claude-sonnet-5-5") && m.contains("haiku-5.5") && m.contains("stopped")
            })),
        "{ev}"
    );
    assert!(!events.iter().any(|e| e["type"] == "chunk"), "{ev}");
    s.post(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "again"}),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        sent(&log, |m| m["type"] == "user"),
        1,
        "a prompt reached claude after the session ended"
    );
    s.stop().await;
}

/// Claude accepts the route's model at the turn's init, then falls back mid-turn to another
/// (`system/model_fallback`, the shape in the installed claude's code): the session ends with a
/// plain error naming both, nothing on the fallback model is in the replay, the turn is not
/// recorded on it, and a later prompt never reaches claude.
#[tokio::test]
async fn claude_fallback_after_an_accepted_init_ends_the_session() {
    let d = logs();
    let log = d.path().join("claude.log");
    let s = server(&[(
        "claude",
        argv(
            "agent_claude.py",
            "realfallback",
            &log,
            &["claude-haiku-5-5", "claude-sonnet-5-5"],
        ),
    )])
    .await;
    let id = start(&s, "claude", Some("haiku-5.5")).await;
    s.post_json(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "say ok"}),
    )
    .await;
    let mut st = String::new();
    for _ in 0..100 {
        st = status_of(&s, &id).await;
        if ["exited", "error"].contains(&st.as_str()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(["exited", "error"].contains(&st.as_str()), "still {st}");
    let ev = s.get_json(&format!("/api/v1/sessions/{id}/events")).await;
    let events = ev["events"].as_array().cloned().unwrap_or_default();
    assert!(
        events.iter().any(|e| e["type"] == "error"
            && e["message"].as_str().is_some_and(|m| {
                m.contains("fell back")
                    && m.contains("claude-sonnet-5-5")
                    && m.contains("haiku-5.5")
                    && m.contains("stopped")
            })),
        "{ev}"
    );
    assert!(!events.iter().any(|e| e["type"] == "chunk"), "{ev}");
    let rows = std::fs::read_to_string(s.home.path().join("turns.jsonl")).unwrap_or_default();
    assert!(
        !rows
            .lines()
            .any(|l| l.contains(&id) && l.contains("claude-sonnet-5-5")),
        "{rows}"
    );
    s.post(
        &format!("/api/v1/sessions/{id}/prompt"),
        json!({"text": "again"}),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        sent(&log, |m| m["type"] == "user"),
        1,
        "a prompt reached claude after the session ended"
    );
    s.stop().await;
}

// PROVEN on the installed grok 1.0.77 (2026-11-16, grok-4.7 -> grok-4.7-build-fast through this
// endpoint): the turn after the switch runs the new model (its prompt result names it in
// `_meta.modelId`), so its turn row names it too.
#[tokio::test]
async fn an_acp_agent_s_turn_after_a_switch_is_recorded_on_the_new_model() {
    let d = logs();
    let log = d.path().join("grok.log");
    let s = server(&[("grok", argv("agent_acp.py", "turn", &log, &["grok-4.7"]))]).await;
    let id = start(&s, "grok", Some("grok-4.7")).await;
    turn(&s, &id, 1).await;
    assert_eq!(turn_model(&s, &id, 1).await, "grok-4.7");
    let (code, body) = switch(&s, &id, "fake-model-2").await;
    assert_eq!(code, 200, "{body}");
    assert_eq!(model_reported(&s, &id).await, "fake-model-2");
    turn(&s, &id, 2).await;
    assert_eq!(turn_model(&s, &id, 2).await, "fake-model-2");
    s.stop().await;
}
