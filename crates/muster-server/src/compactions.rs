//! Inspection of completed compactions, applied context edits, and observed usage decreases.
//! The same reducer consumes live events and normalized transcripts. A nearby usage report or
//! section snapshot describes an observation, never proof of what a provider deleted.
use crate::api::blocking;
use crate::live::lock;
use crate::util::{not_found, ApiResult};
use crate::{recent, AppState};
use axum::extract::{Path, State};
use axum::Json;
use muster_core::compaction::{claude_boundary, Cleared, Evidence, MessageKind, Trigger};
use muster_core::transcript;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;

const LIMIT: usize = 64;
const SECTIONS: &[&str] = &[
    "system_prompt",
    "system_tools",
    "mcp_tools",
    "mcp_instructions",
    "memory_files",
    "skills",
    "startup_context",
    "messages",
    "custom_agents",
    "slash_commands",
];

#[derive(Debug, Serialize)]
struct Section {
    id: &'static str,
    before: u64,
    after: u64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    estimated: bool,
}

#[derive(Debug, Serialize)]
struct Entry {
    id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    seq: Option<u64>,
    t: u64,
    turn: u32,
    kind: &'static str,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    completion_unknown: bool,
    trigger: Option<Trigger>,
    before: Option<u64>,
    after: Option<u64>,
    before_source: Option<&'static str>,
    after_source: Option<&'static str>,
    removed: Vec<String>,
    summarized: Vec<String>,
    retained: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    before_inventory: Vec<String>,
    sections: Vec<Section>,
}

#[derive(Debug, Default)]
pub(crate) struct Inspection {
    events: VecDeque<Entry>,
    seen: u64,
    pub(crate) rev: u64,
    incomplete: bool,
    turns: u32,
    last_seq: u64,
    acp: bool,
    latest_total: Option<Sample>,
    open: bool,
    last_usage: Option<Sample>,
    last_snapshot: Option<Snapshot>,
    /// At most one identified boundary lies between adjacent observations.
    await_total: bool,
    before_sections: Option<Snapshot>,
}

#[derive(Clone, Copy, Debug)]
struct Sample {
    tokens: u64,
    source: &'static str,
}

impl Sample {
    fn reported(tokens: u64) -> Self {
        Self {
            tokens,
            source: "reported",
        }
    }
    fn observation(tokens: u64, estimated: bool) -> Self {
        Self {
            tokens,
            source: if estimated { "estimate" } else { "observed" },
        }
    }
}

#[derive(Debug)]
struct Snapshot {
    total: Sample,
    sections_estimated: bool,
    sections: BTreeMap<&'static str, u64>,
}

fn snapshot(s: &Value) -> Option<Snapshot> {
    let mut sections = BTreeMap::new();
    for cat in s["categories"].as_array()? {
        if cat["kind"] != "used" {
            continue;
        }
        if let Some(id) = SECTIONS.iter().copied().find(|&id| cat["id"] == id) {
            if let Some(tokens) = cat["tokens"].as_u64() {
                sections.insert(id, tokens);
            }
        }
    }
    // These are nested portions of Messages. Older snapshots materialized missing fields as
    // zero, so only positive values on both sides support a measured change.
    if s["source"] == "claude get_context_usage" && sections.contains_key("messages") {
        for (key, id) in [
            ("tool_calls", "message_tool_calls"),
            ("tool_results", "message_tool_results"),
            ("assistant", "message_assistant"),
            ("user", "message_user"),
            ("attachments", "message_attachments"),
        ] {
            if let Some(n) = s["messages"][key].as_u64().filter(|&n| n > 0) {
                sections.insert(id, n);
            }
        }
    }
    let source = s["source"].as_str().unwrap_or_default();
    // Qwen estimates each category locally even after it has measured a request total.
    (!sections.is_empty()).then_some(Snapshot {
        total: Sample::observation(s["total"].as_u64()?, source.contains("(qwen's estimate)")),
        sections_estimated: source.contains("qwen/status/session/context_usage"),
        sections,
    })
}

