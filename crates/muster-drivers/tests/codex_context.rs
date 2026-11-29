//! A Codex session reports what is in its context window from Codex's own answers (contract C1:
//! a partial `context_usage` snapshot, only what Codex says): `thread/tokenUsage/updated` (total,
//! window), `config/read` (a configured auto-compact limit), `thread/start` (`instructionSources`),
//! `mcpServerStatus/list` and `mcpServer/startupStatus/updated` (MCP servers, status, tools) and
//! `skills/list` (skills). None of them is a model call. The fixture (`tests/fixtures/agent_codex.py`
//! modes `ctx`, `ctxslow`, `ctxerr`, `compact`) answers in the shapes codex-cli 0.167.2 answered on
//! a real login (2026-11-16), with fake values.

use muster_core::event::*;
use muster_drivers::{AnyDriver, Command, Driver, ExitInfo, LaunchSpec};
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

fn script() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/agent_codex.py")
        .to_string_lossy()
        .into_owned()
}

struct Rig {
    driver: AnyDriver,
    rx: mpsc::Receiver<Event>,
    log: PathBuf,
    _dir: tempfile::TempDir,
}

async fn open(mode: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("agent.log");
    let argv = vec![
        python().to_string(),
        script(),
        mode.to_string(),
        log.to_string_lossy().into_owned(),
    ];
    let mut spec = LaunchSpec::new("codex", "default", "sess-1", dir.path().to_path_buf(), argv);
    spec.grace = Duration::from_millis(500);
    spec.handshake_timeout = Duration::from_secs(10);
    let (tx, rx) = mpsc::channel(4096);
    let mut driver = AnyDriver::new(muster_core::manifest::Driver::CodexAppServer, tx);
    driver.start(&spec).await.unwrap();
    Rig {
        driver,
        rx,
        log,
        _dir: dir,
    }
}

impl Rig {
    /// Events until `f` says stop (inclusive), or fail after 20 s.
    async fn until(&mut self, f: impl Fn(&Event) -> bool) -> Vec<Event> {
        let mut seen = vec![];
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let e = match tokio::time::timeout(left, self.rx.recv()).await {
                Ok(Some(e)) => e,
                Ok(None) => panic!("stream ended: {}", lines(&seen)),
                Err(_) => panic!("timed out: {}", lines(&seen)),
            };
            let stop = f(&e);
            seen.push(e);
            if stop {
                return seen;
            }
        }
    }

    async fn prompt(&mut self, text: &str) {
        self.driver
            .send(Command::Prompt { text: text.into() })
            .await
            .unwrap();
    }

    async fn finish(mut self) -> (Vec<Event>, ExitInfo) {
        let exit = self.driver.close().await.unwrap();
        let rest = self.until(|e| matches!(e.body, Body::Exited { .. })).await;
        (rest, exit)
    }

    fn sent(&self) -> Vec<Value> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

