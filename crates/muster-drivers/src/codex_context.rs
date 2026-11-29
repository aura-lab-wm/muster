//! Codex's own account of its context window, folded into a partial [`ContextSnapshot`]
//! (contract C1: only the fields Codex really reports; every other field stays empty for the
//! server to fill from muster's own derivation, and `source` names the calls that answered).
//!
//! PROVEN on codex-cli 0.167.2 (2026-11-16, the operator's login, an ephemeral thread and no
//! turn, so no model call), shapes in `tests/fixtures/agent_codex.py` (`ctx` modes, fake values):
//! - `initialize` answers `codexHome` (`~/.codex`).
//! - `thread/start` answers `instructionSources`: the absolute paths of the instruction files
//!   (AGENTS.md) loaded for the thread; `[]` when none is (his `~/.codex/AGENTS.md` is empty and
//!   was not listed; a cwd with an AGENTS.md was).
//! - `config/read {cwd}` answers the effective config; `model_auto_compact_token_limit` was null
//!   on his config (the limit is then the model's own, which no call reports). The answer also
//!   holds MCP env values and instructions: only that one number is read from it.
//! - `mcpServerStatus/list {threadId, detail:"toolsAndAuthOnly"}` answers `data[{name,
//!   runtimeStatus, authStatus, tools{..}, toolsError, ..}]` and `nextCursor` (8 servers on his
//!   login, 1.16 MB with every tool schema, 0.9 s; it waits for the thread's MCP startup).
//! - `mcpServer/startupStatus/updated {threadId, name, status: starting|ready|failed|cancelled,
//!   failureReason}` arrives for every server right after `thread/start`.
//! - `skills/list {cwds}` answers `data[{cwd, skills[{name, enabled, scope, ..}], errors}]` (284
//!   skills on his login, all enabled).
//!
//! PROVEN from the rust-v0.167.2 source: Codex's own "tokens in context" is the last call's
//! `totalTokens` (`TokenUsage::tokens_in_context_window`), and `modelContextWindow` is already the
//! usable window (`context_window * effective_context_window_percent / 100`). Not reported by any
//! call, and so left empty here: categories, the MCP tool and skill token sizes, the instruction
//! files' sizes, agents, slash commands and the message split.

use muster_core::event::*;
use serde_json::Value;

/// At most this many MCP servers and instruction files are kept (a hostile config cannot grow a
/// snapshot without bound); `mcpServerStatus/list` is followed for at most this many pages.
pub(crate) const MAX_SERVERS: usize = 256;
pub(crate) const MAX_FILES: usize = 64;
pub(crate) const MAX_PAGES: u32 = 16;

fn s<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k).and_then(Value::as_str)
}

fn arr<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[])
}

/// A server's status in muster's words (`connected`, `needs-auth`, `pending`, `failed`,
/// `disabled`), from Codex's thread-runtime state (`McpServerConnectionStatus`).
fn runtime_status(st: &str) -> String {
    match st {
        "connected" => "connected".into(),
        "starting" | "notStarted" => "pending".into(),
        "authenticationRequired" => "needs-auth".into(),
        "failed" => "failed".into(),
        "cancelled" => "cancelled".into(),
        "disabled" => "disabled".into(),
        other => muster_core::sanitize::clean_trunc(other, 40),
    }
}

