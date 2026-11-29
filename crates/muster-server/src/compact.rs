//! Where a session compacts, for its summary row (`context.compact_at`, in tokens, with
//! `context.compact_origin`): the SAME value the `/context` view uses, so the folded context bar,
//! the session panel and the Context window can never disagree. The agent's own report (Claude
//! Code's `get_context_usage` threshold) wins; else the agent's documented rule (its manifest's
//! `compaction_ratio` / `compaction_reserve`) on the window. Nothing known: no field value (null),
//! never a guess.

use muster_core::ctxderive::Derived;
use muster_core::registry::Registry;
use muster_core::transcript;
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

/// What the agent's last `context_usage` report says about compaction: a point, or switched off.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reported {
    At(u64),
    Off,
}

/// The compaction point in tokens and who says so ("agent" or "muster"), exactly as the `/context`
/// view decides it: the agent's reported point; nothing when it reports auto-compaction switched
/// off (no rule in its place); else the rule on the window.
pub(crate) fn compact_at(
    rule: Option<(f64, Option<u64>)>,
    reported: Option<Reported>,
    window: Option<u64>,
) -> Option<(u64, &'static str)> {
    match reported {
        Some(Reported::At(t)) => return Some((t, "agent")),
        Some(Reported::Off) => return None,
        None => {}
    }
    let d = Derived {
        compaction: rule,
        ..Derived::default()
    };
    d.threshold(window.unwrap_or(0)).map(|t| (t, "muster"))
}