fn lines(evs: &[Event]) -> String {
    evs.iter()
        .map(Event::to_line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn snap(e: &Event) -> Option<&ContextSnapshot> {
    match &e.body {
        Body::ContextUsage { snapshot } => Some(snapshot),
        _ => None,
    }
}

fn snaps(evs: &[Event]) -> Vec<&ContextSnapshot> {
    evs.iter().filter_map(snap).collect()
}

fn servers(s: &ContextSnapshot) -> Vec<(String, String, u64)> {
    s.mcp
        .servers
        .iter()
        .map(|m| (m.name.clone(), m.status.clone(), m.tools))
        .collect()
}

/// Before any prompt, Codex's inventory (MCP servers with their status and tool counts from both
/// pages, enabled skills, the instruction files it loaded, the configured auto-compact limit) is a
/// snapshot of turn 0; after the turn, the snapshot of turn 1 adds Codex's own total and window
/// from `thread/tokenUsage/updated`. Nothing muster does not get from Codex is filled in.
#[tokio::test]
async fn codex_reports_its_own_context_before_and_after_a_turn() {
    let mut r = open("ctx").await;
    let first = r.until(|e| snap(e).is_some()).await;
    let s0 = snap(first.last().unwrap()).unwrap().clone();
    assert_eq!(s0.turn, 0, "{s0:?}");
    assert_eq!((s0.total, s0.max), (0, 0), "no usage yet: {s0:?}");
    assert_eq!(s0.autocompact_threshold, Some(200_000));
    assert_eq!(s0.autocompact_enabled, None, "codex does not say");
    assert_eq!(
        servers(&s0),
        [
            ("fake docs".into(), "connected".into(), 2),
            ("needs login".into(), "needs-auth".into(), 0),
            ("broken".into(), "failed".into(), 0),
        ]
    );
    assert_eq!(
        s0.skills,
        Some(ContextCount {
            count: 2,
            tokens: 0
        })
    );
    let mem: Vec<(&str, &str, u64)> = s0
        .memory_files
        .iter()
        .map(|f| (f.path.as_str(), f.kind.as_str(), f.tokens))
        .collect();
    assert_eq!(
        mem,
        [
            ("/fake-codex-home/AGENTS.md", "User", 0),
            ("/work/AGENTS.md", "Project", 0)
        ]
    );
    assert_eq!(s0.model.as_deref(), Some("gpt-fake"));
    // categories, agents, commands, messages and tool calls are not Codex's to report
    assert!(s0.categories.is_empty() && s0.tool_calls.is_empty());
    assert!(s0.agents.is_none() && s0.slash_commands.is_none());
    assert_eq!(s0.messages, ContextMessages::default());
    for call in [
        "codex app-server",
        "mcpServerStatus/list",
        "skills/list",
        "config/read",
        "thread/start",
    ] {
        assert!(s0.source.contains(call), "{call} in {}", s0.source);
    }
    assert!(!s0.source.contains("tokenUsage"), "{}", s0.source);

    r.prompt("go").await;
    let evs = r.until(|e| snap(e).is_some_and(|s| s.turn == 1)).await;
    let end = evs
        .iter()
        .position(|e| matches!(e.body, Body::TurnEnd { .. }))
        .expect("a turn end before the turn's snapshot");
    let s1 = snap(evs.last().unwrap()).unwrap();
    assert!(end < evs.len() - 1);
    assert_eq!((s1.total, s1.max), (30_500, 258_400), "{s1:?}");
    assert!(
        s1.source
            .starts_with("codex app-server thread/tokenUsage/updated"),
        "{}",
        s1.source
    );
    assert_eq!(servers(s1), servers(&s0));
    assert_eq!(s1.autocompact_threshold, Some(200_000));

    // what muster asked, none of it a turn: the config and skills of the session's cwd, then both
    // pages of the thread's MCP status (tools and auth only)
    let sent = r.sent();
    let asked = |m: &str| -> Vec<Value> {
        sent.iter()
            .filter(|x| x["method"] == m)
            .map(|x| x["params"].clone())
            .collect()
    };
    let cfg = asked("config/read");
    assert_eq!(cfg.len(), 1, "{sent:?}");
    assert!(cfg[0]["cwd"].as_str().is_some_and(|c| !c.is_empty()));
    let sk = asked("skills/list");
    assert_eq!(sk[0]["cwds"], serde_json::json!([cfg[0]["cwd"]]));
    let mcp = asked("mcpServerStatus/list");
    assert_eq!(mcp.len(), 2, "{mcp:?}");
    assert_eq!(
        (mcp[0]["threadId"].as_str(), mcp[0]["detail"].as_str()),
        (Some("thread-1"), Some("toolsAndAuthOnly"))
    );
    assert!(mcp[0]["cursor"].is_null());
    assert_eq!(mcp[1]["cursor"], "page-2");
    assert_eq!(asked("turn/start").len(), 1);
    r.finish().await;
}

/// `skills/changed` makes muster ask `skills/list` again; the next snapshot has the new count.
#[tokio::test]
async fn codex_skills_changed_is_asked_again() {
    let mut r = open("ctx").await;
    r.until(|e| snap(e).is_some()).await;
    r.prompt("one").await;
    r.until(|e| snap(e).is_some_and(|s| s.turn == 1)).await;
    let evs = r
        .until(|e| snap(e).is_some_and(|s| s.skills.as_ref().is_some_and(|k| k.count == 3)))
        .await;
    assert!(!evs.is_empty());
    let n = r
        .sent()
        .iter()
        .filter(|m| m["method"] == "skills/list")
        .count();
    assert_eq!(n, 2);
    r.finish().await;
}

/// While a turn runs, a usage update is a snapshot within about a second (not only at the end).
#[tokio::test]
async fn codex_usage_mid_turn_is_a_snapshot_before_the_turn_ends() {
    let mut r = open("ctxslow").await;
    r.until(|e| snap(e).is_some()).await;
    r.prompt("go").await;
    let evs = r
        .until(|e| snap(e).is_some_and(|s| s.total > 0) || matches!(e.body, Body::TurnEnd { .. }))
        .await;
    let s = snap(evs.last().unwrap()).unwrap_or_else(|| panic!("{}", lines(&evs)));
    assert_eq!((s.turn, s.total, s.max), (0, 20_000, 258_400));
    let evs = r.until(|e| snap(e).is_some_and(|s| s.turn == 1)).await;
    assert_eq!(snap(evs.last().unwrap()).unwrap().total, 30_500);
    r.finish().await;
}

/// An older Codex that refuses the inventory requests: no error is shown for them, the session
/// goes on, and the turn's snapshot carries only what the usage said.
#[tokio::test]
async fn codex_without_the_inventory_still_reports_its_total() {
    let mut r = open("ctxerr").await;
    r.prompt("go").await;
    let evs = r.until(|e| snap(e).is_some_and(|s| s.turn == 1)).await;
    assert!(
        !evs.iter().any(|e| matches!(e.body, Body::Error { .. })),
        "{}",
        lines(&evs)
    );
    let s = snap(evs.last().unwrap()).unwrap();
    assert_eq!((s.total, s.max), (1020, 258_400));
    assert_eq!(s.source, "codex app-server thread/tokenUsage/updated");
    assert!(s.mcp.servers.is_empty() && s.skills.is_none() && s.memory_files.is_empty());
    assert_eq!(s.autocompact_threshold, None);
    // no turn-0 snapshot came first: there was nothing to say
    assert_eq!(snaps(&evs).len(), 1, "{}", lines(&evs));
    r.finish().await;
}

/// codex 0.167.2 tells v2 clients about a compaction only as a `contextCompaction` item (the
/// `thread/compacted` notice is deprecated and not sent): it is a compaction, not an unmapped item.
#[tokio::test]
async fn codex_context_compaction_item_is_a_compaction() {
    let mut r = open("compact").await;
    r.prompt("go").await;
    let evs = r.until(|e| snap(e).is_some_and(|s| s.turn == 1)).await;
    let n = evs
        .iter()
        .filter(|e| matches!(e.body, Body::Compaction { .. }))
        .count();
    assert_eq!(n, 1, "{}", lines(&evs));
    assert_eq!(snap(evs.last().unwrap()).unwrap().total, 9100);
    let (_, exit) = r.finish().await;
    assert!(
        !exit
            .unmapped
            .keys()
            .any(|k| k.contains("contextCompaction")),
        "{:?}",
        exit.unmapped
    );
}

/// `Command::ContextUsage` (the Refresh) asks Codex again for its MCP status and skills, with no
/// model call, and answers with a fresh snapshot.
#[tokio::test]
async fn codex_refresh_asks_again_without_a_turn() {
    let mut r = open("ctx").await;
    r.until(|e| snap(e).is_some()).await;
    r.driver.send(Command::ContextUsage).await.unwrap();
    let evs = r.until(|e| snap(e).is_some()).await;
    assert_eq!(snap(evs.last().unwrap()).unwrap().turn, 0);
    let sent = r.sent();
    let count = |m: &str| sent.iter().filter(|x| x["method"] == m).count();
    assert_eq!(count("mcpServerStatus/list"), 4, "two pages, twice");
    assert_eq!(count("skills/list"), 2);
    assert_eq!(count("turn/start"), 0);
    r.finish().await;
}

/// Nothing of the config (an MCP env value, developer instructions), an MCP server's endpoint or
/// a startup error reaches any event: muster copies names, statuses and counts only.
#[tokio::test]
async fn codex_context_copies_no_secret_from_its_answers() {
    let mut r = open("ctx").await;
    r.prompt("go").await;
    let mut evs = r.until(|e| snap(e).is_some_and(|s| s.turn == 1)).await;
    let (rest, _) = r.finish().await;
    evs.extend(rest);
    let all = lines(&evs);
    assert!(!all.contains("FAKE-TOKEN-1"), "{all}");
    assert!(!all.contains("mcp.example.test"), "{all}");
    assert!(!all.contains("spawn failed"), "{all}");
}