/// The same, from a `mcpServer/startupStatus/updated` notice.
fn startup_status(p: &Value) -> String {
    match (s(p, "status"), s(p, "failureReason")) {
        (Some("failed"), Some("reauthenticationRequired")) => "needs-auth".into(),
        (Some("ready"), _) => "connected".into(),
        (Some("starting"), _) => "pending".into(),
        (Some("failed"), _) => "failed".into(),
        (Some("cancelled"), _) => "cancelled".into(),
        (Some(other), _) => muster_core::sanitize::clean_trunc(other, 40),
        (None, _) => "unknown".into(),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Server {
    name: String,
    status: String,
    tools: u64,
}

/// Everything Codex told about the session's context so far. Each answer replaces what the same
/// call said before; a call that never answered (an older Codex) leaves its part empty.
#[derive(Default)]
pub(crate) struct CodexContext {
    codex_home: Option<String>,
    model: Option<String>,
    /// `thread/start` `instructionSources` (None = not reported).
    instructions: Option<Vec<String>>,
    /// `config/read` `model_auto_compact_token_limit` when it is set.
    autocompact: Option<u64>,
    /// The last `thread/tokenUsage/updated`: (Codex's tokens in context, `modelContextWindow`).
    usage: Option<(u64, Option<u64>)>,
    /// The committed `mcpServerStatus/list` answer (all pages), in Codex's order.
    listed: Option<Vec<Server>>,
    /// Pages of a list still being read.
    paging: Vec<Server>,
    /// Startup notices, in arrival order: (name, status). A notice newer than the list wins.
    startup: Vec<(String, String)>,
    /// Enabled skills from `skills/list`.
    skills: Option<u64>,
}

impl CodexContext {
    pub(crate) fn initialized(&mut self, r: Option<&Value>) {
        self.codex_home = r
            .and_then(|r| s(r, "codexHome"))
            .filter(|h| !h.is_empty())
            .map(str::to_string);
    }

    /// The `thread/start` (or `thread/resume`) answer: the model and the instruction files.
    pub(crate) fn thread(&mut self, r: &Value) {
        self.model = s(r, "model").filter(|m| !m.is_empty()).map(str::to_string);
        if let Some(src) = r.get("instructionSources").and_then(Value::as_array) {
            self.instructions = Some(
                src.iter()
                    .filter_map(Value::as_str)
                    .filter(|p| !p.is_empty())
                    .take(MAX_FILES)
                    .map(str::to_string)
                    .collect(),
            );
        }
    }

    /// A `config/read` answer: only the configured auto-compact limit is read from it.
    pub(crate) fn config(&mut self, r: &Value) {
        self.autocompact = r
            .pointer("/config/model_auto_compact_token_limit")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0);
    }

    /// One page of `mcpServerStatus/list`. Returns the cursor of the next page to ask for, or
    /// `None` when this was the last one (the pages read so far are then committed).
    pub(crate) fn mcp_page(&mut self, r: &Value, page: u32) -> Option<String> {
        if page == 0 {
            self.paging.clear();
        }
        for sv in arr(r, "data") {
            let Some(name) = s(sv, "name").filter(|n| !n.is_empty()) else {
                continue;
            };
            if self.paging.len() >= MAX_SERVERS || self.paging.iter().any(|x| x.name == name) {
                continue;
            }
            let status = match s(sv, "runtimeStatus") {
                Some(st) => runtime_status(st),
                None => self
                    .startup_of(name)
                    .map(str::to_string)
                    .unwrap_or_else(|| match s(sv, "authStatus") {
                        Some("notLoggedIn") => "needs-auth".into(),
                        _ if sv.get("toolsError").is_some_and(|e| !e.is_null()) => "failed".into(),
                        _ => "unknown".into(),
                    }),
            };
            let tools = sv
                .get("tools")
                .and_then(Value::as_object)
                .map_or(0, |t| t.len() as u64);
            self.paging.push(Server {
                name: name.to_string(),
                status,
                tools,
            });
        }
        let next = s(r, "nextCursor").filter(|c| !c.is_empty());
        match next {
            Some(c) if page + 1 < MAX_PAGES && self.paging.len() < MAX_SERVERS => {
                Some(c.to_string())
            }
            _ => {
                self.listed = Some(std::mem::take(&mut self.paging));
                // the list is newer than every notice that came before it
                self.startup.clear();
                None
            }
        }
    }

    fn startup_of(&self, name: &str) -> Option<&str> {
        self.startup
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, s)| s.as_str())
    }

    /// A `mcpServer/startupStatus/updated` notice of this thread (or of no thread). Returns
    /// whether it changed what a snapshot shows.
    pub(crate) fn mcp_startup(&mut self, p: &Value, thread: Option<&str>) -> bool {
        if let (Some(t), Some(mine)) = (s(p, "threadId"), thread) {
            if t != mine {
                return false;
            }
        }
        let Some(name) = s(p, "name").filter(|n| !n.is_empty()) else {
            return false;
        };
        let status = startup_status(p);
        if let Some(list) = &mut self.listed {
            if let Some(sv) = list.iter_mut().find(|x| x.name == name) {
                let changed = sv.status != status;
                sv.status = status;
                return changed;
            }
        }
        if self.startup.len() >= MAX_SERVERS && self.startup_of(name).is_none() {
            return false;
        }
        let changed = self.startup_of(name) != Some(status.as_str());
        self.startup.push((name.to_string(), status));
        if self.startup.len() > 4 * MAX_SERVERS {
            self.startup.drain(..MAX_SERVERS);
        }
        changed
    }

    /// A `skills/list` answer: the enabled skills of every cwd it lists.
    pub(crate) fn skills(&mut self, r: &Value) {
        let n = arr(r, "data")
            .iter()
            .flat_map(|e| arr(e, "skills"))
            .filter(|k| k.get("enabled").and_then(Value::as_bool).unwrap_or(true))
            .count();
        self.skills = Some(n as u64);
    }

    /// A `thread/tokenUsage/updated` `tokenUsage`. Returns whether it changed the numbers.
    pub(crate) fn usage(&mut self, tu: &Value) -> bool {
        let Some(last) = tu.get("last").filter(|l| l.is_object()) else {
            return false;
        };
        let n = |k: &str| last.get(k).and_then(Value::as_u64);
        // Codex's own number; an answer without it: input + output, which is what it adds up to
        let total = n("totalTokens")
            .unwrap_or_else(|| n("inputTokens").unwrap_or(0) + n("outputTokens").unwrap_or(0));
        let window = tu.get("modelContextWindow").and_then(Value::as_u64);
        let window = window.or(self.usage.and_then(|u| u.1));
        let next = Some((total, window));
        let changed = self.usage != next;
        self.usage = next;
        changed
    }

    /// Codex said anything a snapshot would show.
    pub(crate) fn any(&self) -> bool {
        self.usage.is_some()
            || self.listed.is_some()
            || !self.startup.is_empty()
            || self.skills.is_some()
            || self.instructions.as_ref().is_some_and(|i| !i.is_empty())
            || self.autocompact.is_some()
    }

    fn servers(&self) -> Vec<McpServerState> {
        let state = |name: String, status: String, tools: u64| McpServerState {
            name,
            status,
            tools,
            tokens: 0,
            observed: false,
        };
        match &self.listed {
            Some(list) => list
                .iter()
                .map(|x| state(x.name.clone(), x.status.clone(), x.tools))
                .collect(),
            // no list (yet, or an older Codex): the servers the startup notices named
            None => {
                let mut out: Vec<McpServerState> = Vec::new();
                for (name, status) in &self.startup {
                    if let Some(x) = out.iter_mut().find(|x| &x.name == name) {
                        x.status = status.clone();
                    } else if out.len() < MAX_SERVERS {
                        out.push(state(name.clone(), status.clone(), 0));
                    }
                }
                out
            }
        }
    }

    /// The calls whose answers are in the snapshot, in a fixed order.
    fn source(&self) -> String {
        let mut calls: Vec<&str> = Vec::new();
        if self.usage.is_some() {
            calls.push("thread/tokenUsage/updated");
        }
        if self.listed.is_some() {
            calls.push("mcpServerStatus/list");
        } else if !self.startup.is_empty() {
            calls.push("mcpServer/startupStatus/updated");
        }
        if self.skills.is_some() {
            calls.push("skills/list");
        }
        if self.autocompact.is_some() {
            calls.push("config/read");
        }
        if self.instructions.is_some() {
            calls.push("thread/start");
        }
        format!("codex app-server {}", calls.join(" + "))
    }

    /// The snapshot after `turn` finished turns. `model`: the model the turns are sent with (it
    /// is checked against every reroute), else the one `thread/start` reported.
    pub(crate) fn snapshot(&self, turn: u32, model: Option<&str>, home: &str) -> ContextSnapshot {
        let (total, max) = self.usage.map_or((0, 0), |(t, w)| (t, w.unwrap_or(0)));
        let codex_home = self.codex_home.as_deref();
        let memory_files = self
            .instructions
            .iter()
            .flatten()
            .map(|p| ContextFile {
                path: crate::claude_context::tilde(p, home),
                kind: match codex_home {
                    Some(h) if within(p, h) => "User".into(),
                    _ => "Project".into(),
                },
                tokens: 0,
            })
            .collect();
        ContextSnapshot {
            details: None,
            request: None,
            mcp_answered: false,
            turn,
            source: self.source(),
            model: model.map(str::to_string).or_else(|| self.model.clone()),
            total,
            max,
            autocompact_threshold: self.autocompact.map(|limit| effective_limit(limit, max)),
            autocompact_enabled: None,
            categories: Vec::new(),
            memory_files,
            mcp: ContextMcp {
                servers: self.servers(),
                ..ContextMcp::default()
            },
            agents: None,
            skills: self.skills.map(|count| ContextCount { count, tokens: 0 }),
            slash_commands: None,
            messages: ContextMessages::default(),
            tool_calls: Vec::new(),
        }
    }
}

