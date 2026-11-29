//! A Claude session reports what is in its context window: after every turn's `result`, while a
//! turn runs (after an API call that goes on to a tool and after a tool result, throttled), and on
//! demand (`Command::ContextUsage`), as a `context_usage` event. The fixture answers the control
//! requests `get_context_usage` and `mcp_status` with the shapes the real claude 2.1.325 writes
//! (PROVEN 2026-11-16, see docs/design/context-window/CONTRACT.md).

use muster_core::event::*;
use muster_core::registry::Registry;
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts};
use muster_drivers::Command;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::sync::mpsc;

fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/agent_claude.py")
}

struct Run {
    s: Session,
    rx: mpsc::Receiver<Event>,
    log: PathBuf,
    _d: tempfile::TempDir,
}

async fn open(mode: &str) -> Run {
    let d = tempfile::tempdir().unwrap();
    let log = d.path().join("log");
    let o = PlanOpts {
        agent: "claude".into(),
        cwd: d.path().to_path_buf(),
        argv_override: Some(vec![
            python().into(),
            script().to_string_lossy().into_owned(),
            mode.into(),
            log.to_string_lossy().into_owned(),
        ]),
        ..PlanOpts::default()
    };
    let p = plan(
        &Registry::builtin().unwrap(),
        &o,
        muster_core::routes::Gateway::default,
    )
    .unwrap();
    let (tx, rx) = mpsc::channel(4096);
    let s = Session::open(
        p,
        SessionOpts {
            home: d.path().join("home"),
            snapshots: false,
        },
        tx,
    )
    .await
    .unwrap();
    Run { s, rx, log, _d: d }
}

async fn until<F: Fn(&Body) -> bool>(rx: &mut mpsc::Receiver<Event>, f: F) -> Vec<Body> {
    let mut seen = vec![];
    loop {
        let e = tokio::time::timeout(Duration::from_secs(20), rx.recv())
            .await
            .expect("timed out")
            .expect("stream ended");
        let stop = f(&e.body);
        seen.push(e.body);
        if stop {
            return seen;
        }
    }
}

fn is_ctx(b: &Body) -> bool {
    matches!(b, Body::ContextUsage { .. })
}

fn snap(seen: &[Body]) -> ContextSnapshot {
    seen.iter()
        .find_map(|b| match b {
            Body::ContextUsage { snapshot } => Some((**snapshot).clone()),
            _ => None,
        })
        .expect("a context_usage event")
}

/// The control requests the fixture read, by subtype, with their ids.
fn control_requests(log: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["type"] == "control_request")
        .map(|m| {
            (
                m["request_id"].as_str().unwrap_or("").to_string(),
                m["request"]["subtype"].as_str().unwrap_or("").to_string(),
            )
        })
        .collect()
}

#[tokio::test]
async fn a_snapshot_follows_every_turn() {
    let mut r = open("ctx").await;
    r.s.prompt("one").await.unwrap();
    // the turn end comes first, then the snapshot of that turn
    let seen = until(&mut r.rx, is_ctx).await;
    let end = seen
        .iter()
        .position(|b| matches!(b, Body::TurnEnd { .. }))
        .expect("the turn end");
    assert!(end < seen.len() - 1, "the snapshot follows the turn end");
    let s = snap(&seen);
    assert_eq!((s.turn, s.total, s.max), (1, 16_700, 1_000_000));
    assert_eq!(s.source, "claude get_context_usage");
    assert_eq!(s.autocompact_threshold, None, "the fixture sends none");
    let ids: Vec<&str> = s.categories.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids[0], "system_prompt");
    assert!(ids.contains(&"mcp_tools_deferred") && ids.contains(&"free_space"));
    let kind = |id: &str| {
        s.categories
            .iter()
            .find(|c| c.id == id)
            .unwrap()
            .kind
            .clone()
    };
    assert_eq!(kind("mcp_tools_deferred"), "deferred");
    assert_eq!(kind("autocompact_buffer"), "buffer");
    // memory file paths show `~/` for the home
    assert_eq!(s.memory_files[0].path, "~/.claude/CLAUDE.md");
    assert_eq!(s.memory_files[0].kind, "User");
    assert_eq!(s.memory_files[1].path, "/work/CLAUDE.md");
    // MCP: grouped by server, status merged from mcp_status on the normalised name
    let m = &s.mcp;
    assert_eq!(
        (m.tokens_loaded, m.tokens_instructions, m.tokens_deferred),
        (150, 700, 4000)
    );
    let by = |n: &str| {
        m.servers
            .iter()
            .find(|x| x.name == n)
            .unwrap_or_else(|| panic!("{n}: {m:?}"))
    };
    let docs = by("claude.ai Fake Docs");
    assert_eq!(
        (docs.status.as_str(), docs.tools, docs.tokens),
        ("connected", 2, 2650)
    );
    let stdio = by("plugin:fake:stdio");
    assert_eq!(
        (stdio.status.as_str(), stdio.tools, stdio.tokens),
        ("connected", 1, 1500)
    );
    let login = by("needs-login");
    assert_eq!(
        (login.status.as_str(), login.tools, login.tokens),
        ("needs-auth", 0, 0)
    );
    // messages: calls and results, `other` = redirected + unattributed, by tool
    assert_eq!(
        (
            s.messages.tool_calls,
            s.messages.tool_results,
            s.messages.other
        ),
        (38, 25, 5)
    );
    assert_eq!(
        s.messages.tools_by_type,
        vec![NamedTokens {
            name: "Bash".into(),
            tokens: 63
        }]
    );
    assert_eq!(s.messages.attachments_by_type.len(), 2);
    // counts
    assert_eq!(
        s.agents,
        Some(ContextCount {
            count: 1,
            tokens: 70
        })
    );
    assert_eq!(
        s.skills,
        Some(ContextCount {
            count: 5,
            tokens: 400
        })
    );
    assert_eq!(
        s.slash_commands,
        Some(ContextCount {
            count: 12,
            tokens: 90
        })
    );
    // the tool calls are counted by the server, not here
    assert!(s.tool_calls.is_empty());

    r.s.prompt("two").await.unwrap();
    let turn2 = |b: &Body| matches!(b, Body::ContextUsage { snapshot } if snapshot.turn == 2);
    let seen = until(&mut r.rx, turn2).await;
    let s2 = snap(&seen[seen.len() - 1..]);
    assert_eq!((s2.turn, s2.total), (2, 17_700));
    tokio::time::sleep(Duration::from_millis(500)).await;

    // each request has an id of its own kind, never an `muster-<n>` set_model id. The fixture's turn
    // calls a tool, so the context is also asked for DURING a turn (this fixture answers only between
    // turns), at most once per 2 s: turn 1 asks during and after it, turn 2 (inside the 2 s) after it
    let reqs = control_requests(&r.log);
    assert!(reqs.len() >= 6 && reqs.len().is_multiple_of(2), "{reqs:?}");
    for (id, sub) in &reqs {
        match sub.as_str() {
            "get_context_usage" => assert!(id.starts_with("muster-ctx-"), "{id}"),
            "mcp_status" => assert!(id.starts_with("muster-mcp-"), "{id}"),
            other => panic!("{other}"),
        }
    }
    let _ = r.s.close().await;
}

