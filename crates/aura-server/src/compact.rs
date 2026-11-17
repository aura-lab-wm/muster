//! Where a session compacts, for its summary row (`context.compact_at`, in tokens, with
//! `context.compact_origin`): the SAME value the `/context` view uses, so the folded context bar,
//! the session panel and the Context window can never disagree. The agent's own report (Claude
//! Code's `get_context_usage` threshold) wins; else the agent's documented rule (its manifest's
//! `compaction_ratio` / `compaction_reserve`) on the window. Nothing known: no field value (null),
//! never a guess.

use aura_core::ctxderive::Derived;
use aura_core::registry::Registry;
use aura_core::transcript;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

/// The agent's documented compaction rule for this build: a share of the window and the tokens it
/// keeps free at least. `None` when its manifest has none, or skips this build's context.
pub(crate) fn rule(reg: &Registry, agent: &str, build: &str) -> Option<(f64, Option<u64>)> {
    let c = reg.get(agent)?.context.as_ref()?;
    if c.skip_builds.iter().any(|b| b == build) {
        return None;
    }
    c.compaction_ratio.map(|r| (r, c.compaction_reserve))
}

/// The compaction point in tokens and who says so ("agent" or "aura"), exactly as the `/context`
/// view decides it: the agent's reported threshold, else the rule on the window.
pub(crate) fn compact_at(
    rule: Option<(f64, Option<u64>)>,
    reported: Option<u64>,
    window: Option<u64>,
) -> Option<(u64, &'static str)> {
    if let Some(t) = reported.filter(|t| *t > 0) {
        return Some((t, "agent"));
    }
    let d = Derived {
        compaction: rule,
        ..Derived::default()
    };
    d.threshold(window.unwrap_or(0)).map(|t| (t, "aura"))
}