/// `path` is `dir` or inside it (component-wise: `/x/codex-other` is not inside `/x/codex`).
fn within(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches(['/', '\\']);
    !dir.is_empty()
        && path
            .strip_prefix(dir)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '\\']))
}

/// The limit Codex really compacts at (rust-v0.167.2 source): `min(configured, raw window * 9/10)`,
/// where the window it reports (`modelContextWindow`) is 95% of the raw one. `window` 0 (not reported
/// yet): the configured limit as it is.
pub(crate) fn effective_limit(configured: u64, window: u64) -> u64 {
    if window == 0 {
        return configured;
    }
    // raw = window * 100 / 95; ceiling = raw * 9 / 10 = window * 18 / 19
    configured.min(window.saturating_mul(18) / 19)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sv(name: &str, runtime: Value, tools: &[&str]) -> Value {
        let t: serde_json::Map<String, Value> = tools
            .iter()
            .map(|n| (n.to_string(), json!({"name": n, "inputSchema": {}})))
            .collect();
        json!({"name": name, "runtimeStatus": runtime, "authStatus": "unsupported", "tools": t,
               "resources": [], "resourceTemplates": []})
    }

    fn names(c: &CodexContext) -> Vec<(String, String, u64)> {
        c.snapshot(0, None, "/h")
            .mcp
            .servers
            .into_iter()
            .map(|m| (m.name, m.status, m.tools))
            .collect()
    }

    /// Every runtime state codex 0.167.2's schema names maps to muster's status words.
    #[test]
    fn mcp_statuses_in_muster_s_words() {
        let mut c = CodexContext::default();
        let page = json!({"data": [
            sv("a", json!("connected"), &["x", "y"]), sv("b", json!("starting"), &[]),
            sv("c", json!("notStarted"), &[]), sv("d", json!("authenticationRequired"), &[]),
            sv("e", json!("failed"), &[]), sv("f", json!("cancelled"), &[]),
            sv("g", json!("disabled"), &[]), sv("h", Value::Null, &[]),
        ], "nextCursor": null});
        assert_eq!(c.mcp_page(&page, 0), None);
        let got: Vec<String> = names(&c).into_iter().map(|x| x.1).collect();
        assert_eq!(
            got,
            [
                "connected",
                "pending",
                "pending",
                "needs-auth",
                "failed",
                "cancelled",
                "disabled",
                "unknown"
            ]
        );
        assert_eq!(names(&c)[0].2, 2);
    }

    /// Pages are followed and committed together; a startup notice newer than the list wins; a
    /// notice of another thread is ignored; before any list the notices name the servers.
    #[test]
    fn pages_and_startup_notices() {
        let mut c = CodexContext::default();
        assert!(c.mcp_startup(
            &json!({"threadId": "t", "name": "late", "status": "starting"}),
            Some("t")
        ));
        assert_eq!(names(&c), [("late".into(), "pending".into(), 0)]);
        assert!(c.any());
        let p1 = json!({"data": [sv("one", json!("connected"), &["t"])], "nextCursor": "c2"});
        assert_eq!(c.mcp_page(&p1, 0), Some("c2".into()));
        let p2 = json!({"data": [sv("late", Value::Null, &[])], "nextCursor": null});
        assert_eq!(c.mcp_page(&p2, 1), None);
        assert_eq!(
            names(&c),
            [
                ("one".into(), "connected".into(), 1),
                ("late".into(), "pending".into(), 0)
            ]
        );
        assert!(!c.mcp_startup(
            &json!({"threadId": "other", "name": "one", "status": "failed"}),
            Some("t")
        ));
        assert!(c.mcp_startup(
            &json!({"threadId": "t", "name": "one", "status": "failed",
                    "failureReason": "reauthenticationRequired"}),
            Some("t")
        ));
        assert_eq!(names(&c)[0].1, "needs-auth");
        assert!(!c.mcp_startup(
            &json!({"threadId": "t", "name": "one", "status": "failed",
                    "failureReason": "reauthenticationRequired"}),
            Some("t")
        ));
    }

    /// A hostile or broken answer cannot grow the snapshot without bound: servers, pages and
    /// instruction files are capped.
    #[test]
    fn answers_are_bounded() {
        let mut c = CodexContext::default();
        let many: Vec<Value> = (0..MAX_SERVERS + 50)
            .map(|i| sv(&format!("s{i}"), json!("connected"), &[]))
            .collect();
        let mut page = 0;
        let mut cursor = c.mcp_page(&json!({"data": many, "nextCursor": "more"}), page);
        while cursor.is_some() {
            page += 1;
            cursor = c.mcp_page(&json!({"data": [], "nextCursor": "more"}), page);
            assert!(page < MAX_PAGES, "the pages stop");
        }
        assert_eq!(names(&c).len(), MAX_SERVERS);
        let mut c = CodexContext::default();
        let mut page = 0;
        while c
            .mcp_page(
                &json!({"data": [sv(&format!("p{page}"), json!("connected"), &[])],
                        "nextCursor": "again"}),
                page,
            )
            .is_some()
        {
            page += 1;
        }
        assert_eq!(page + 1, MAX_PAGES);
        assert_eq!(names(&c).len(), MAX_PAGES as usize);
        let files: Vec<String> = (0..MAX_FILES + 9)
            .map(|i| format!("/r/{i}/AGENTS.md"))
            .collect();
        c.thread(&json!({"instructionSources": files}));
        assert_eq!(c.snapshot(0, None, "/h").memory_files.len(), MAX_FILES);
    }

    /// The total is the last call's `totalTokens` (Codex's own `tokens_in_context_window`), not
    /// the thread's running total; a usage with no window keeps the one reported before.
    #[test]
    fn the_total_is_codex_s_last_call() {
        let mut c = CodexContext::default();
        assert!(!c.any());
        assert!(c.usage(&json!({
            "total": {"inputTokens": 90000, "outputTokens": 900, "totalTokens": 90900},
            "last": {"inputTokens": 30000, "cachedInputTokens": 24000, "outputTokens": 500,
                     "reasoningOutputTokens": 120, "totalTokens": 30500},
            "modelContextWindow": 258400})));
        let s = c.snapshot(2, Some("gpt-x"), "/h");
        assert_eq!((s.turn, s.total, s.max), (2, 30_500, 258_400));
        assert_eq!(s.model.as_deref(), Some("gpt-x"));
        assert_eq!(s.source, "codex app-server thread/tokenUsage/updated");
        assert!(!c.usage(&json!({
            "last": {"inputTokens": 30000, "outputTokens": 500, "totalTokens": 30500},
            "modelContextWindow": 258400})));
        assert!(c.usage(&json!({"last": {"inputTokens": 7, "outputTokens": 3}})));
        assert_eq!(c.snapshot(2, None, "/h").max, 258_400);
        assert_eq!(c.snapshot(2, None, "/h").total, 10);
        assert!(!c.usage(&json!({"last": null})));
    }

    /// Only the auto-compact limit is read from the config; instruction files under codexHome
    /// are the user's, others the project's, and paths under the home show as `~`.
    #[test]
    fn a_configured_limit_above_codexs_ceiling_is_capped() {
        // 258,400 reported = 95% of 272,000 raw; Codex caps at 9/10 of raw = 244,800
        assert_eq!(super::effective_limit(250_000, 258_400), 244_800);
        assert_eq!(super::effective_limit(200_000, 258_400), 200_000);
        assert_eq!(super::effective_limit(250_000, 0), 250_000);
    }

    #[test]
    fn config_and_instruction_files() {
        let mut c = CodexContext::default();
        c.initialized(Some(&json!({"codexHome": "/u/me/.codex"})));
        c.config(&json!({"config": {"model_auto_compact_token_limit": null,
                                    "mcp_servers": {"x": {"env": {"K": "FAKE-TOKEN-1"}}}}}));
        assert_eq!(c.autocompact, None);
        c.config(&json!({"config": {"model_auto_compact_token_limit": 200000}}));
        assert_eq!(c.autocompact, Some(200_000));
        c.thread(&json!({"model": "gpt-y", "instructionSources": [
            "/u/me/.codex/AGENTS.md", "/u/me/.codex-other/AGENTS.md", "/w/AGENTS.md"]}));
        let s = c.snapshot(0, None, "/u/me");
        let got: Vec<(&str, &str)> = s
            .memory_files
            .iter()
            .map(|f| (f.path.as_str(), f.kind.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("~/.codex/AGENTS.md", "User"),
                ("~/.codex-other/AGENTS.md", "Project"),
                ("/w/AGENTS.md", "Project")
            ]
        );
        assert_eq!(s.model.as_deref(), Some("gpt-y"));
        assert_eq!(
            s.source, "codex app-server config/read + thread/start",
            "{s:?}"
        );
        assert!(!format!("{s:?}").contains("FAKE-TOKEN-1"));
    }

    /// Skills: the enabled ones of every listed cwd.
    #[test]
    fn enabled_skills_are_counted() {
        let mut c = CodexContext::default();
        c.skills(&json!({"data": [
            {"cwd": "/a", "errors": [], "skills": [{"name": "x", "enabled": true}, {"name": "y", "enabled": false}]},
            {"cwd": "/b", "errors": [], "skills": [{"name": "z", "enabled": true}]}]}));
        assert_eq!(
            c.snapshot(0, None, "/h").skills,
            Some(ContextCount {
                count: 2,
                tokens: 0
            })
        );
    }

    /// Names and paths a hostile config or repo hands Codex (terminal escapes, a secret-looking
    /// value, a denylisted model id) leave the driver cleaned, masked and redacted: the snapshot
    /// goes out as an event, which sanitises every name in it.
    #[test]
    fn hostile_names_leave_as_clean_events() {
        let banned = format!("{}-v9", muster_core::denylist::BANNED_FAMILY);
        let mut c = CodexContext::default();
        c.mcp_page(
            &json!({"data": [sv("evil\u{1b}]0;title\u{7}srv", json!("connected"), &["t"]),
                             sv(&banned, json!("connected"), &[])], "nextCursor": null}),
            0,
        );
        c.thread(&json!({"model": banned, "instructionSources": ["/r/\u{1b}[2J/AGENTS.md"]}));
        let e = Event::new(
            "s",
            0,
            Body::ContextUsage {
                snapshot: Box::new(c.snapshot(0, None, "/h")),
            },
        );
        let line = e.to_line();
        assert!(
            !line.contains("\\u001b") && !line.contains('\u{1b}'),
            "{line}"
        );
        assert!(
            !line
                .to_lowercase()
                .contains(muster_core::denylist::BANNED_FAMILY),
            "{line}"
        );
    }
}
