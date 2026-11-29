//! ACP agents report what they can about their context window (contract C1): the driver turns
//! grok's, qwen's and DSH's own figures into `context_usage` snapshots, live usage and specific
//! tool names. The fake agent plays each agent's shapes (`tests/fixtures/agent_acp.py`, `*ctx`
//! modes; the real shapes were recorded on 2026-11-16, see `acp_context.rs`).

use muster_core::event::*;
use muster_drivers::{AnyDriver, Command, Driver, LaunchSpec};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

fn python() -> &'static str {
    if cfg!(windows) {
        "python"
    } else {
        "python3"
    }
}

fn fixture() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/agent_acp.py")
        .to_string_lossy()
        .into_owned()
}

struct Rig {
    driver: AnyDriver,
    rx: mpsc::Receiver<Event>,
    log: PathBuf,
    _dir: tempfile::TempDir,
}

async fn start(agent: &str, mode: &str) -> Rig {
    start_with(agent, mode, None).await
}

async fn start_with(agent: &str, mode: &str, route: Option<&str>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("agent.log");
    let argv = vec![
        python().to_string(),
        fixture(),
        mode.to_string(),
        log.to_string_lossy().into_owned(),
    ];
    let mut spec = LaunchSpec::new(agent, "default", "sess-1", dir.path().to_path_buf(), argv);
    spec.grace = Duration::from_millis(500);
    spec.handshake_timeout = Duration::from_secs(10);
    spec.select_model = route.map(str::to_string);
    let (tx, rx) = mpsc::channel(1024);
    let mut driver = AnyDriver::new(muster_core::manifest::Driver::Acp, tx);
    driver.start(&spec).await.unwrap();
    Rig {
        driver,
        rx,
        log,
        _dir: dir,
    }
}

