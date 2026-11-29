//! Privacy-safe fields of a native compaction boundary. Message bodies, summary text, artifact
//! paths, tool names and provider IDs never enter the normalized evidence.
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    Auto,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageKind {
    User,
    Assistant,
    ToolResult,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptMessages {
    pub turn: u32,
    pub kind: MessageKind,
    pub count: u64,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Evidence {
    pub trigger: Option<Trigger>,
    pub messages_summarized: Option<u64>,
    pub preserved_messages: Option<u64>,
    pub preserved_segment: bool,
    pub retained_summary: bool,
    /// Deferred tool names discovered before compaction, used for later schema filtering.
    pub discovered_tools: Option<u64>,
    /// Artifact versions recorded before compaction for a future session resume.
    pub artifact_versions: Option<u64>,
    /// A bounded sample grouped by observed turn and provider message type. Only explicit UUID
    /// membership is matched. Unmatched or evicted UUIDs never imply removal.
    pub matched: Vec<KeptMessages>,
}

pub fn preserved_ids(meta: &Value) -> Option<&Vec<Value>> {
    let p = &meta["preserved_messages"];
    p["all_uuids"].as_array().or_else(|| p["uuids"].as_array())
}

/// Claude Code's stream-json compact_boundary schema (2.1.329). Older producers expose only
/// trigger and pre_tokens. Restrict the shape for replay of older --raw normalized transcripts.
pub fn claude_boundary(frame: &Value) -> Option<(Option<u64>, Option<u64>, Evidence)> {
    if frame["type"] != "system"
        || frame["subtype"] != "compact_boundary"
        || !frame["parent_tool_use_id"].is_null()
        || frame["historical"] == true
    {
        return None;
    }
    let m = &frame["compact_metadata"];
    let segment = &m["preserved_segment"];
    let count = |key: &str| m[key].as_array().map(|v| v.len() as u64);
    let evidence = Evidence {
        trigger: match m["trigger"].as_str() {
            Some("manual") => Some(Trigger::Manual),
            Some("auto") => Some(Trigger::Auto),
            _ => None,
        },
        messages_summarized: m["messages_summarized"].as_u64(),
        preserved_messages: preserved_ids(m).map(|ids| ids.len() as u64),
        preserved_segment: ["head_uuid", "tail_uuid", "anchor_uuid"]
            .iter()
            .all(|k| segment[*k].as_str().is_some_and(|s| !s.is_empty())),
        discovered_tools: count("pre_compact_discovered_tools"),
        artifact_versions: count("pre_compact_artifact_read_versions"),
        ..Evidence::default()
    };
    Some((
        m["pre_tokens"].as_u64(),
        m["post_tokens"].as_u64(),
        evidence,
    ))
}

/// Anthropic's context_management.applied_edits response describes changes to this request.
/// It can recur on another request and is never a whole-session cumulative savings figure.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Cleared {
    pub tool_uses: u64,
    pub tool_input_tokens: Option<u64>,
    pub thinking_turns: u64,
    pub thinking_input_tokens: Option<u64>,
}

impl Cleared {
    pub fn from_response(management: &Value) -> Option<Self> {
        let mut result = Cleared::default();
        for edit in management["applied_edits"].as_array()? {
            let (count, tokens, key) = match edit["type"].as_str() {
                Some("clear_tool_uses_20250919") => (
                    &mut result.tool_uses,
                    &mut result.tool_input_tokens,
                    "cleared_tool_uses",
                ),
                Some("clear_thinking_20251015") => (
                    &mut result.thinking_turns,
                    &mut result.thinking_input_tokens,
                    "cleared_thinking_turns",
                ),
                _ => continue,
            };
            if let Some(n) = edit[key].as_u64().filter(|&n| n > 0) {
                // Only report token counts when the response supplies them for every included edit.
                let reported = edit["cleared_input_tokens"].as_u64();
                *tokens = if *count == 0 {
                    reported
                } else {
                    tokens.and_then(|a| reported.map(|b| a.saturating_add(b)))
                };
                *count = count.saturating_add(n);
            }
        }
        (result.tool_uses > 0 || result.thinking_turns > 0).then_some(result)
    }
}