#[tokio::test]
async fn a_refresh_on_demand_asks_again_without_a_turn() {
    let mut r = open("ctx").await;
    // before any prompt: turn 0
    r.s.send(Command::ContextUsage).await.unwrap();
    let s0 = snap(&until(&mut r.rx, is_ctx).await);
    assert_eq!((s0.turn, s0.total), (0, 15_700));
    r.s.prompt("one").await.unwrap();
    let _ = until(&mut r.rx, is_ctx).await; // the automatic one
    r.s.send(Command::ContextUsage).await.unwrap();
    let again = snap(&until(&mut r.rx, is_ctx).await);
    assert_eq!(again.turn, 1);
    // three snapshots = three request pairs
    assert_eq!(control_requests(&r.log).len(), 6);
    let _ = r.s.close().await;
}

#[tokio::test]
async fn an_error_answer_leaves_the_session_alive_with_one_notice() {
    let mut r = open("ctxold").await;
    r.s.prompt("one").await.unwrap();
    let seen = until(&mut r.rx, |b| matches!(b, Body::Notice { .. })).await;
    assert!(
        !seen.iter().any(|b| matches!(b, Body::Error { .. })),
        "{seen:?}"
    );
    assert!(!seen.iter().any(is_ctx));
    // the session goes on: a second turn, and a refresh, with no second notice and no error
    r.s.send(Command::ContextUsage).await.unwrap();
    r.s.prompt("two").await.unwrap();
    let mut rest = vec![];
    let mut turns = 0;
    while turns < 1 {
        let e = tokio::time::timeout(Duration::from_secs(20), r.rx.recv())
            .await
            .expect("timed out")
            .expect("stream ended");
        turns += usize::from(matches!(e.body, Body::TurnEnd { .. }));
        rest.push(e.body);
    }
    // let the refused refresh answers come in
    tokio::time::sleep(Duration::from_millis(400)).await;
    while let Ok(e) = r.rx.try_recv() {
        rest.push(e.body);
    }
    assert!(
        !rest.iter().any(|b| matches!(
            b,
            Body::Error { .. } | Body::Notice { .. } | Body::ContextUsage { .. }
        )),
        "{rest:?}"
    );
    assert!(r.s.close().await.is_ok());
}

#[tokio::test]
async fn a_missing_mcp_answer_does_not_hold_the_snapshot_back_for_long() {
    let mut r = open("ctxnomcp").await;
    r.s.prompt("one").await.unwrap();
    let t = std::time::Instant::now();
    let s = snap(&until(&mut r.rx, is_ctx).await);
    let waited = t.elapsed();
    assert!(
        waited >= Duration::from_millis(2500) && waited < Duration::from_secs(8),
        "{waited:?}"
    );
    // no status answer: the servers with tools are connected, the rest is not known
    let docs = s
        .mcp
        .servers
        .iter()
        .find(|x| x.name == "claude_ai_Fake_Docs")
        .unwrap();
    assert_eq!(docs.status, "connected");
    assert!(!s.mcp.servers.iter().any(|x| x.name == "needs-login"));
    let _ = r.s.close().await;
}