fn counted(n: u64, singular: &str, plural: &str) -> String {
    format!("{n} {}", if n == 1 { singular } else { plural })
}

impl Inspection {
    fn boundary(
        &mut self,
        t: u64,
        kind: &'static str,
        before: Option<Sample>,
        after: Option<Sample>,
        evidence: Evidence,
    ) {
        let before = before.or(self.latest_total.take());
        self.last_usage = None;
        self.before_sections = self.last_snapshot.take();
        self.await_total = after.is_none();
        self.seen += 1;
        let mut row = Entry {
            id: self.seen,
            seq: None,
            t,
            turn: self.turns + u32::from(self.open),
            kind,
            completion_unknown: false,
            trigger: evidence.trigger,
            before: before.map(|s| s.tokens),
            after: after.map(|s| s.tokens),
            before_source: before.map(|s| s.source),
            after_source: after.map(|s| s.source),
            removed: Vec::new(),
            summarized: Vec::new(),
            retained: Vec::new(),
            before_inventory: Vec::new(),
            sections: Vec::new(),
        };
        if let Some(n) = evidence.messages_summarized {
            row.summarized.push(counted(n, "message", "messages"));
        }
        if let Some(n) = evidence.preserved_messages {
            row.retained.push(counted(n, "message", "messages"));
        } else if evidence.preserved_segment {
            row.retained.push("A conversation segment".into());
        }
        for matched in evidence.matched.iter().take(16) {
            let (one, many) = match matched.kind {
                MessageKind::User => ("user message", "user messages"),
                MessageKind::Assistant => ("assistant message", "assistant messages"),
                MessageKind::ToolResult => ("tool-result message", "tool-result messages"),
            };
            row.retained.push(format!(
                "Turn {} · {}",
                matched.turn,
                counted(matched.count, one, many)
            ));
        }
        if evidence.retained_summary {
            row.retained.push("A compaction summary".into());
        }
        if let Some(n) = evidence.discovered_tools {
            row.before_inventory.push(counted(
                n,
                "discovered tool reference",
                "discovered tool references",
            ));
        }
        if let Some(n) = evidence.artifact_versions {
            row.before_inventory.push(counted(
                n,
                "artifact version reference",
                "artifact version references",
            ));
        }
        if self.events.len() == LIMIT {
            self.events.pop_front();
        }
        self.events.push_back(row);
        self.rev += 1;
    }

    fn observed_after(&mut self, total: Sample) {
        if self.await_total {
            if let Some(last) = self.events.back_mut() {
                last.after = Some(total.tokens);
                last.after_source = Some(total.source);
                self.rev += 1;
            }
            self.await_total = false;
        }
    }

    fn on_snapshot(&mut self, t: u64, snap: Snapshot) {
        if self.last_usage.is_none() {
            if let Some(last) = self
                .last_snapshot
                .as_ref()
                .filter(|s| s.total.tokens > snap.total.tokens)
            {
                self.boundary(
                    t,
                    "decrease",
                    Some(last.total),
                    Some(snap.total),
                    Evidence::default(),
                );
            }
        }
        self.observed_after(snap.total);
        if let Some(old) = self.before_sections.take() {
            let deltas: Vec<_> = old
                .sections
                .into_iter()
                .filter_map(|(id, before)| {
                    let after = *snap.sections.get(id)?;
                    (before != after).then_some(Section {
                        id,
                        before,
                        after,
                        estimated: old.sections_estimated || snap.sections_estimated,
                    })
                })
                .collect();
            if !deltas.is_empty() {
                self.events.back_mut().unwrap().sections = deltas;
                self.rev += 1;
            }
        }
        self.latest_total = Some(snap.total);
        self.last_snapshot = Some(snap);
    }