impl Rig {
    /// Events until `pred` holds (inclusive); fails after 15 s.
    async fn until(&mut self, mut pred: impl FnMut(&Event) -> bool) -> Vec<Event> {
        let mut v = Vec::new();
        let end = Instant::now() + Duration::from_secs(15);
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
                Ok(None) => panic!("stream ended: {}", lines(&v)),
                Err(_) => panic!("timed out; got\n{}", lines(&v)),
            }
        }
    }

    /// Everything that arrives within `d`.
    async fn drain(&mut self, d: Duration) -> Vec<Event> {
        let mut v = Vec::new();
        let end = Instant::now() + d;
        while let Ok(Some(e)) = tokio::time::timeout(
            end.saturating_duration_since(Instant::now()),
            self.rx.recv(),
        )
        .await
        {
            v.push(e);
        }
        v
    }

    async fn turn(&mut self) -> Vec<Event> {
        self.driver
            .send(Command::Prompt {
                text: "say ok".into(),
            })
            .await
            .unwrap();
        self.until(|e| matches!(e.body, Body::TurnEnd { .. })).await
    }

    fn logged(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

fn lines(v: &[Event]) -> String {
    v.iter().map(Event::to_line).collect::<Vec<_>>().join("\n")
}

fn snap(e: &Event) -> Option<&ContextSnapshot> {
    match &e.body {
        Body::ContextUsage { snapshot } => Some(snapshot),
        _ => None,
    }
}

fn is_snap(e: &Event) -> bool {
    snap(e).is_some()
}

fn tools(v: &[Event]) -> Vec<(Option<String>, ToolKind)> {
    v.iter()
        .filter_map(|e| match &e.body {
            Body::ToolCall { tool, kind, .. } => Some((tool.clone(), *kind)),
            _ => None,
        })
        .collect()
}

/// (input, output, context_used, context_size) of each usage event.
type UsageRow = (Option<u64>, Option<u64>, Option<u64>, Option<u64>);

fn usages(v: &[Event]) -> Vec<UsageRow> {
    v.iter()
        .filter_map(|e| match &e.body {
            Body::Usage {
                input,
                output,
                context_used,
                context_size,
                ..
            } => Some((*input, *output, *context_used, *context_size)),
            _ => None,
        })
        .collect()
}

/// grok: the window its models advertise, its commands, the MCP servers it loaded, live usage per
/// model call, and tool names from `_meta["x.ai/tool"]` (an MCP call as `mcp__<server>__<tool>`).
#[tokio::test]
async fn grok_reports_window_commands_mcp_live_usage_and_tool_names() {
    let mut r = start("grok", "grokctx").await;
    // before any prompt: what the handshake said, once it settled
    let pre = r.until(is_snap).await;
    let s0 = snap(pre.last().unwrap()).unwrap().clone();
    assert_eq!((s0.turn, s0.total, s0.max), (0, 0, 256000), "{s0:?}");
    assert_eq!(s0.slash_commands.as_ref().map(|c| c.count), Some(3));
    let servers: Vec<(&str, &str, u64)> = s0
        .mcp
        .servers
        .iter()
        .map(|x| (x.name.as_str(), x.status.as_str(), x.tools))
        .collect();
    assert_eq!(
        servers,
        [("broken one", "failed", 0), ("fake-mcp", "connected", 2)]
    );
    assert_eq!(s0.model.as_deref(), Some("fake-grok-1"));
    assert!(s0.source.starts_with("acp: "), "{}", s0.source);

    let evs = r.turn().await;
    assert_eq!(
        tools(&evs),
        [
            (Some("grep".to_string()), ToolKind::Search),
            (Some("mcp__fake-mcp__echo".to_string()), ToolKind::Other),
        ]
    );
    // each model call is live usage (the turn's sums so far, the context it ran with); the prompt
    // result's sums are the same, with the last call's prompt as the context the turn ended with.
    // `input` is the uncached input: 1000 + 50 (the prompt result's 2550 holds the 1500 cached)
    assert_eq!(
        usages(&evs),
        [
            (Some(1000), Some(10), Some(1200), Some(256000)),
            (Some(1050), Some(17), Some(1350), Some(256000)),
            (Some(1050), Some(17), Some(1350), Some(256000)),
        ]
    );
    // after the turn end: the agent's own total of the last call
    let after = r.until(is_snap).await;
    let s1 = snap(after.last().unwrap()).unwrap();
    assert_eq!((s1.turn, s1.total, s1.max), (1, 1357, 256000));
    assert_eq!(s1.mcp.servers.len(), 2);
    r.driver.close().await.unwrap();
}

/// qwen answers its own `/context` through `qwen/status/session/context_usage` (no model call):
/// muster asks after the handshake, after each turn and when asked to refresh.
#[tokio::test]
async fn qwen_breakdown_comes_from_its_own_context_report() {
    let mut r = start("qwen", "qwenctx").await;
    let pre = r.until(is_snap).await;
    let s0 = snap(pre.last().unwrap()).unwrap().clone();
    let ids: Vec<&str> = s0.categories.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "system_prompt",
            "system_tools",
            "mcp_tools",
            "memory_files",
            "skills",
            "startup_context",
            "messages",
            "free_space",
            "autocompact_buffer"
        ]
    );
    // no reply yet: qwen's own estimate, the sum of its categories
    assert_eq!((s0.turn, s0.total, s0.max), (0, 20930, 1000000));
    assert_eq!(s0.autocompact_threshold, Some(850000));
    assert_eq!(s0.memory_files.len(), 2);
    assert_eq!(
        s0.skills.as_ref().map(|k| (k.count, k.tokens)),
        Some((2, 8300))
    );
    let skills = s0.details.as_ref().unwrap().skills.as_ref().unwrap();
    assert_eq!(
        (skills[0].name.as_str(), skills[0].loaded, skills[0].tokens),
        ("skill-a", Some(false), Some(40))
    );
    assert_eq!(s0.slash_commands.as_ref().map(|k| k.count), Some(4));
    assert_eq!(
        (s0.mcp.servers[0].name.as_str(), s0.mcp.servers[0].tools),
        ("srv", 2)
    );
    assert!(s0.source.contains("estimate"), "{}", s0.source);

    let evs = r.turn().await;
    assert_eq!(
        tools(&evs),
        [(Some("mcp__srv__look".to_string()), ToolKind::Read)]
    );
    let after = r.until(is_snap).await;
    let s1 = snap(after.last().unwrap()).unwrap();
    assert_eq!((s1.turn, s1.total), (1, 21500));
    assert!(!s1.source.contains("estimate"), "{}", s1.source);
    assert!(
        s1.details.is_none(),
        "unchanged names and load states are already recorded"
    );

    // a refresh asks again and answers even though nothing changed
    r.driver.send(Command::ContextUsage).await.unwrap();
    let again = r.until(is_snap).await;
    assert_eq!(snap(again.last().unwrap()).unwrap().total, 21500);
    let asked: Vec<Value> = r
        .logged()
        .into_iter()
        .filter(|m| m["method"] == "qwen/status/session/context_usage")
        .collect();
    assert_eq!(asked.len(), 3, "after the handshake, the turn, the refresh");
    assert_eq!(asked[0]["params"]["sessionId"], "fake-session-1");
    r.driver.close().await.unwrap();
}