/// A summary's `context` object: used and size (as before), plus where it compacts. Older readers
/// ignore the two new fields.
pub(crate) fn context_json(used: Value, size: Value, at: Option<(u64, &'static str)>) -> Value {
    json!({"used": used, "size": size,
           "compact_at": at.map(|a| a.0), "compact_origin": at.map(|a| a.1)})
}

/// The agent that reports its own threshold (in `context_usage` snapshots).
const REPORTS: &str = "claude";
/// Transcripts read for a stored session's reported threshold, cached by the transcript's mtime.
type Seen = HashMap<String, (Option<SystemTime>, Option<u64>)>;
const MAX_CACHED: usize = 512;

/// A stored session's last reported threshold, read from its transcript (only for the agent that
/// reports one; cached until the transcript changes).
pub(crate) fn stored_reported(home: &Path, id: &str, agent: &str) -> Option<u64> {
    if agent != REPORTS {
        return None;
    }
    static C: OnceLock<Mutex<Seen>> = OnceLock::new();
    let cache = C.get_or_init(|| Mutex::new(HashMap::new()));
    let mtime = transcript::modified(home, id);
    let key = format!("{}\u{0}{id}", home.display());
    if let Ok(c) = cache.lock() {
        if let Some((m, v)) = c.get(&key) {
            if *m == mtime {
                return *v;
            }
        }
    }
    let mut last = None;
    let mut from = 0;
    while let Some(page) = transcript::read(home, id, from, 5000) {
        if page.events.is_empty() {
            break;
        }
        for e in &page.events {
            if e["type"] == "context_usage" {
                last = threshold_of(&e["snapshot"]);
            }
        }
        if page.next <= from {
            break;
        }
        from = page.next;
    }
    if let Ok(mut c) = cache.lock() {
        if c.len() >= MAX_CACHED {
            c.clear();
        }
        c.insert(key, (mtime, last));
    }
    last
}

/// A snapshot's reported threshold (each report replaces the last one).
pub(crate) fn threshold_of(snapshot: &Value) -> Option<u64> {
    snapshot["autocompact_threshold"]
        .as_u64()
        .filter(|t| *t > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: &str = "6f1e2d3c-4b5a-4968-8776-5a4b3c2d1e0f";
    const CODEX: &str = "7a1e2d3c-4b5a-4968-8776-5a4b3c2d1e0f";
    const GROK: &str = "8b1e2d3c-4b5a-4968-8776-5a4b3c2d1e0f";

    fn line(v: Value) -> String {
        format!("{v}\n")
    }

    /// Three stored sessions: Claude (reports 967k of 1M), Codex (258.4k window, its rule) and Grok
    /// (no window known).
    fn home() -> tempfile::TempDir {
        let h = tempfile::tempdir().unwrap();
        let launch = |id: &str, agent: &str| {
            line(
                json!({"session": id, "agent": agent, "build": "default", "phase": "start", "start": "2026-11-17T10:00:00Z", "cwd": "/tmp"}),
            )
        };
        std::fs::write(
            aura_core::record::launches_path(h.path()),
            [
                launch(CLAUDE, "claude"),
                launch(CODEX, "codex"),
                launch(GROK, "grok"),
            ]
            .concat(),
        )
        .unwrap();
        let turn = |id: &str, used: Value, size: Value| {
            line(json!({"session": id, "turn": 1, "context_used": used, "context_size": size}))
        };
        std::fs::write(
            aura_core::record::turns_path(h.path()),
            [
                turn(CLAUDE, json!(76_938), json!(1_000_000)),
                turn(CODEX, json!(24_993), json!(258_400)),
                turn(GROK, json!(23_315), Value::Null),
            ]
            .concat(),
        )
        .unwrap();
        let d = transcript::dir_of(h.path(), CLAUDE).unwrap();
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("events.jsonl"),
            [
                line(json!({"seq": 1, "type": "user_prompt", "text": "x"})),
                line(json!({"seq": 2, "type": "usage", "context_used": 76_938, "context_size": 1_000_000, "t": 2})),
                line(json!({"seq": 3, "type": "context_usage", "snapshot": {"turn": 1, "source": "claude get_context_usage", "model": null, "total": 76_938, "max": 1_000_000,
                    "autocompact_threshold": 967_000, "autocompact_enabled": true, "categories": [{"id": "messages", "name": "Messages", "tokens": 26_434, "kind": "used"}],
                    "memory_files": [], "mcp": {"servers": [], "tokens_loaded": 0, "tokens_instructions": 0, "tokens_deferred": 0},
                    "agents": null, "skills": null, "slash_commands": null,
                    "messages": {"tool_calls": 0, "tool_results": 0, "attachments": 0, "assistant": 0, "user": 0, "other": 0, "tools_by_type": [], "attachments_by_type": []},
                    "tool_calls": []}})),
                line(json!({"seq": 4, "type": "turn_end", "t": 3})),
            ]
            .concat(),
        )
        .unwrap();
        // Codex and Grok: their own usage reports only (Grok: no window)
        for (id, used, size) in [(CODEX, 24_993, json!(258_400)), (GROK, 23_315, Value::Null)] {
            let d = transcript::dir_of(h.path(), id).unwrap();
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(
                d.join("events.jsonl"),
                [
                    line(json!({"seq": 1, "type": "user_prompt", "text": "x"})),
                    line(json!({"seq": 2, "type": "usage", "context_used": used, "context_size": size, "t": 2})),
                    line(json!({"seq": 3, "type": "turn_end", "t": 3})),
                ]
                .concat(),
            )
            .unwrap();
        }
        h
    }

    #[test]
    fn the_agents_report_wins_then_its_rule_on_the_window_then_nothing() {
        assert_eq!(
            compact_at(Some((0.85, None)), Some(967_000), Some(1_000_000)),
            Some((967_000, "agent"))
        );
        assert_eq!(
            compact_at(Some((0.85, None)), None, Some(256_000)),
            Some((217_600, "aura"))
        );
        assert_eq!(
            compact_at(Some((0.85, Some(50_000))), None, Some(256_000)),
            Some((206_000, "aura"))
        );
        assert_eq!(
            compact_at(Some((0.85, None)), None, None),
            None,
            "no window: no guess"
        );
        assert_eq!(
            compact_at(None, None, Some(1_000_000)),
            None,
            "no rule: no guess"
        );
    }

    #[test]
    fn every_stored_summary_carries_the_compaction_point_of_its_context_view() {
        let h = home();
        let reg = Registry::builtin().unwrap();
        let all = crate::recent::load(h.path());
        for (id, want) in [
            (CLAUDE, json!(967_000)),
            (CODEX, json!(244_800)),
            (GROK, Value::Null),
        ] {
            let s = crate::recent::summary(&reg, h.path(), id, &all[id]);
            assert_eq!(s["context"]["compact_at"], want, "{id}: {}", s["context"]);
            // the same number the /context view draws (agent-reported or aura's rule)
            let v = crate::context::stored(&reg, h.path(), h.path(), id).unwrap();
            assert_eq!(
                v["latest"]["autocompact_threshold"], want,
                "{id}: the view agrees"
            );
        }
        let all2 = crate::recent::load(h.path());
        assert_eq!(
            crate::recent::summary(&reg, h.path(), CLAUDE, &all2[CLAUDE])["context"]
                ["compact_origin"],
            "agent"
        );
        assert_eq!(
            crate::recent::summary(&reg, h.path(), CODEX, &all2[CODEX])["context"]
                ["compact_origin"],
            "aura"
        );
        // used and size are unchanged (backward compatible)
        assert_eq!(
            crate::recent::summary(&reg, h.path(), CODEX, &all2[CODEX])["context"]["used"],
            24_993
        );
    }

    #[test]
    fn a_live_summary_carries_it_too() {
        use crate::live::{summary, LState, Meta};
        let reg = Registry::builtin().unwrap();
        let meta = |agent: &str| Meta {
            id: CODEX.into(),
            agent: agent.into(),
            build: "default".into(),
            cwd: "/tmp".into(),
            permission: "ask".into(),
            started_at: "2026-11-17T10:00:00Z".into(),
            native_steer: false,
            opened: std::time::Instant::now(),
            launch: None,
            auth: aura_core::accounts::AuthSource::own(agent),
            compaction: rule(&reg, agent, "default"),
        };
        let mut s = LState::default();
        s.context = Some((Some(24_993), Some(258_400)));
        let v = summary(&meta("codex"), &s);
        assert_eq!(
            (
                v["context"]["compact_at"].clone(),
                v["context"]["compact_origin"].clone()
            ),
            (json!(244_800), json!("aura"))
        );
        // Claude reports its own: the report wins over any rule
        s.context = Some((Some(76_938), Some(1_000_000)));
        s.ctx.feed(&json!({"type": "context_usage", "snapshot": {"total": 76_938, "max": 1_000_000, "autocompact_threshold": 967_000}}));
        let v = summary(&meta("claude"), &s);
        assert_eq!(
            (
                v["context"]["compact_at"].clone(),
                v["context"]["compact_origin"].clone()
            ),
            (json!(967_000), json!("agent"))
        );
    }
}