    fn reset_observations(&mut self) {
        self.await_total = false;
        self.last_usage = None;
        self.latest_total = None;
        self.last_snapshot = None;
        self.before_sections = None;
    }

    fn note_incomplete(&mut self) {
        if !self.incomplete {
            self.incomplete = true;
            self.rev += 1;
        }
    }

    pub(crate) fn feed(&mut self, e: &Value) {
        if let Some(seq) = e["seq"].as_u64().filter(|&n| n > 0) {
            if seq > self.last_seq.saturating_add(1) {
                self.reset_observations();
                self.note_incomplete();
            }
            self.last_seq = seq;
        }
        let previously_seen = self.seen;
        let t = e["t"].as_u64().unwrap_or(0);
        match e["type"].as_str() {
            Some(
                "user_prompt" | "tool_call" | "tool_update" | "chunk" | "plan"
                | "permission_request",
            ) => self.open = true,
            Some("turn_end") => {
                self.turns += 1;
                self.open = false;
            }
            Some("session_started") => {
                self.acp = e["capabilities"].get("protocolVersion").is_some();
                self.reset_observations();
            }
            Some("context_version") => self.reset_observations(),
            Some("recording_issue") if e["store"] == "transcript" => {
                self.note_incomplete();
            }
            Some("log_gap" | "log_truncated") => {
                self.reset_observations();
                self.note_incomplete();
            }
            Some("context_cleared") => {
                if let Ok(cleared) = Cleared::deserialize(&e["cleared"]) {
                    if cleared.tool_uses == 0 && cleared.thinking_turns == 0 {
                        return;
                    }
                    self.boundary(t, "clearing", None, None, Evidence::default());
                    let row = self.events.back_mut().unwrap();
                    for (n, tokens, one, many) in [
                        (
                            cleared.tool_uses,
                            cleared.tool_input_tokens,
                            "tool use",
                            "tool uses",
                        ),
                        (
                            cleared.thinking_turns,
                            cleared.thinking_input_tokens,
                            "turn of thinking",
                            "turns of thinking",
                        ),
                    ] {
                        if n > 0 {
                            let mut label = counted(n, one, many);
                            if let Some(k) = tokens {
                                label.push_str(&format!(" · {k} input tokens"));
                            }
                            row.removed.push(label);
                        }
                    }
                }
            }
            Some("compaction") => {
                let evidence = Evidence::deserialize(&e["evidence"]).unwrap_or_default();
                self.boundary(
                    t,
                    "compaction",
                    e["before"].as_u64().map(Sample::reported),
                    e["after"].as_u64().map(Sample::reported),
                    evidence,
                );
                // Earlier ACP drivers discarded the lifecycle status on every update.
                if self.acp && e["evidence"].is_null() {
                    self.events.back_mut().unwrap().completion_unknown = true;
                }
            }
            Some("raw") => {
                if let Some((before, after, evidence)) = claude_boundary(&e["payload"]) {
                    self.boundary(
                        t,
                        "compaction",
                        before.map(Sample::reported),
                        after.map(Sample::reported),
                        evidence,
                    );
                }
            }
            Some("context_usage") => {
                if let Some(snap) = snapshot(&e["snapshot"]) {
                    self.on_snapshot(t, snap);
                }
            }
            Some("usage") => {
                if let Some(total) = e["context_used"].as_u64() {
                    let total = Sample::observation(total, e["source"] == "estimate");
                    if let Some(prev) = self.last_usage.filter(|p| total.tokens < p.tokens) {
                        self.boundary(t, "decrease", Some(prev), Some(total), Evidence::default());
                    }
                    self.observed_after(total);
                    self.last_usage = Some(total);
                    self.latest_total = Some(total);
                }
            }
            _ => {}
        }
        if self.seen != previously_seen {
            if let Some(row) = self.events.back_mut() {
                row.seq = e["seq"].as_u64();
            }
        }
    }

    fn document(&self, id: &str) -> Value {
        json!({"session": id, "events": self.events, "omitted": self.seen - self.events.len() as u64,
            "incomplete": self.incomplete})
    }
}