/// An agent that does not know the request is asked once; what it reports otherwise (window,
/// usage, commands, skills) still makes the snapshot.
#[tokio::test]
async fn an_agent_without_a_context_report_still_gets_what_it_reported() {
    let mut r = start("qwen", "qwenctxdeny").await;
    let pre = r.until(is_snap).await;
    let s0 = snap(pre.last().unwrap()).unwrap().clone();
    assert_eq!((s0.total, s0.max), (0, 1000000));
    assert!(s0.categories.is_empty());
    assert_eq!(s0.slash_commands.as_ref().map(|k| k.count), Some(4));
    assert_eq!(s0.skills.as_ref().map(|k| k.count), Some(2));
    let skills = s0.details.as_ref().unwrap().skills.as_ref().unwrap();
    assert_eq!(
        (skills[1].name.as_str(), skills[1].loaded, skills[1].tokens),
        ("skill-b", None, None)
    );
    r.turn().await;
    let after = r.until(is_snap).await;
    let s1 = snap(after.last().unwrap()).unwrap();
    assert_eq!((s1.turn, s1.total, s1.max), (1, 21500, 1000000));
    let asked = r
        .logged()
        .into_iter()
        .filter(|m| m["method"] == "qwen/status/session/context_usage")
        .count();
    assert_eq!(asked, 1);
    r.driver.close().await.unwrap();
}

/// DSH names a tool only in its title (kind `other`).
#[tokio::test]
async fn a_title_that_names_the_tool_is_the_tool() {
    let mut r = start("dsh", "dshctx").await;
    let evs = r.turn().await;
    assert_eq!(
        tools(&evs),
        [(Some("read_file".to_string()), ToolKind::Other)]
    );
    let after = r.until(is_snap).await;
    let s = snap(after.last().unwrap()).unwrap();
    assert_eq!((s.turn, s.total, s.max), (1, 21500, 131072));
    r.driver.close().await.unwrap();
}

/// An agent that reports nothing about its context (copilot) gets no snapshot at all.
#[tokio::test]
async fn an_agent_that_reports_nothing_gets_no_snapshot() {
    let mut r = start("copilot", "nousage").await;
    let mut evs = r.turn().await;
    evs.extend(r.drain(Duration::from_millis(900)).await);
    assert!(!evs.iter().any(is_snap), "{}", lines(&evs));
    r.driver.close().await.unwrap();
}

/// agy runs a route `<model>-<level>` and reports it split into a model option and a level option:
/// the snapshot names the route the session was started on, as every other view of it does.
#[tokio::test]
async fn the_snapshot_names_the_route_not_the_split_model_option() {
    let mut r = start_with("agy", "levelupd", Some("fake-model-1-low")).await;
    r.turn().await;
    let after = r.until(is_snap).await;
    let s = snap(after.last().unwrap()).unwrap();
    assert_eq!(s.model.as_deref(), Some("fake-model-1-low"));
    assert_eq!((s.total, s.max), (1234, 200000));
    r.driver.close().await.unwrap();
}