/// A summary's `context` object: used and size (as before), plus where it compacts. Older readers
/// ignore the two new fields.
pub(crate) fn context_json(used: Value, size: Value, at: Option<(u64, &'static str)>) -> Value {
    json!({"used": used, "size": size,
           "compact_at": at.map(|a| a.0), "compact_origin": at.map(|a| a.1)})
}

/// Transcripts read for a stored session's report, cached by the transcript's mtime.
type Seen = HashMap<String, (Option<SystemTime>, Option<Reported>)>;
const MAX_CACHED: usize = 512;
/// Rows per read while scanning (by byte offset: each read continues where the last one ended).
const SCAN_ROWS: usize = 10_000;

/// A stored session's last compaction report, from its transcript, for any agent whose driver
/// emits `context_usage`. One pass by byte offset; cached until the transcript changes.
pub(crate) fn stored_reported(home: &Path, id: &str) -> Option<Reported> {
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
    let mut off = 0;
    while let Some((rows, next)) = transcript::read_from(home, id, off, SCAN_ROWS) {
        for e in &rows {
            if e["type"] == "context_usage" {
                last = reported_of(&e["snapshot"]);
            }
        }
        if rows.is_empty() || next <= off {
            break;
        }
        off = next;
    }
    if let Ok(mut c) = cache.lock() {
        if c.len() >= MAX_CACHED {
            c.clear();
        }
        c.insert(key, (mtime, last));
    }
    last
}

/// What one snapshot reports (each report replaces the last one): switched off, a point, or
/// nothing about compaction.
pub(crate) fn reported_of(snapshot: &Value) -> Option<Reported> {
    if snapshot["autocompact_enabled"] == json!(false) {
        return Some(Reported::Off);
    }
    snapshot["autocompact_threshold"]
        .as_u64()
        .filter(|t| *t > 0)
        .map(Reported::At)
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
            muster_core::record::launches_path(h.path()),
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
            muster_core::record::turns_path(h.path()),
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
            compact_at(
                Some((0.85, None)),
                Some(Reported::At(967_000)),
                Some(1_000_000)
            ),
            Some((967_000, "agent"))
        );
        assert_eq!(
            compact_at(Some((0.85, None)), None, Some(256_000)),
            Some((217_600, "muster"))
        );
        assert_eq!(
            compact_at(Some((0.85, Some(50_000))), None, Some(256_000)),
            Some((206_000, "muster"))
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
            // the same number the /context view draws (agent-reported or muster's rule)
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
            "muster"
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
            auth: muster_core::accounts::AuthSource::own(agent),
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
            (json!(244_800), json!("muster"))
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

    fn write_launch(h: &Path, id: &str, agent: &str, size: u64) {
        use std::io::Write as _;
        let mut l = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(muster_core::record::launches_path(h))
            .unwrap();
        l.write_all(line(json!({"session": id, "agent": agent, "build": "default", "phase": "start", "start": "2026-11-17T10:00:00Z", "cwd": "/tmp"})).as_bytes()).unwrap();
        let mut t = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(muster_core::record::turns_path(h))
            .unwrap();
        t.write_all(
            line(json!({"session": id, "turn": 1, "context_used": 30_000, "context_size": size}))
                .as_bytes(),
        )
        .unwrap();
    }
    fn write_events(h: &Path, id: &str, rows: &[Value]) {
        let d = transcript::dir_of(h, id).unwrap();
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(
            d.join("events.jsonl"),
            rows.iter().map(|v| line(v.clone())).collect::<String>(),
        )
        .unwrap();
    }
    fn snap(threshold: u64, enabled: Option<bool>, max: u64) -> Value {
        json!({"type": "context_usage", "snapshot": {"total": 30_000, "max": max, "autocompact_threshold": threshold, "autocompact_enabled": enabled}})
    }

    /// Astra review #2: auto-compaction switched off stays off: no reported point, and no rule in its place.
    #[test]
    fn auto_compaction_switched_off_stays_off_in_the_summary_and_the_view() {
        const OFF: &str = "9c1e2d3c-4b5a-4968-8776-5a4b3c2d1e0f";
        let h = tempfile::tempdir().unwrap();
        write_launch(h.path(), OFF, "codex", 258_400);
        write_events(
            h.path(),
            OFF,
            &[
                json!({"seq": 1, "type": "user_prompt", "text": "x"}),
                json!({"seq": 2, "type": "usage", "context_used": 30_000, "context_size": 258_400, "t": 2}),
                snap(80_000, Some(false), 258_400),
                json!({"seq": 4, "type": "turn_end", "t": 3}),
            ],
        );
        let reg = Registry::builtin().unwrap();
        let all = crate::recent::load(h.path());
        let s = crate::recent::summary(&reg, h.path(), OFF, &all[OFF]);
        assert_eq!(s["context"]["compact_at"], Value::Null, "{}", s["context"]);
        let v = crate::context::stored(&reg, h.path(), h.path(), OFF).unwrap();
        assert_eq!(
            v["latest"]["autocompact_threshold"],
            Value::Null,
            "the view agrees: {}",
            v["latest"]
        );
        // live: the same
        let mut st = crate::live::LState::default();
        st.context = Some((Some(30_000), Some(258_400)));
        st.ctx.feed(&snap(80_000, Some(false), 258_400));
        assert_eq!(
            crate::compact::compact_at(
                rule(&reg, "codex", "default"),
                st.ctx.reported(),
                Some(258_400)
            ),
            None
        );
    }

    /// Astra review #3: every driver that reports a threshold keeps it in the stored summary (not only Claude).
    #[test]
    fn a_reported_threshold_of_any_agent_survives_a_restart() {
        const ACP: &str = "ac1e2d3c-4b5a-4968-8776-5a4b3c2d1e0f";
        let h = tempfile::tempdir().unwrap();
        write_launch(h.path(), ACP, "grok", 256_000);
        write_events(
            h.path(),
            ACP,
            &[
                json!({"seq": 1, "type": "user_prompt", "text": "x"}),
                json!({"seq": 2, "type": "usage", "context_used": 30_000, "context_size": 256_000, "t": 2}),
                snap(200_000, None, 256_000),
            ],
        );
        let reg = Registry::builtin().unwrap();
        let all = crate::recent::load(h.path());
        let s = crate::recent::summary(&reg, h.path(), ACP, &all[ACP]);
        assert_eq!(
            (
                s["context"]["compact_at"].clone(),
                s["context"]["compact_origin"].clone()
            ),
            (json!(200_000), json!("agent"))
        );
        let v = crate::context::stored(&reg, h.path(), h.path(), ACP).unwrap();
        assert_eq!(
            v["latest"]["autocompact_threshold"], 200_000,
            "the view agrees"
        );
    }

    /// Astra review #1 (BLOCKER): a large transcript is read once, not page after page from byte zero. The scan of
    /// 120 000 rows costs about one pass of the reader, not a dozen.
    #[test]
    fn a_large_transcript_is_scanned_in_one_pass() {
        const BIG: &str = "b11e2d3c-4b5a-4968-8776-5a4b3c2d1e0f";
        let h = tempfile::tempdir().unwrap();
        write_launch(h.path(), BIG, "claude", 1_000_000);
        let mut rows: Vec<Value> = (0..120_000u64).map(|i| json!({"seq": i + 1, "type": "chunk", "role": "text", "text": "some streamed text of a turn", "t": i})).collect();
        rows.push(snap(967_000, Some(true), 1_000_000));
        write_events(h.path(), BIG, &rows);
        // one pass of the reader, for scale
        let t0 = std::time::Instant::now();
        let mut off = 0;
        while let Some((evs, next)) = transcript::read_from(h.path(), BIG, off, 10_000) {
            if evs.is_empty() || next <= off {
                break;
            }
            off = next;
        }
        let one = t0.elapsed();
        let t1 = std::time::Instant::now();
        assert_eq!(stored_reported(h.path(), BIG), Some(Reported::At(967_000)));
        let scan = t1.elapsed();
        eprintln!("120k-row transcript: scan {scan:?}, one reader pass {one:?}");
        assert!(
            scan < one * 4 + std::time::Duration::from_millis(50),
            "scan {scan:?} vs one pass {one:?}"
        );
    }
}