pub(crate) async fn inspect(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> ApiResult {
    if let Some(live) = st.live(&id) {
        return Ok(Json(lock(&live.state).ctx.inspection.document(&id)));
    }
    let doc = blocking(move || {
        if transcript::exists(&st.home, &id) {
            let archive = crate::context::archived_aggregate(&st.home, &id);
            return Some(archive.inspection.document(&id));
        }
        recent::load(&st.home).contains_key(&id).then(|| {
            Inspection {
                incomplete: true,
                ..Default::default()
            }
            .document(&id)
        })
    })
    .await?;
    doc.map(Json).ok_or_else(|| not_found("no such session"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(total: u64, messages: u64, results: u64) -> Value {
        json!({"type":"context_usage","snapshot":{"source":"claude get_context_usage","total":total,
            "categories":[{"id":"messages","kind":"used","tokens":messages},
                          {"id":"secret-path","name":"sensitive","kind":"used","tokens":messages}],
            "messages":{"tool_results":results}, "details":{"secret":"payload"}}})
    }

    #[test]
    fn nearby_sections_are_observations_and_missing_is_unknown() {
        let mut h = Inspection::default();
        for r in [
            json!({"type":"user_prompt","text":"private"}),
            snap(100, 80, 50),
            json!({"type":"usage","context_used":101}),
            json!({"type":"compaction","before":110,"evidence":{"trigger":"manual","messages_summarized":3,"preserved_segment":true}}),
            json!({"type":"usage","context_used":41}),
            snap(40, 25, 5),
            json!({"type":"usage","context_used":30}),
            snap(35, 20, 0),
        ] {
            h.feed(&r);
        }
        let doc = h.document("id");
        let r = &doc["events"][0];
        assert_eq!(r["before"], 110);
        assert_eq!(r["before_source"], "reported");
        assert_eq!(r["after"], 41);
        assert_eq!(r["after_source"], "observed");
        assert_eq!(
            r["sections"],
            json!([{"id":"message_tool_results","before":50,"after":5},{"id":"messages","before":80,"after":25}])
        );
        assert_eq!(r["summarized"], json!(["3 messages"]));
        assert_eq!(r["retained"], json!(["A conversation segment"]));
        assert_eq!(r["removed"], json!([]));
        let d = &doc["events"][1];
        assert_eq!(d["kind"], "decrease");
        assert_eq!(d["before_source"], "observed");
        assert_eq!(d["retained"], json!([]));
        assert_eq!(
            d["sections"],
            json!([{"id":"messages","before":25,"after":20}])
        );
        assert!(!doc.to_string().contains("secret"));
    }

    #[test]
    fn a_provider_estimate_stays_an_estimate_on_both_sides() {
        let mut h = Inspection::default();
        let estimate = |total, messages| {
            let mut s = snap(total, messages, 0);
            s["snapshot"]["source"] =
                json!("acp: qwen/status/session/context_usage (qwen's estimate)");
            s
        };
        h.feed(&estimate(90, 80));
        h.feed(&json!({"type":"compaction"}));
        h.feed(&estimate(15, 5));
        let row = &h.document("id")["events"][0];
        assert_eq!(row["before_source"], "estimate");
        assert_eq!(row["after_source"], "estimate");
        assert_eq!(row["sections"][0]["estimated"], true);
    }

    #[test]
    fn qwen_sections_are_estimates_even_with_measured_request_totals() {
        let mut h = Inspection::default();
        for (total, messages) in [(90, 80), (15, 5)] {
            let mut row = snap(total, messages, 0);
            row["snapshot"]["source"] =
                json!("acp: qwen/status/session/context_usage + usage_update");
            h.feed(&row);
        }
        let row = &h.document("id")["events"][0];
        assert_eq!(row["before_source"], "observed");
        assert_eq!(row["after_source"], "observed");
        assert_eq!(
            row["sections"],
            json!([{"id":"messages","before":80,"after":5,"estimated":true}])
        );
    }

    #[test]
    fn old_acp_marker_preserves_its_unknown_outcome() {
        let mut h = Inspection::default();
        h.feed(&json!({"type":"session_started","capabilities":{"protocolVersion":1}}));
        h.feed(&json!({"type":"compaction","before":null,"after":null}));
        h.feed(&json!({"type":"compaction","evidence":{}}));
        let doc = h.document("id");
        assert_eq!(doc["events"][0]["completion_unknown"], true);
        assert!(doc["events"][1].get("completion_unknown").is_none());
    }

    #[test]
    fn pre_compact_inventory_has_no_implied_retention() {
        let mut history = Inspection::default();
        let boundary = |metadata| {
            json!({"type":"raw","payload":{
                "type":"system","subtype":"compact_boundary","compact_metadata":metadata
            }})
        };
        history.feed(&boundary(json!({
            "pre_compact_discovered_tools":["private-name","another-name"],
            "pre_compact_artifact_read_versions":[{"slug":"private-path","ver":"private-version"}]
        })));
        history.feed(&boundary(json!({"pre_compact_discovered_tools":[]})));
        history.feed(&boundary(json!({})));
        let doc = history.document("id");
        let events = &doc["events"];
        assert_eq!(
            events[0]["before_inventory"],
            json!([
                "2 discovered tool references",
                "1 artifact version reference"
            ])
        );
        assert_eq!(events[0]["retained"], json!([]));
        assert_eq!(
            events[1]["before_inventory"],
            json!(["0 discovered tool references"])
        );
        assert!(events[2].get("before_inventory").is_none());
        assert!(!doc.to_string().contains("private"));
    }

    #[test]
    fn consecutive_boundaries_and_gaps_cannot_share_evidence() {
        let mut h = Inspection::default();
        for r in [
            snap(100, 70, 4),
            json!({"type":"compaction"}),
            json!({"type":"compaction"}),
            snap(20, 3, 0),
            json!({"type":"log_gap"}),
            json!({"type":"usage","context_used":3}),
        ] {
            h.feed(&r);
        }
        let d = h.document("id");
        assert_eq!(d["incomplete"], true);
        assert_eq!(d["events"].as_array().unwrap().len(), 2);
        assert_eq!(d["events"][0]["after"], Value::Null);
        assert_eq!(d["events"][1]["before"], Value::Null);
        assert_eq!(d["events"][1]["sections"], json!([]));
    }

    #[test]
    fn explicit_clearing_and_older_raw_boundaries_keep_only_allowlisted_facts() {
        let mut h = Inspection::default();
        for r in [
            json!({"type":"raw","payload":{"type":"system","subtype":"compact_boundary",
            "compact_metadata":{"pre_tokens":500,"post_tokens":30,"user_context":"secret","preserved_messages":{"uuids":["secret"]}}}}),
            json!({"type":"context_cleared","cleared":{"tool_uses":3,"tool_input_tokens":96,"thinking_turns":2,"summary":"secret"}}),
        ] {
            h.feed(&r);
        }
        let d = h.document("id");
        assert_eq!(d["events"][0]["retained"], json!(["1 message"]));
        assert_eq!(d["events"][0]["after_source"], "reported");
        assert_eq!(d["events"][1]["kind"], "clearing");
        assert_eq!(
            d["events"][1]["removed"],
            json!(["3 tool uses · 96 input tokens", "2 turns of thinking"])
        );
        assert!(!d.to_string().contains("secret"));
        for _ in 0..LIMIT {
            h.feed(&json!({"type":"compaction"}));
        }
        let d = h.document("id");
        assert_eq!(d["omitted"], 2);
        assert_eq!(d["events"].as_array().unwrap().len(), LIMIT);
        assert_eq!(d["events"][0]["id"], 3);
    }
}
