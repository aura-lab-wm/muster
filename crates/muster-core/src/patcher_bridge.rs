//! Bridge to the `agent-patcher` System-Prompt Workbench CLI and Performance Benchmark harness.
//!
//! Prefers fast structured `--json` output from modern `agent-patcher` while keeping full
//! automatic fallback to legacy text output, and executes allowlisted prompt-workbench and
//! benchmark commands directly via [`crate::proc`] (never through a shell).

use crate::patcher::{self, PatchState};
use crate::{paths, proc, sanitize};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

/// Agents supported by the `agent-patcher` prompt workbench.
pub const PATCHER_AGENTS: &[&str] = &["claude", "codex", "qwen", "kimi", "agy", "grok"];

/// Actions permitted through [`run_action`] and [`run_action_ext`].
pub const ALLOWED_ACTIONS: &[&str] = &[
    "toggle", "suppress", "enable", "apply", "depatch", "macro", "snapshot", "restore",
];

/// Prompt compression macros permitted through [`run_action_ext`] with `action = "macro"`.
pub const ALLOWED_MACROS: &[&str] = &["strip-caps", "strip-hedging", "compact-whitespace"];

/// Diff baselines permitted through [`read_diff`].
pub const ALLOWED_DIFF_BASES: &[&str] = &["pristine", "lobotomized"];

/// Canonical metric ordering emitted by `agent-patcher bench`.
const CANONICAL_BENCH_METRICS: &[&str] = &[
    "cli_status",
    "cli_prompts_claude_status",
    "cli_prompts_claude_list",
    "cli_meter_status",
    "import_patcher",
    "import_workbench",
    "footer_line_self_test",
];

const OVERVIEW_TIMEOUT: Duration = Duration::from_secs(4);
const PROMPTS_TIMEOUT: Duration = Duration::from_secs(8);
const DIFF_TIMEOUT: Duration = Duration::from_secs(10);
const AUDIT_TIMEOUT: Duration = Duration::from_secs(15);
const SNAPSHOTS_TIMEOUT: Duration = Duration::from_secs(8);
const MUTATE_BLOCK_TIMEOUT: Duration = Duration::from_secs(15);
const MACRO_TIMEOUT: Duration = Duration::from_secs(30);
const APPLY_DEPATCH_TIMEOUT: Duration = Duration::from_secs(90);
const BENCH_TIMEOUT: Duration = Duration::from_secs(90);

const MAX_TARGET_LEN: usize = 128;
const MAX_BENCH_LABEL_LEN: usize = 40;
const MAX_BENCH_HISTORY_LIMIT: usize = 1000;
const MAX_BENCH_LINE_BYTES: usize = 256 * 1024;
const MAX_BENCH_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Capture cap for large structured JSON responses (`prompts list --json`, `diff --json`, `audit --json`).
/// Large prompt blocks can exceed [`proc::MAX_CAPTURE`] (1 MiB) when returning 3-way stock/base/live/diff text.
const LARGE_JSON_CAPTURE: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatcherAgentSummary {
    pub agent: String,
    pub state: String,
    pub detail: String,
    pub drift: Option<String>,
    pub blocks_total: Option<u64>,
    pub blocks_active: Option<u64>,
    pub blocks_suppressed: Option<u64>,
    pub blocks_edited: Option<u64>,
    pub tokens_live: Option<u64>,
    pub tokens_stock: Option<u64>,
    pub tokens_saved: Option<i64>,
    pub saved_pct: Option<f64>,
    pub bytes_live: Option<u64>,
    pub bytes_cap: Option<u64>,
    pub cap_ok: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatcherOverviewDoc {
    pub installed: bool,
    pub binary: Option<String>,
    pub error: Option<String>,
    pub agents: Vec<PatcherAgentSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatcherPromptBlock {
    pub id: String,
    pub title: String,
    pub category: String,
    pub status: String,
    pub tokens: u64,
    pub delta_tokens: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PatcherPromptsDoc {
    pub agent: String,
    pub summary: Option<PatcherAgentSummary>,
    pub blocks: Vec<PatcherPromptBlock>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PatcherDiffDoc {
    pub agent: String,
    pub id: String,
    pub title: String,
    pub status: String,
    pub stock: String,
    pub base: String,
    pub live: String,
    pub unified_diff: String,
    pub placeholders: Vec<String>,
    pub missing_vars: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PatcherAuditIssue {
    pub severity: String,
    pub code: String,
    pub block_id: Option<String>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PatcherAuditDoc {
    pub agent: String,
    pub ok: bool,
    pub bytes_live: u64,
    pub byte_cap: u64,
    pub over_cap: bool,
    pub poison_count: u64,
    pub issues: Vec<PatcherAuditIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PatcherSnapshotRow {
    pub id: String,
    pub created_at: String,
    pub note: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PatcherSnapshotsDoc {
    pub agent: String,
    pub snapshots: Vec<PatcherSnapshotRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PerfBenchCase {
    pub name: String,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub min_ms: f64,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PerfBenchRun {
    pub id: String,
    pub ts_ms: u64,
    pub iso_time: String,
    pub git_sha: String,
    pub label: String,
    pub source: String,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub mean_ms: f64,
    pub cases: Vec<PerfBenchCase>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PerfBenchDoc {
    pub history: Vec<PerfBenchRun>,
    pub latest: Option<PerfBenchRun>,
    pub baseline: Option<PerfBenchRun>,
}

/// Remove ANSI CSI (`ESC [ ... final`) and OSC (`ESC ] ... BEL/ST`) escape sequences before
/// passing text through [`sanitize::clean`].
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                chars.next();
                for ch in chars.by_ref() {
                    if ('@'..='~').contains(&ch) {
                        break;
                    }
                }
            }
            Some(']') => {
                chars.next();
                while let Some(ch) = chars.next() {
                    if ch == '\u{7}' {
                        break;
                    }
                    if ch == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn clean_line(line: &str) -> String {
    sanitize::clean(&strip_ansi(line))
}

fn clean_multiline(text: &str) -> String {
    sanitize::mask_secrets(&sanitize::clean_text(&strip_ansi(text)))
}

fn finite_nonneg_f64(val: Option<&Value>) -> Option<f64> {
    let v = val?.as_f64()?;
    if v.is_finite() && v >= 0.0 {
        Some(if v == 0.0 { 0.0 } else { v })
    } else {
        None
    }
}

fn finite_f64(val: Option<&Value>) -> Option<f64> {
    let v = val?.as_f64()?;
    if v.is_finite() {
        Some(if v == 0.0 { 0.0 } else { v })
    } else {
        None
    }
}

fn round2(v: f64) -> f64 {
    if !v.is_finite() {
        return 0.0;
    }
    let r = (v * 100.0).round() / 100.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn json_u64_any(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| obj.get(*k)?.as_u64())
}

fn json_i64_any(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| obj.get(*k)?.as_i64())
}

fn json_bool_any(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|k| obj.get(*k)?.as_bool())
}

fn json_str_clean(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| obj.get(*k)?.as_str())
        .map(clean_line)
}

/// Parse a parenthesized percentage such as `(-34.2%)`, `(- 0.0%)`, or `(+2.5%)` into `saved_pct`
/// where positive values represent tokens saved (a reduction) and negative values represent growth.
fn extract_saved_pct(line: &str) -> Option<f64> {
    let mut rest = line;
    while let Some(open) = rest.find('(') {
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(')') else {
            break;
        };
        let inside = &after_open[..close];
        if inside.contains('%') {
            let compact: String = inside.chars().filter(|c| !c.is_whitespace()).collect();
            if let Some(num) = compact.strip_suffix('%') {
                let parsed = if let Some(neg) = num.strip_prefix('-') {
                    neg.parse::<f64>().ok()
                } else if let Some(pos) = num.strip_prefix('+') {
                    pos.parse::<f64>().ok().map(|v| -v)
                } else {
                    num.parse::<f64>().ok()
                };
                if let Some(v) = parsed.filter(|v| v.is_finite()) {
                    return Some(if v == 0.0 { 0.0 } else { v });
                }
            }
        }
        rest = &after_open[close + 1..];
    }
    None
}

fn parse_u64_pair(v: &str) -> Option<(u64, u64)> {
    let (a, b) = v.split_once('/')?;
    Some((a.trim().parse::<u64>().ok()?, b.trim().parse::<u64>().ok()?))
}

/// Parse one line of `agent-patcher prompts <agent> status`, e.g.:
/// `claude blocks=1415 (active=1162 suppressed=52 edited=201) tokens=363569/552454 saved=188885 (-34.2%) bytes=1427383/250000 [ok]`
pub fn parse_prompt_status_line(line: &str) -> Option<PatcherAgentSummary> {
    let cleaned = clean_line(line);
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut parts = trimmed.split_whitespace();
    let agent = parts.next()?;
    if agent.is_empty()
        || !agent
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }

    let mut blocks_total = None;
    let mut blocks_active = None;
    let mut blocks_suppressed = None;
    let mut blocks_edited = None;
    let mut tokens_live = None;
    let mut tokens_stock = None;
    let mut tokens_saved = None;
    let mut bytes_live = None;
    let mut bytes_cap = None;
    let mut cap_ok = None;

    for tok in parts {
        if tok.starts_with('[') && tok.ends_with(']') && tok.len() >= 2 {
            let tag = tok[1..tok.len() - 1].trim().to_ascii_lowercase();
            match tag.as_str() {
                "ok" => cap_ok = Some(true),
                "warn" | "over" | "over-cap" | "exceeded" | "fail" | "error" => {
                    cap_ok = Some(false)
                }
                _ => {}
            }
            continue;
        }
        let kv = tok.trim_matches(|c| matches!(c, '(' | ')' | ',' | ';'));
        if let Some((k, v)) = kv.split_once('=') {
            match k {
                "blocks" => blocks_total = v.parse::<u64>().ok(),
                "active" => blocks_active = v.parse::<u64>().ok(),
                "suppressed" => blocks_suppressed = v.parse::<u64>().ok(),
                "edited" => blocks_edited = v.parse::<u64>().ok(),
                "tokens" => {
                    if let Some((live, stock)) = parse_u64_pair(v) {
                        tokens_live = Some(live);
                        tokens_stock = Some(stock);
                    }
                }
                "saved" => tokens_saved = v.parse::<i64>().ok(),
                "bytes" => {
                    if let Some((live, cap)) = parse_u64_pair(v) {
                        bytes_live = Some(live);
                        bytes_cap = Some(cap);
                    }
                }
                _ => {}
            }
        }
    }

    let has_metrics = blocks_total.is_some()
        || blocks_active.is_some()
        || tokens_live.is_some()
        || tokens_saved.is_some()
        || bytes_live.is_some();
    if !has_metrics {
        return None;
    }

    let saved_pct = extract_saved_pct(trimmed);

    Some(PatcherAgentSummary {
        agent: agent.to_string(),
        state: "unknown".to_string(),
        detail: String::new(),
        drift: None,
        blocks_total,
        blocks_active,
        blocks_suppressed,
        blocks_edited,
        tokens_live,
        tokens_stock,
        tokens_saved,
        saved_pct,
        bytes_live,
        bytes_cap,
        cap_ok,
    })
}

/// Parse the JSON stdout of `agent-patcher status --json`.
/// Returns `None` if `stdout` is not a valid status JSON object containing an `"agents"` array.
pub fn parse_status_json(stdout: &str, known: &[&str]) -> Option<BTreeMap<String, PatchState>> {
    let val: Value = serde_json::from_str(stdout.trim()).ok()?;
    let arr = val.get("agents")?.as_array()?;

    let mut out = BTreeMap::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(agent_raw) = obj.get("agent").and_then(Value::as_str) else {
            continue;
        };
        let agent = clean_line(agent_raw).trim().to_ascii_lowercase();
        if !known.contains(&agent.as_str()) {
            continue;
        }
        let state = obj
            .get("state")
            .and_then(Value::as_str)
            .map(|s| clean_line(s).trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                obj.get("stock")
                    .and_then(Value::as_bool)
                    .map(|is_stock| if is_stock { "stock" } else { "patched" }.to_string())
            })
            .unwrap_or_else(|| "unknown".to_string());

        let detail_raw = obj
            .get("detail")
            .and_then(Value::as_str)
            .map(|s| clean_line(s).trim().to_string())
            .unwrap_or_default();
        let fp = obj
            .get("fingerprint")
            .and_then(Value::as_str)
            .map(|s| clean_line(s).trim().to_string())
            .unwrap_or_default();
        let detail = if detail_raw.is_empty() {
            fp
        } else {
            detail_raw
        };

        let drift_reason = obj
            .get("drift_reason")
            .and_then(Value::as_str)
            .map(|s| clean_line(s).trim().to_string())
            .filter(|s| !s.is_empty());

        let drift = if let Some(reason) = drift_reason {
            Some(reason)
        } else if let Some(s) = obj.get("drift").and_then(Value::as_str) {
            let cleaned = clean_line(s).trim().to_string();
            (!cleaned.is_empty()).then_some(cleaned)
        } else if let Some(flag) = obj.get("drift").and_then(Value::as_bool) {
            if flag {
                patcher::drift_of(&state, &detail).or_else(|| Some("drift detected".to_string()))
            } else {
                None
            }
        } else {
            patcher::drift_of(&state, &detail)
        };

        out.insert(
            agent.clone(),
            PatchState {
                agent,
                state,
                detail,
                drift,
            },
        );
    }

    Some(out)
}

/// Parse the JSON stdout of `agent-patcher prompts <agent> status --json`.
/// Returns `None` if `stdout` is not valid prompt-status JSON.
pub fn parse_prompt_status_json(stdout: &str) -> Option<PatcherAgentSummary> {
    let val: Value = serde_json::from_str(stdout.trim()).ok()?;
    let obj = val.as_object()?;

    let agent = obj
        .get("agent")
        .and_then(Value::as_str)
        .map(|s| clean_line(s).trim().to_ascii_lowercase())
        .filter(|s| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })?;

    let blocks_total = json_u64_any(obj, &["blocks_total", "total_blocks"]);
    let blocks_active = json_u64_any(obj, &["active", "blocks_active", "active_blocks"]);
    let blocks_suppressed = json_u64_any(
        obj,
        &["suppressed", "blocks_suppressed", "suppressed_blocks"],
    );
    let blocks_edited = json_u64_any(obj, &["edited", "blocks_edited", "edited_blocks"]);
    let tokens_live = json_u64_any(obj, &["tokens_live", "live_tokens"]);
    let tokens_stock = json_u64_any(obj, &["tokens_stock", "baseline_tokens"]);
    let tokens_saved = json_i64_any(obj, &["tokens_saved", "saved_tokens"]);
    let saved_pct = finite_f64(obj.get("saved_pct"));
    let bytes_live = json_u64_any(obj, &["bytes_live", "live_bytes"]);
    let bytes_cap = json_u64_any(obj, &["byte_cap", "bytes_cap", "max_file_bytes"]);
    let cap_ok = json_bool_any(obj, &["cap_ok"])
        .or_else(|| json_bool_any(obj, &["over_cap", "over_byte_cap"]).map(|over| !over));

    let has_metrics = blocks_total.is_some()
        || blocks_active.is_some()
        || tokens_live.is_some()
        || tokens_saved.is_some()
        || bytes_live.is_some();
    if !has_metrics {
        return None;
    }

    Some(PatcherAgentSummary {
        agent,
        state: "unknown".to_string(),
        detail: String::new(),
        drift: None,
        blocks_total,
        blocks_active,
        blocks_suppressed,
        blocks_edited,
        tokens_live,
        tokens_stock,
        tokens_saved,
        saved_pct,
        bytes_live,
        bytes_cap,
        cap_ok,
    })
}

/// Parse the JSON stdout of `agent-patcher prompts <agent> list --json`.
/// Accepts either a top-level JSON array or an object containing `"blocks": [...]`.
/// Returns `None` if `stdout` is not valid prompt-list JSON.
pub fn parse_prompt_list_json(stdout: &str) -> Option<Vec<PatcherPromptBlock>> {
    let val: Value = serde_json::from_str(stdout.trim()).ok()?;
    let arr = val
        .as_array()
        .or_else(|| val.get("blocks").and_then(Value::as_array))?;

    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .map(|s| clean_line(s).trim().to_string())
            .unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .map(|s| clean_line(s).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| id.clone());
        let category = obj
            .get("category")
            .and_then(Value::as_str)
            .map(|s| clean_line(s).trim().to_string())
            .unwrap_or_default();
        let status = obj
            .get("status")
            .and_then(Value::as_str)
            .map(|s| clean_line(s).trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "active".to_string());
        let tokens = obj.get("tokens").and_then(Value::as_u64).unwrap_or(0);
        let delta_tokens =
            json_i64_any(obj, &["delta_tokens", "delta"]).unwrap_or_else(|| {
                match obj.get("stock_tokens").and_then(Value::as_u64) {
                    Some(stock) => (tokens as i128 - stock as i128)
                        .clamp(i64::MIN as i128, i64::MAX as i128)
                        as i64,
                    None => 0,
                }
            });

        out.push(PatcherPromptBlock {
            id,
            title,
            category,
            status,
            tokens,
            delta_tokens,
        });
    }

    Some(out)
}

fn parse_prompt_list_line(line: &str) -> Option<PatcherPromptBlock> {
    let cleaned = clean_line(line);
    let trimmed = cleaned.trim();
    let (status, rest) = if let Some(r) = trimmed.strip_prefix("[x]") {
        ("active", r)
    } else if let Some(r) = trimmed.strip_prefix("[ ]") {
        ("suppressed", r)
    } else {
        let r = trimmed.strip_prefix("[e]")?;
        ("edited", r)
    };

    let rest = rest.trim_start();
    let tok_end = rest.find(|c: char| !c.is_ascii_digit())?;
    if tok_end == 0 {
        return None;
    }
    let tokens = rest[..tok_end].parse::<u64>().ok()?;
    let after_num = rest[tok_end..].trim_start();
    let after_tok = after_num.strip_prefix("tok")?.trim_start();

    let after_open = after_tok.strip_prefix('(')?;
    let close = after_open.find(')')?;
    let delta_compact: String = after_open[..close]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let delta_tokens = delta_compact.parse::<i64>().ok()?;

    let tail = after_open[close + 1..].trim();
    if tail.is_empty() {
        return None;
    }

    let (category, id, title) = if let Some((left, title_raw)) = tail.split_once(" :: ") {
        let left = left.trim();
        let (cat, id) = split_category_and_id(left);
        (cat, id, title_raw.trim().to_string())
    } else {
        let (cat, id) = split_category_and_id(tail);
        (cat, id.clone(), id)
    };

    if id.is_empty() {
        return None;
    }

    Some(PatcherPromptBlock {
        id,
        title,
        category,
        status: status.to_string(),
        tokens,
        delta_tokens,
    })
}

/// Split `<category>   <id>` where `<id>` is always the final non-whitespace token.
fn split_category_and_id(left: &str) -> (String, String) {
    match left.rfind(char::is_whitespace) {
        Some(pos) => (
            left[..pos].trim().to_string(),
            left[pos..].trim().to_string(),
        ),
        None => (String::new(), left.trim().to_string()),
    }
}

/// Parse the stdout of `agent-patcher prompts <agent> list`.
pub fn parse_prompt_list(output: &str) -> Vec<PatcherPromptBlock> {
    output.lines().filter_map(parse_prompt_list_line).collect()
}

fn parse_first_prompt_status(output: &str) -> Option<PatcherAgentSummary> {
    output.lines().find_map(parse_prompt_status_line)
}

fn clean_str_vec(val: Option<&Value>) -> Vec<String> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(Value::as_str)
        .map(|s| clean_line(s).trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Parse the JSON stdout of `agent-patcher prompts <agent> diff <target> --json`.
pub fn parse_diff_json(
    stdout: &str,
    fallback_agent: &str,
    fallback_id: &str,
) -> Result<PatcherDiffDoc, String> {
    let val: Value = serde_json::from_str(stdout.trim())
        .map_err(|e| format!("invalid JSON from agent-patcher prompts diff: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "expected JSON object from agent-patcher prompts diff".to_string())?;

    let agent = json_str_clean(obj, &["agent"])
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_agent.to_string());
    let id = json_str_clean(obj, &["id"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_id.to_string());
    let title = json_str_clean(obj, &["title"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| id.clone());
    let status = json_str_clean(obj, &["status"])
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "active".to_string());

    let stock = obj
        .get("stock")
        .and_then(Value::as_str)
        .map(clean_multiline)
        .unwrap_or_default();
    let base = obj
        .get("base")
        .and_then(Value::as_str)
        .map(clean_multiline)
        .unwrap_or_default();
    let live = obj
        .get("live")
        .and_then(Value::as_str)
        .map(clean_multiline)
        .unwrap_or_default();
    let unified_diff = obj
        .get("unified_diff")
        .and_then(Value::as_str)
        .map(clean_multiline)
        .unwrap_or_default();

    let (placeholders, missing_from_nested) = match obj.get("placeholders") {
        Some(Value::Array(_)) => (clean_str_vec(obj.get("placeholders")), Vec::new()),
        Some(Value::Object(ph_obj)) => {
            let mut all_vars: BTreeSet<String> = BTreeSet::new();
            for key in ["required", "stock", "base", "live"] {
                for v in clean_str_vec(ph_obj.get(key)) {
                    all_vars.insert(v);
                }
            }
            let missing = clean_str_vec(ph_obj.get("missing"));
            (all_vars.into_iter().collect(), missing)
        }
        _ => (Vec::new(), Vec::new()),
    };

    let missing_vars = if obj.get("missing_vars").is_some() {
        clean_str_vec(obj.get("missing_vars"))
    } else {
        missing_from_nested
    };

    Ok(PatcherDiffDoc {
        agent,
        id,
        title,
        status,
        stock,
        base,
        live,
        unified_diff,
        placeholders,
        missing_vars,
    })
}

/// Parse the JSON stdout of `agent-patcher prompts <agent> audit --json`.
pub fn parse_audit_json(stdout: &str, fallback_agent: &str) -> Result<PatcherAuditDoc, String> {
    let val: Value = serde_json::from_str(stdout.trim())
        .map_err(|e| format!("invalid JSON from agent-patcher prompts audit: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "expected JSON object from agent-patcher prompts audit".to_string())?;
    let stats_obj = obj.get("stats").and_then(Value::as_object);

    let agent = json_str_clean(obj, &["agent"])
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_agent.to_string());
    let ok = json_bool_any(obj, &["ok", "healthy"]).unwrap_or(false);
    let bytes_live = json_u64_any(obj, &["bytes_live", "live_bytes"])
        .or_else(|| stats_obj.and_then(|s| json_u64_any(s, &["live_bytes", "bytes_live"])))
        .unwrap_or(0);
    let byte_cap = json_u64_any(obj, &["byte_cap", "bytes_cap", "max_file_bytes"])
        .or_else(|| stats_obj.and_then(|s| json_u64_any(s, &["max_file_bytes", "byte_cap"])))
        .unwrap_or(0);
    let over_cap = json_bool_any(obj, &["over_cap", "over_byte_cap"])
        .or_else(|| stats_obj.and_then(|s| json_bool_any(s, &["over_byte_cap", "over_cap"])))
        .unwrap_or(false);
    let poison_count = json_u64_any(obj, &["poison_count"]).unwrap_or(0);

    let mut issues = Vec::new();
    if let Some(arr) = obj.get("issues").and_then(Value::as_array) {
        for item in arr {
            let Some(io) = item.as_object() else {
                continue;
            };
            let severity = json_str_clean(io, &["severity"])
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "warning".to_string());
            let code = json_str_clean(io, &["code", "type"])
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "audit".to_string());
            let block_id = json_str_clean(io, &["block_id", "id"])
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let message = io
                .get("message")
                .and_then(Value::as_str)
                .map(|s| sanitize::mask_secrets(&clean_line(s)).trim().to_string())
                .unwrap_or_default();
            issues.push(PatcherAuditIssue {
                severity,
                code,
                block_id,
                message,
            });
        }
    } else {
        // Legacy audit JSON without structured `issues` array: synthesize from flat fields.
        if let Some(arr) = obj.get("syntax_errors").and_then(Value::as_array) {
            for item in arr {
                let Some(so) = item.as_object() else {
                    continue;
                };
                let block_id = json_str_clean(so, &["id", "block_id"])
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                for msg in clean_str_vec(so.get("issues")) {
                    issues.push(PatcherAuditIssue {
                        severity: "error".to_string(),
                        code: "syntax".to_string(),
                        block_id: block_id.clone(),
                        message: sanitize::mask_secrets(&msg),
                    });
                }
            }
        }
        if let Some(arr) = obj.get("warnings").and_then(Value::as_array) {
            for w in arr.iter().filter_map(Value::as_str) {
                let msg = sanitize::mask_secrets(&clean_line(w)).trim().to_string();
                if !msg.is_empty() {
                    issues.push(PatcherAuditIssue {
                        severity: "warning".to_string(),
                        code: "warning".to_string(),
                        block_id: None,
                        message: msg,
                    });
                }
            }
        }
    }

    Ok(PatcherAuditDoc {
        agent,
        ok,
        bytes_live,
        byte_cap,
        over_cap,
        poison_count,
        issues,
    })
}

/// Parse the JSON stdout of `agent-patcher prompts <agent> snapshots --json`.
/// Accepts either a top-level array `[...]` or an object `{"agent": ..., "snapshots": [...]}`.
pub fn parse_snapshots_json(
    stdout: &str,
    fallback_agent: &str,
) -> Result<PatcherSnapshotsDoc, String> {
    let val: Value = serde_json::from_str(stdout.trim())
        .map_err(|e| format!("invalid JSON from agent-patcher prompts snapshots: {e}"))?;

    let (agent, arr) = if let Some(arr) = val.as_array() {
        (fallback_agent.to_string(), arr)
    } else if let Some(obj) = val.as_object() {
        let agent = json_str_clean(obj, &["agent"])
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback_agent.to_string());
        let arr = obj
            .get("snapshots")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                "expected 'snapshots' array from agent-patcher prompts snapshots".to_string()
            })?;
        (agent, arr)
    } else {
        return Err("expected JSON array or object from agent-patcher prompts snapshots".into());
    };

    let mut snapshots = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let id = json_str_clean(obj, &["id"])
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        let created_at = json_str_clean(obj, &["created_at"])
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let note = json_str_clean(obj, &["note", "label"])
            .map(|s| sanitize::mask_secrets(&s).trim().to_string())
            .unwrap_or_default();
        let bytes = json_u64_any(obj, &["bytes", "size_bytes", "live_bytes"])
            .or_else(|| {
                obj.get("stats")
                    .and_then(Value::as_object)
                    .and_then(|s| json_u64_any(s, &["live_bytes", "bytes_live", "bytes"]))
            })
            .unwrap_or(0);

        snapshots.push(PatcherSnapshotRow {
            id,
            created_at,
            note,
            bytes,
        });
    }

    Ok(PatcherSnapshotsDoc { agent, snapshots })
}

/// Normalize a raw benchmark record (from `history.jsonl` or `agent-patcher bench --json`)
/// into a canonical [`PerfBenchRun`].
pub fn normalize_bench_run(val: &Value) -> Option<PerfBenchRun> {
    let obj = val.as_object()?;

    let ts_ms = obj.get("ts_ms").and_then(Value::as_u64).unwrap_or(0);
    let iso_time = json_str_clean(obj, &["iso_time"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let git_sha = json_str_clean(obj, &["git_sha"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let label = json_str_clean(obj, &["label"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let source = json_str_clean(obj, &["source"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "agent-patcher".to_string());
    let id = json_str_clean(obj, &["id"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if ts_ms > 0 {
                format!("{ts_ms}-{git_sha}")
            } else if !iso_time.is_empty() {
                format!("{iso_time}-{git_sha}")
            } else {
                git_sha.clone()
            }
        });

    let mut cases: Vec<PerfBenchCase> = Vec::new();
    let mut case_means: Vec<(bool, f64)> = Vec::new();

    if let Some(arr) = obj.get("cases").and_then(Value::as_array) {
        for item in arr {
            let Some(co) = item.as_object() else {
                continue;
            };
            let name = json_str_clean(co, &["name"])
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let p50 = finite_nonneg_f64(co.get("p50_ms")).unwrap_or(0.0);
            let p95 = finite_nonneg_f64(co.get("p95_ms")).unwrap_or(p50);
            let min = finite_nonneg_f64(co.get("min_ms")).unwrap_or(p50);
            let mean = finite_nonneg_f64(co.get("mean_ms")).unwrap_or(p50);
            let ok = co.get("ok").and_then(Value::as_bool).unwrap_or(true);
            case_means.push((ok, mean));
            cases.push(PerfBenchCase {
                name,
                p50_ms: round2(p50),
                p95_ms: round2(p95),
                min_ms: round2(min),
                ok,
            });
        }
    } else if let Some(metrics) = obj.get("metrics").and_then(Value::as_object) {
        let mut ordered_keys: Vec<&str> = Vec::with_capacity(metrics.len());
        for &canonical in CANONICAL_BENCH_METRICS {
            if metrics.contains_key(canonical) {
                ordered_keys.push(canonical);
            }
        }
        let mut extra_keys: Vec<&str> = metrics
            .keys()
            .map(String::as_str)
            .filter(|k| !CANONICAL_BENCH_METRICS.contains(k))
            .collect();
        extra_keys.sort_unstable();
        ordered_keys.extend(extra_keys);

        for raw_name in ordered_keys {
            let Some(mo) = metrics.get(raw_name).and_then(Value::as_object) else {
                continue;
            };
            let name = clean_line(raw_name).trim().to_string();
            if name.is_empty() {
                continue;
            }
            let p50 = finite_nonneg_f64(mo.get("p50_ms"))
                .or_else(|| finite_nonneg_f64(mo.get("mean_ms")))
                .unwrap_or(0.0);
            let p95 = finite_nonneg_f64(mo.get("p95_ms")).unwrap_or(p50);
            let min = finite_nonneg_f64(mo.get("min_ms")).unwrap_or(p50);
            let mean = finite_nonneg_f64(mo.get("mean_ms")).unwrap_or(p50);
            let ok = mo.get("ok").and_then(Value::as_bool).unwrap_or(true);
            case_means.push((ok, mean));
            cases.push(PerfBenchCase {
                name,
                p50_ms: round2(p50),
                p95_ms: round2(p95),
                min_ms: round2(min),
                ok,
            });
        }
    }

    // Require at least a timestamp, iso_time, or benchmark cases to treat a line as a valid run.
    if ts_ms == 0 && iso_time.is_empty() && cases.is_empty() {
        return None;
    }

    let use_ok_only = cases.iter().any(|c| c.ok);
    let agg_p50 = finite_nonneg_f64(obj.get("p50_ms")).unwrap_or_else(|| {
        let mut sum = 0.0;
        let mut count = 0usize;
        for c in &cases {
            if !use_ok_only || c.ok {
                sum += c.p50_ms;
                count += 1;
            }
        }
        if count > 0 {
            sum / count as f64
        } else {
            0.0
        }
    });
    let agg_p95 = finite_nonneg_f64(obj.get("p95_ms")).unwrap_or_else(|| {
        let mut sum = 0.0;
        let mut count = 0usize;
        for c in &cases {
            if !use_ok_only || c.ok {
                sum += c.p95_ms;
                count += 1;
            }
        }
        if count > 0 {
            sum / count as f64
        } else {
            agg_p50
        }
    });
    let agg_mean = finite_nonneg_f64(obj.get("mean_ms")).unwrap_or_else(|| {
        let mut sum = 0.0;
        let mut count = 0usize;
        for &(ok, mean) in &case_means {
            if !use_ok_only || ok {
                sum += mean;
                count += 1;
            }
        }
        if count > 0 {
            sum / count as f64
        } else {
            agg_p50
        }
    });

    Some(PerfBenchRun {
        id,
        ts_ms,
        iso_time,
        git_sha,
        label,
        source,
        p50_ms: round2(agg_p50),
        p95_ms: round2(agg_p95),
        mean_ms: round2(agg_mean),
        cases,
    })
}

/// Parse the JSON stdout of `agent-patcher bench --json` (either `{"run": {...}}` or a flat run).
pub fn parse_bench_run_json(stdout: &str) -> Result<PerfBenchRun, String> {
    let val: Value = serde_json::from_str(stdout.trim())
        .map_err(|e| format!("invalid JSON from agent-patcher bench: {e}"))?;
    let target = val.get("run").unwrap_or(&val);
    normalize_bench_run(target)
        .ok_or_else(|| "missing or malformed benchmark run in agent-patcher bench JSON".to_string())
}

fn bench_history_path() -> PathBuf {
    let base = std::env::var_os("AGENT_PATCHER_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| paths::home().join(".agent-patcher"));
    base.join("benchmarks").join("history.jsonl")
}

/// Read and normalize benchmark history from an explicit `history.jsonl` path safely.
/// Rejects symlinks, bounds file/line sizes, and skips blank or corrupt JSON lines.
fn read_bench_history_from(path: &Path, limit: usize) -> PerfBenchDoc {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return PerfBenchDoc {
            history: Vec::new(),
            latest: None,
            baseline: None,
        };
    };
    if !meta.file_type().is_file() {
        return PerfBenchDoc {
            history: Vec::new(),
            latest: None,
            baseline: None,
        };
    }

    let Ok(file) = File::open(path) else {
        return PerfBenchDoc {
            history: Vec::new(),
            latest: None,
            baseline: None,
        };
    };

    let mut reader = BufReader::new(file.take(MAX_BENCH_FILE_BYTES));
    let mut all_runs: Vec<PerfBenchRun> = Vec::new();
    let mut buf = Vec::new();

    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                if buf.len() > MAX_BENCH_LINE_BYTES {
                    continue;
                }
                let Ok(line) = std::str::from_utf8(&buf) else {
                    continue;
                };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
                    if let Some(run) = normalize_bench_run(&val) {
                        all_runs.push(run);
                    }
                }
            }
            Err(_) => break,
        }
    }

    let baseline = all_runs.first().cloned();
    let latest = all_runs.last().cloned();
    let cap = limit.min(MAX_BENCH_HISTORY_LIMIT);
    let history = if cap == 0 {
        Vec::new()
    } else if all_runs.len() > cap {
        all_runs[all_runs.len() - cap..].to_vec()
    } else {
        all_runs
    };

    PerfBenchDoc {
        history,
        latest,
        baseline,
    }
}

/// Read over-time benchmark history from `~/.agent-patcher/benchmarks/history.jsonl`
/// (honoring `$AGENT_PATCHER_HOME` when set).
pub fn read_bench_history(limit: usize) -> PerfBenchDoc {
    read_bench_history_from(&bench_history_path(), limit)
}

fn merge_summary(
    agent: &str,
    patch_state: Option<&PatchState>,
    prompt_summary: Option<PatcherAgentSummary>,
) -> Option<PatcherAgentSummary> {
    if patch_state.is_none() && prompt_summary.is_none() {
        return None;
    }
    let mut summary = prompt_summary.unwrap_or_else(|| PatcherAgentSummary {
        agent: agent.to_string(),
        state: "unknown".to_string(),
        detail: String::new(),
        drift: None,
        blocks_total: None,
        blocks_active: None,
        blocks_suppressed: None,
        blocks_edited: None,
        tokens_live: None,
        tokens_stock: None,
        tokens_saved: None,
        saved_pct: None,
        bytes_live: None,
        bytes_cap: None,
        cap_ok: None,
    });
    summary.agent = agent.to_string();
    // `agent-patcher status` is ALWAYS authoritative for `state` (`stock` vs `patched`),
    // `detail`, and `drift`; `prompts <agent> status` only supplies prompt-block metrics.
    if let Some(st) = patch_state {
        let auth_state = clean_line(&st.state).trim().to_ascii_lowercase();
        let state = if auth_state.is_empty() {
            st.state.clone()
        } else {
            auth_state
        };
        let detail = clean_line(&st.detail);
        summary.drift = st
            .drift
            .clone()
            .or_else(|| patcher::drift_of(&state, &detail));
        summary.state = state;
        summary.detail = detail;
    } else {
        // Without authoritative `agent-patcher status`, never claim patched/stock from prompt metrics.
        summary.state = "unknown".to_string();
    }
    Some(summary)
}

fn is_python_script(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("py"))
}

fn resolve_candidate_file(bin: &Path) -> Option<PathBuf> {
    if let Some(resolved) = paths::resolve_file(bin) {
        return Some(resolved);
    }
    #[cfg(windows)]
    {
        if bin.is_file() && is_python_script(bin) {
            return Some(bin.to_path_buf());
        }
        let py = bin.with_extension("py");
        if py.is_file() {
            return Some(py);
        }
    }
    None
}

#[cfg(windows)]
fn locate_windows_fallback() -> Option<PathBuf> {
    let base = paths::home()
        .join(".local")
        .join("bin")
        .join("agent-patcher");
    resolve_candidate_file(&base)
}

#[cfg(not(windows))]
fn locate_windows_fallback() -> Option<PathBuf> {
    None
}

fn resolve_command_prefix(bin: &Path) -> Option<(PathBuf, Vec<String>)> {
    let resolved = resolve_candidate_file(bin)?;
    let bin_str = resolved.to_string_lossy().into_owned();
    if cfg!(windows) && is_python_script(&resolved) {
        let python = paths::which("python")
            .or_else(|| paths::which("python3"))
            .or_else(|| paths::which("py"))?;
        return Some((
            resolved,
            vec![python.to_string_lossy().into_owned(), bin_str],
        ));
    }

    Some((resolved, vec![bin_str]))
}

/// Locate a usable `agent-patcher` executable (or `.cmd`/`.bat`/`.py` script on Windows).
/// Returns `None` when not installed or when the configured path does not exist, so callers fail
/// gracefully with `installed: false` without spawning failing subprocesses.
fn locate_patcher_cmd() -> Option<(PathBuf, Vec<String>)> {
    let candidate = patcher::locate().or_else(locate_windows_fallback)?;
    resolve_command_prefix(&candidate)
}

fn patcher_argv(prefix: &[String], extra: &[&str]) -> Vec<String> {
    let mut argv = Vec::with_capacity(prefix.len() + extra.len());
    argv.extend(prefix.iter().cloned());
    argv.extend(extra.iter().map(|s| (*s).to_string()));
    argv
}

fn parse_status_clean(stdout: &str, known: &[&str]) -> BTreeMap<String, PatchState> {
    patcher::parse_status(&strip_ansi(stdout), known)
}

fn format_proc_error(cmd_desc: &str, out: &proc::Output, timeout: Duration) -> String {
    if out.timed_out {
        return format!("{cmd_desc} timed out after {}s", timeout.as_secs());
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let detail_src = if !stderr.trim().is_empty() {
        stderr.as_ref()
    } else {
        ""
    };
    let detail = if !detail_src.is_empty() {
        sanitize::mask_trunc(detail_src, 200)
    } else {
        sanitize::mask_trunc(&out.stdout_text(), 200)
    };
    if detail.is_empty() {
        format!("{cmd_desc} exited {:?}", out.code)
    } else {
        format!("{cmd_desc} exited {:?}: {detail}", out.code)
    }
}

fn drain_capped<R: Read + Send + 'static>(mut r: R, cap: usize) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut kept = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if kept.len() < cap {
                        let take = n.min(cap - kept.len());
                        kept.extend_from_slice(&buf[..take]);
                    }
                }
            }
        }
        kept
    })
}

/// Run a child process through [`proc::command`]/[`proc::spawn`] (preserving Unix process-group
/// and Windows Job Object containment + hard timeout reaping) with a caller-specified stdout
/// capture cap for large JSON payloads such as 3-way prompt diffs or full block inventories.
fn run_proc_capped(
    argv: &[String],
    timeout: Duration,
    stdout_cap: usize,
) -> std::io::Result<proc::Output> {
    if stdout_cap <= proc::MAX_CAPTURE {
        return proc::run(argv, timeout);
    }
    let started = Instant::now();
    let mut child = proc::spawn(
        proc::command(argv)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
    let pid = child.id();
    let out_h = drain_capped(child.stdout.take().expect("piped"), stdout_cap);
    let err_h = drain_capped(child.stderr.take().expect("piped"), proc::MAX_CAPTURE);
    let mut timed_out = false;
    let status = loop {
        match child.try_wait()? {
            Some(s) => break s,
            None if started.elapsed() >= timeout => {
                timed_out = true;
                proc::kill_group(pid);
                break child.wait()?;
            }
            None => thread::sleep(Duration::from_millis(10)),
        }
    };
    proc::kill_group(pid);
    Ok(proc::Output {
        code: status.code(),
        signal: proc::exit_signal(&status),
        stdout: out_h.join().unwrap_or_default(),
        stderr: err_h.join().unwrap_or_default(),
        timed_out,
        elapsed: started.elapsed(),
    })
}

enum CmdOutcome<T> {
    Ok(T),
    NotFound,
    Err(String),
}

/// Try running `argv_json` first and parse via `parse_json`; if `--json` is unsupported
/// (non-zero non-timeout exit or non-JSON stdout), automatically fall back to `argv_text`
/// and `parse_text`.
fn run_with_json_fallback<T, FJ, FT>(
    argv_json: &[String],
    argv_text: &[String],
    cmd_desc: &str,
    timeout: Duration,
    stdout_cap: usize,
    parse_json: FJ,
    parse_text: FT,
) -> CmdOutcome<T>
where
    FJ: Fn(&str) -> Option<T>,
    FT: Fn(&str) -> Option<T>,
{
    match run_proc_capped(argv_json, timeout, stdout_cap) {
        Ok(out) if out.success() => {
            let stdout = out.stdout_text();
            if let Some(parsed) = parse_json(&stdout) {
                return CmdOutcome::Ok(parsed);
            }
            if let Some(parsed) = parse_text(&stdout) {
                return CmdOutcome::Ok(parsed);
            }
        }
        Ok(out) if out.timed_out => {
            return CmdOutcome::Err(format_proc_error(cmd_desc, &out, timeout));
        }
        Ok(_) => {
            // Non-zero exit from `--json` (e.g. legacy CLI rejected unknown flag): fall back below.
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return CmdOutcome::NotFound;
        }
        Err(e) => {
            return CmdOutcome::Err(sanitize::mask_trunc(&e.to_string(), 200));
        }
    }

    match run_proc_capped(argv_text, timeout, stdout_cap) {
        Ok(out) if out.success() => {
            let stdout = out.stdout_text();
            if let Some(parsed) = parse_text(&stdout).or_else(|| parse_json(&stdout)) {
                CmdOutcome::Ok(parsed)
            } else {
                CmdOutcome::Err(format!("{cmd_desc} returned unparseable output"))
            }
        }
        Ok(out) => CmdOutcome::Err(format_proc_error(cmd_desc, &out, timeout)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => CmdOutcome::NotFound,
        Err(e) => CmdOutcome::Err(sanitize::mask_trunc(&e.to_string(), 200)),
    }
}

fn validate_agent(agent: &str) -> Result<(), String> {
    if PATCHER_AGENTS.contains(&agent) {
        Ok(())
    } else {
        Err(format!(
            "unsupported agent '{}'; expected one of: {}",
            sanitize::clean_trunc(agent, 64),
            PATCHER_AGENTS.join(", ")
        ))
    }
}

fn validate_action(action: &str) -> Result<(), String> {
    if ALLOWED_ACTIONS.contains(&action) {
        Ok(())
    } else {
        Err(format!(
            "unsupported action '{}'; expected one of: {}",
            sanitize::clean_trunc(action, 64),
            ALLOWED_ACTIONS.join(", ")
        ))
    }
}

fn validate_macro_name(macro_name: &str) -> Result<(), String> {
    if ALLOWED_MACROS.contains(&macro_name) {
        Ok(())
    } else {
        Err(format!(
            "unsupported macro '{}'; expected one of: {}",
            sanitize::clean_trunc(macro_name, 64),
            ALLOWED_MACROS.join(", ")
        ))
    }
}

fn validate_diff_base(base: Option<&str>) -> Result<&'static str, String> {
    match base {
        None | Some("") | Some("pristine") => Ok("pristine"),
        Some("lobotomized") => Ok("lobotomized"),
        Some(other) => Err(format!(
            "unsupported diff base '{}'; expected one of: {}",
            sanitize::clean_trunc(other, 64),
            ALLOWED_DIFF_BASES.join(", ")
        )),
    }
}

fn validate_target(target: &str) -> Result<(), String> {
    if target.is_empty() || target.trim().is_empty() {
        return Err("target must be non-empty".to_string());
    }
    if target.trim() != target {
        return Err("target must not have leading or trailing whitespace".to_string());
    }
    if target.len() > MAX_TARGET_LEN {
        return Err(format!(
            "target exceeds maximum length of {MAX_TARGET_LEN} chars"
        ));
    }
    if target.starts_with('-') || target.starts_with('/') {
        return Err("target must not start with '-' or '/'".to_string());
    }
    if target.contains("..") {
        return Err("target must not contain '..'".to_string());
    }
    if !target
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
    {
        return Err("target contains disallowed characters".to_string());
    }
    Ok(())
}

/// Strictly validate a snapshot identifier as a single safe path segment (no `/`, `\`, `..`,
/// leading `-`, or leading `.`).
fn validate_snapshot_id(snap_id: &str) -> Result<(), String> {
    if snap_id.is_empty() || snap_id.trim().is_empty() {
        return Err("snapshot id must be non-empty".to_string());
    }
    if snap_id.trim() != snap_id {
        return Err("snapshot id must not have leading or trailing whitespace".to_string());
    }
    if snap_id.len() > MAX_TARGET_LEN {
        return Err(format!(
            "snapshot id exceeds maximum length of {MAX_TARGET_LEN} chars"
        ));
    }
    if snap_id.starts_with('-') || snap_id.starts_with('.') {
        return Err("snapshot id must not start with '-' or '.'".to_string());
    }
    if snap_id.contains("..") {
        return Err("snapshot id must not contain '..'".to_string());
    }
    if !snap_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("snapshot id contains disallowed characters".to_string());
    }
    Ok(())
}

/// Strictly validate a benchmark label (`[A-Za-z0-9._-]{1,40}`, no leading `-`, no `..`).
fn validate_bench_label(label: &str) -> Result<(), String> {
    if label.is_empty() || label.trim().is_empty() {
        return Err("benchmark label must be non-empty".to_string());
    }
    if label.trim() != label {
        return Err("benchmark label must not have leading or trailing whitespace".to_string());
    }
    if label.len() > MAX_BENCH_LABEL_LEN {
        return Err(format!(
            "benchmark label exceeds maximum length of {MAX_BENCH_LABEL_LEN} chars"
        ));
    }
    if label.starts_with('-') {
        return Err("benchmark label must not start with '-'".to_string());
    }
    if label.contains("..") {
        return Err("benchmark label must not contain '..'".to_string());
    }
    if !label
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("benchmark label contains disallowed characters".to_string());
    }
    Ok(())
}

/// Read an overview of all `agent-patcher` agents by executing `agent-patcher status --json`
/// and each `agent-patcher prompts <agent> status --json` in parallel threads with tight 4s
/// timeouts, automatically falling back to legacy text output if `--json` is unsupported.
pub fn read_overview() -> PatcherOverviewDoc {
    let Some((bin, cmd_prefix)) = locate_patcher_cmd() else {
        return PatcherOverviewDoc {
            installed: false,
            binary: None,
            error: Some("agent-patcher not found".to_string()),
            agents: Vec::new(),
        };
    };
    let bin_str = bin.to_string_lossy().into_owned();

    let status_json_argv = patcher_argv(&cmd_prefix, &["status", "--json"]);
    let status_text_argv = patcher_argv(&cmd_prefix, &["status"]);
    let status_handle = thread::spawn(move || {
        run_with_json_fallback(
            &status_json_argv,
            &status_text_argv,
            "agent-patcher status",
            OVERVIEW_TIMEOUT,
            proc::MAX_CAPTURE,
            |s| parse_status_json(s, PATCHER_AGENTS),
            |s| Some(parse_status_clean(s, PATCHER_AGENTS)),
        )
    });

    let prompt_handles: Vec<(
        &'static str,
        thread::JoinHandle<CmdOutcome<PatcherAgentSummary>>,
    )> = PATCHER_AGENTS
        .iter()
        .map(|&agent| {
            let argv_json = patcher_argv(&cmd_prefix, &["prompts", agent, "status", "--json"]);
            let argv_text = patcher_argv(&cmd_prefix, &["prompts", agent, "status"]);
            let desc = format!("agent-patcher prompts {agent} status");
            let h = thread::spawn(move || {
                run_with_json_fallback(
                    &argv_json,
                    &argv_text,
                    &desc,
                    OVERVIEW_TIMEOUT,
                    proc::MAX_CAPTURE,
                    parse_prompt_status_json,
                    parse_first_prompt_status,
                )
            });
            (agent, h)
        })
        .collect();

    let mut status_map: BTreeMap<String, PatchState> = BTreeMap::new();
    let mut error: Option<String> = None;

    match status_handle.join() {
        Ok(CmdOutcome::Ok(map)) => {
            status_map = map;
        }
        Ok(CmdOutcome::NotFound) => {
            for (_, handle) in prompt_handles {
                let _ = handle.join();
            }
            return PatcherOverviewDoc {
                installed: false,
                binary: None,
                error: Some("agent-patcher not found".to_string()),
                agents: Vec::new(),
            };
        }
        Ok(CmdOutcome::Err(e)) => {
            error = Some(e);
        }
        Err(_) => {
            error = Some("agent-patcher status worker panicked".to_string());
        }
    }

    let mut prompt_map: BTreeMap<String, PatcherAgentSummary> = BTreeMap::new();
    for (agent, handle) in prompt_handles {
        if let Ok(CmdOutcome::Ok(ps)) = handle.join() {
            prompt_map.insert(agent.to_string(), ps);
        }
    }

    let mut agents = Vec::with_capacity(PATCHER_AGENTS.len());
    for &agent in PATCHER_AGENTS {
        if let Some(summary) = merge_summary(agent, status_map.get(agent), prompt_map.remove(agent))
        {
            agents.push(summary);
        }
    }

    PatcherOverviewDoc {
        installed: true,
        binary: Some(bin_str),
        error,
        agents,
    }
}

/// Read the prompt-workbench summary and block inventory for a single allowlisted `agent`,
/// preferring `--json` output with automatic fallback to legacy text parsers.
pub fn read_prompts(agent: &str) -> Result<PatcherPromptsDoc, String> {
    validate_agent(agent)?;

    let Some((_bin, cmd_prefix)) = locate_patcher_cmd() else {
        return Ok(PatcherPromptsDoc {
            agent: agent.to_string(),
            summary: None,
            blocks: Vec::new(),
            error: Some("agent-patcher not found".to_string()),
        });
    };

    let agent_owned = agent.to_string();
    let status_json_argv = patcher_argv(&cmd_prefix, &["status", "--json"]);
    let status_text_argv = patcher_argv(&cmd_prefix, &["status"]);
    let h_overall = thread::spawn(move || {
        let known = [agent_owned.as_str()];
        run_with_json_fallback(
            &status_json_argv,
            &status_text_argv,
            "agent-patcher status",
            OVERVIEW_TIMEOUT,
            proc::MAX_CAPTURE,
            |s| parse_status_json(s, &known).map(|mut m| m.remove(&agent_owned)),
            |s| Some(parse_status_clean(s, &known).remove(&agent_owned)),
        )
    });

    let pstatus_json_argv = patcher_argv(&cmd_prefix, &["prompts", agent, "status", "--json"]);
    let pstatus_text_argv = patcher_argv(&cmd_prefix, &["prompts", agent, "status"]);
    let pstatus_desc = format!("agent-patcher prompts {agent} status");
    let h_pstatus = thread::spawn(move || {
        run_with_json_fallback(
            &pstatus_json_argv,
            &pstatus_text_argv,
            &pstatus_desc,
            PROMPTS_TIMEOUT,
            proc::MAX_CAPTURE,
            parse_prompt_status_json,
            parse_first_prompt_status,
        )
    });

    let plist_json_argv = patcher_argv(&cmd_prefix, &["prompts", agent, "list", "--json"]);
    let plist_text_argv = patcher_argv(&cmd_prefix, &["prompts", agent, "list"]);
    let plist_desc = format!("agent-patcher prompts {agent} list");
    let h_plist = thread::spawn(move || {
        run_with_json_fallback(
            &plist_json_argv,
            &plist_text_argv,
            &plist_desc,
            PROMPTS_TIMEOUT,
            LARGE_JSON_CAPTURE,
            parse_prompt_list_json,
            |s| Some(parse_prompt_list(s)),
        )
    });

    let patch_state = match h_overall.join() {
        Ok(CmdOutcome::Ok(st)) => st,
        _ => None,
    };

    let mut errors: Vec<String> = Vec::new();

    let prompt_summary = match h_pstatus.join() {
        Ok(CmdOutcome::Ok(ps)) => Some(ps),
        Ok(CmdOutcome::NotFound) => {
            errors.push("agent-patcher not found".to_string());
            None
        }
        Ok(CmdOutcome::Err(e)) => {
            errors.push(e);
            None
        }
        Err(_) => {
            errors.push("prompts status worker panicked".to_string());
            None
        }
    };

    let blocks = match h_plist.join() {
        Ok(CmdOutcome::Ok(blks)) => blks,
        Ok(CmdOutcome::NotFound) => {
            errors.push("agent-patcher not found".to_string());
            Vec::new()
        }
        Ok(CmdOutcome::Err(e)) => {
            errors.push(e);
            Vec::new()
        }
        Err(_) => {
            errors.push("prompts list worker panicked".to_string());
            Vec::new()
        }
    };

    let summary = merge_summary(agent, patch_state.as_ref(), prompt_summary);
    let error = (!errors.is_empty()).then(|| errors.join("; "));

    Ok(PatcherPromptsDoc {
        agent: agent.to_string(),
        summary,
        blocks,
        error,
    })
}

/// Read a 3-way prompt diff (`stock`, `base`, `live`, `unified_diff`, and placeholder tracking)
/// for a single allowlisted `agent` and validated `target` block.
pub fn read_diff(agent: &str, target: &str, base: Option<&str>) -> Result<PatcherDiffDoc, String> {
    validate_agent(agent)?;
    validate_target(target)?;
    let validated_base = validate_diff_base(base)?;

    let (_bin, cmd_prefix) =
        locate_patcher_cmd().ok_or_else(|| "agent-patcher not found".to_string())?;
    let mut argv = patcher_argv(&cmd_prefix, &["prompts", agent, "diff", target, "--json"]);
    if validated_base == "lobotomized" {
        argv.push("--lobotomized".to_string());
    }

    let cmd_desc = format!("agent-patcher prompts {agent} diff");
    let out = run_proc_capped(&argv, DIFF_TIMEOUT, LARGE_JSON_CAPTURE).map_err(|e| {
        format!(
            "failed to run {cmd_desc}: {}",
            sanitize::mask_trunc(&e.to_string(), 200)
        )
    })?;

    if !out.success() {
        return Err(format_proc_error(&cmd_desc, &out, DIFF_TIMEOUT));
    }

    parse_diff_json(&out.stdout_text(), agent, target)
}

/// Read the prompt-workbench audit report (`ok`, byte-cap status, poison score, structured issues)
/// for a single allowlisted `agent`.
///
/// Note: `agent-patcher prompts <agent> audit --json` exits with status `1` when the audit
/// reports warnings/errors while still emitting the complete JSON document on stdout.
pub fn read_audit(agent: &str) -> Result<PatcherAuditDoc, String> {
    validate_agent(agent)?;

    let (_bin, cmd_prefix) =
        locate_patcher_cmd().ok_or_else(|| "agent-patcher not found".to_string())?;
    let argv = patcher_argv(&cmd_prefix, &["prompts", agent, "audit", "--json"]);

    let cmd_desc = format!("agent-patcher prompts {agent} audit");
    let out = run_proc_capped(&argv, AUDIT_TIMEOUT, LARGE_JSON_CAPTURE).map_err(|e| {
        format!(
            "failed to run {cmd_desc}: {}",
            sanitize::mask_trunc(&e.to_string(), 200)
        )
    })?;

    if out.timed_out {
        return Err(format_proc_error(&cmd_desc, &out, AUDIT_TIMEOUT));
    }

    if matches!(out.code, Some(0) | Some(1)) {
        if let Ok(doc) = parse_audit_json(&out.stdout_text(), agent) {
            return Ok(doc);
        }
    }

    Err(format_proc_error(&cmd_desc, &out, AUDIT_TIMEOUT))
}

/// List available time-machine snapshots for a single allowlisted `agent`.
pub fn read_snapshots(agent: &str) -> Result<PatcherSnapshotsDoc, String> {
    validate_agent(agent)?;

    let (_bin, cmd_prefix) =
        locate_patcher_cmd().ok_or_else(|| "agent-patcher not found".to_string())?;
    let argv = patcher_argv(&cmd_prefix, &["prompts", agent, "snapshots", "--json"]);

    let cmd_desc = format!("agent-patcher prompts {agent} snapshots");
    let out = proc::run(&argv, SNAPSHOTS_TIMEOUT).map_err(|e| {
        format!(
            "failed to run {cmd_desc}: {}",
            sanitize::mask_trunc(&e.to_string(), 200)
        )
    })?;

    if !out.success() {
        return Err(format_proc_error(&cmd_desc, &out, SNAPSHOTS_TIMEOUT));
    }

    parse_snapshots_json(&out.stdout_text(), agent)
}

/// Execute `agent-patcher bench --runs <N> [--label <lbl>] --json`, clamping `runs` to `1..=5`
/// and strictly validating `label` against `[A-Za-z0-9._-]{1,40}` (no leading `-`, no `..`).
pub fn run_bench(runs: u8, label: Option<&str>) -> Result<PerfBenchRun, String> {
    let clamped_runs = runs.clamp(1, 5);
    let validated_label = match label {
        Some(raw) if !raw.is_empty() => {
            validate_bench_label(raw)?;
            Some(raw)
        }
        _ => None,
    };

    let (_bin, cmd_prefix) =
        locate_patcher_cmd().ok_or_else(|| "agent-patcher not found".to_string())?;
    let runs_str = clamped_runs.to_string();
    let mut argv = patcher_argv(&cmd_prefix, &["bench", "--runs", &runs_str]);
    if let Some(lbl) = validated_label {
        argv.push("--label".to_string());
        argv.push(lbl.to_string());
    }
    argv.push("--json".to_string());

    let cmd_desc = "agent-patcher bench";
    let out = proc::run(&argv, BENCH_TIMEOUT).map_err(|e| {
        format!(
            "failed to run {cmd_desc}: {}",
            sanitize::mask_trunc(&e.to_string(), 200)
        )
    })?;

    if !out.success() {
        return Err(format_proc_error(cmd_desc, &out, BENCH_TIMEOUT));
    }

    parse_bench_run_json(&out.stdout_text())
}

/// Execute an allowlisted `agent-patcher prompts <agent> <action> [target]` command directly
/// without a shell, enforcing strict argument validation and bounded timeouts.
///
/// For `action = "macro"`, use [`run_action_ext`] to supply the allowlisted macro name.
pub fn run_action(agent: &str, action: &str, target: Option<&str>) -> Result<String, String> {
    run_action_ext(agent, action, target, None)
}

/// Execute an allowlisted `agent-patcher prompts <agent> ...` mutation directly without a shell:
/// - `toggle` | `suppress` | `enable`: requires validated `target`
/// - `apply` | `depatch`: forbids `target`
/// - `macro`: requires allowlisted `macro_name` (`strip-caps` | `strip-hedging` | `compact-whitespace`) and accepts optional validated `target`
/// - `snapshot`: forbids `target`, runs `prompts <agent> snapshot create`
/// - `restore`: requires validated snapshot id in `target`, runs `prompts <agent> snapshot restore <target>`
pub fn run_action_ext(
    agent: &str,
    action: &str,
    target: Option<&str>,
    macro_name: Option<&str>,
) -> Result<String, String> {
    validate_agent(agent)?;
    validate_action(action)?;

    if action != "macro" && macro_name.is_some_and(|m| !m.is_empty()) {
        return Err(format!("action '{action}' does not accept a macro"));
    }

    let (extra_args, timeout): (Vec<String>, Duration) = match action {
        "toggle" | "suppress" | "enable" => {
            let t = target.ok_or_else(|| format!("action '{action}' requires a target"))?;
            validate_target(t)?;
            (
                vec![
                    "prompts".to_string(),
                    agent.to_string(),
                    action.to_string(),
                    t.to_string(),
                ],
                MUTATE_BLOCK_TIMEOUT,
            )
        }
        "apply" | "depatch" => {
            if target.is_some_and(|t| !t.is_empty()) {
                return Err(format!("action '{action}' does not accept a target"));
            }
            (
                vec!["prompts".to_string(), agent.to_string(), action.to_string()],
                APPLY_DEPATCH_TIMEOUT,
            )
        }
        "macro" => {
            let m = macro_name
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "action 'macro' requires a macro name".to_string())?;
            validate_macro_name(m)?;
            let mut args = vec![
                "prompts".to_string(),
                agent.to_string(),
                "macro".to_string(),
                m.to_string(),
            ];
            if let Some(t) = target.filter(|s| !s.is_empty()) {
                validate_target(t)?;
                args.push(t.to_string());
            }
            (args, MACRO_TIMEOUT)
        }
        "snapshot" => {
            if target.is_some_and(|t| !t.is_empty()) {
                return Err("action 'snapshot' does not accept a target".to_string());
            }
            (
                vec![
                    "prompts".to_string(),
                    agent.to_string(),
                    "snapshot".to_string(),
                    "create".to_string(),
                ],
                MUTATE_BLOCK_TIMEOUT,
            )
        }
        "restore" => {
            let snap_id = target
                .ok_or_else(|| "action 'restore' requires a snapshot id target".to_string())?;
            validate_snapshot_id(snap_id)?;
            (
                vec![
                    "prompts".to_string(),
                    agent.to_string(),
                    "snapshot".to_string(),
                    "restore".to_string(),
                    snap_id.to_string(),
                ],
                APPLY_DEPATCH_TIMEOUT,
            )
        }
        _ => return Err(format!("unsupported action '{action}'")),
    };

    let (_bin, cmd_prefix) =
        locate_patcher_cmd().ok_or_else(|| "agent-patcher not found".to_string())?;
    let mut argv = Vec::with_capacity(cmd_prefix.len() + extra_args.len());
    argv.extend(cmd_prefix);
    argv.extend(extra_args);

    let cmd_desc = format!("agent-patcher prompts {agent} {action}");
    let out = proc::run(&argv, timeout).map_err(|e| {
        format!(
            "failed to run {cmd_desc}: {}",
            sanitize::mask_trunc(&e.to_string(), 200)
        )
    })?;

    if out.success() {
        Ok(clean_multiline(&out.stdout_text()).trim().to_string())
    } else {
        Err(format_proc_error(&cmd_desc, &out, timeout))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_STATUS_LINE: &str = "claude blocks=1415 (active=1162 suppressed=52 edited=201) tokens=363569/552454 saved=188885 (-34.2%) bytes=1427383/250000 [ok]";
    const CODEX_STATUS_LINE: &str = "codex blocks=5 (active=5 suppressed=0 edited=0) tokens=170/170 saved=0 (-0.0%) bytes=666/128000 [ok]";

    const REAL_LIST_SAMPLE: &str = "\
[x] 28952 tok (-74444)  API & Integration   skill-model-migration-guide :: Skill: Model migration guide
[ ]     0 tok (-24721)  Security & Safety   agent-prompt-security-monitor-for-autonomous-agent-actions-second-part :: Agent Prompt: Security monitor for autonomous agent actions (second part)
[e]  8474 tok (-1641)   Autonomous Agent    skill-auto-mode-setup :: Skill: Auto mode setup
[e] 11268 tok (-   0)  General Behavior    skill-doctor-slash-command :: Skill: /doctor slash command
[x] 17710 tok (- 678)  General Behavior    skill-design-sync-storybook-source-shape :: Skill: /design-sync Storybook source shape
[x]   532 tok (+  120)  Grok:explore        explore_00_preamble :: Preamble & Identity
[x]   452 tok (-   0)  Grok:general-purpo  general-purpose_00_preamble :: Preamble & Identity
[x]   731 tok (-   0)  AGY User Rules      02_max_plan_compute_routing_session_wee :: ⛔ Max-plan compute routing — session + weekly bars, not tokens (HARD, GLOBAL)
";

    const REAL_STATUS_SAMPLE: &str = "\
claude patched 2.1.330 tweakcc 2.1.330, statusline toolkit.py + money row
codex stock 0.167.2 cxstatusline 0.167.2
qwen patched footer footer wired
kimi patched footer footer wired
agy stock footer footer missing
grok patched footer footer wired
meter  DOWN (run: agent-patcher meter start)
balance  Abliteration invalid
";

    const REAL_STATUS_JSON_SAMPLE: &str = r#"{
      "agents": [
        {
          "agent": "claude",
          "state": "stock",
          "stock": true,
          "fingerprint": "2.1.331",
          "detail": "binary 2.1.331, tweakcc record 2.1.330, statusline toolkit.py + money row",
          "drift": true,
          "drift_reason": "binary 2.1.331 differs from tweakcc record 2.1.330",
          "binary_needs_patch": true,
          "footer_needs_patch": false
        },
        {
          "agent": "codex",
          "state": "stock",
          "stock": true,
          "fingerprint": "0.167.2",
          "detail": "cxstatusline 0.167.2, footer missing",
          "drift": true,
          "drift_reason": "footer missing"
        },
        {
          "agent": "qwen",
          "state": "patched",
          "stock": false,
          "fingerprint": "footer",
          "detail": "footer wired",
          "drift": false,
          "drift_reason": null
        },
        {
          "agent": "unknown_agent",
          "state": "patched",
          "detail": "ignored"
        }
      ],
      "drifted_agents": ["claude", "codex"]
    }"#;

    const REAL_PROMPT_STATUS_JSON_SAMPLE: &str = r#"{
      "agent": "claude",
      "blocks_total": 1415,
      "active": 1162,
      "suppressed": 52,
      "edited": 201,
      "tokens_live": 363569,
      "tokens_stock": 552454,
      "tokens_saved": 188885,
      "saved_pct": 34.2,
      "bytes_live": 1427383,
      "byte_cap": 250000,
      "over_cap": false,
      "audit_ok": true
    }"#;

    const REAL_PROMPT_LIST_JSON_SAMPLE: &str = r#"[
      {
        "id": "skill-model-migration-guide",
        "title": "Skill: Model migration guide",
        "category": "API & Integration",
        "status": "active",
        "tokens": 28952,
        "stock_tokens": 103396,
        "delta": -74444,
        "bytes": 113551,
        "path": "/Users/test/.tweakcc/my-prompts/skill-model-migration-guide.md"
      },
      {
        "id": "agent-prompt-security-monitor",
        "title": "Security monitor",
        "category": "Security & Safety",
        "status": "suppressed",
        "tokens": 0,
        "stock_tokens": 24721,
        "delta": -24721
      }
    ]"#;

    #[test]
    fn parses_real_claude_prompt_status_line() {
        let s = parse_prompt_status_line(CLAUDE_STATUS_LINE).expect("should parse claude line");
        assert_eq!(s.agent, "claude");
        assert_eq!(s.blocks_total, Some(1415));
        assert_eq!(s.blocks_active, Some(1162));
        assert_eq!(s.blocks_suppressed, Some(52));
        assert_eq!(s.blocks_edited, Some(201));
        assert_eq!(s.tokens_live, Some(363569));
        assert_eq!(s.tokens_stock, Some(552454));
        assert_eq!(s.tokens_saved, Some(188885));
        assert_eq!(s.saved_pct, Some(34.2));
        assert_eq!(s.bytes_live, Some(1427383));
        assert_eq!(s.bytes_cap, Some(250000));
        assert_eq!(s.cap_ok, Some(true));
    }

    #[test]
    fn parses_prompt_status_variants_and_whitespace() {
        let codex = parse_prompt_status_line(CODEX_STATUS_LINE).expect("codex line");
        assert_eq!(codex.saved_pct, Some(0.0));
        assert!(!codex.saved_pct.unwrap().is_sign_negative());
        assert_eq!(codex.cap_ok, Some(true));

        let warn = parse_prompt_status_line(
            "  agy   blocks=23 ( active=20 suppressed=2 edited=1 )  tokens=6080/6000  saved=-80 (+ 1.3%)  bytes=25000/24000  [OVER-CAP]  ",
        )
        .expect("warn line");
        assert_eq!(warn.agent, "agy");
        assert_eq!(warn.blocks_total, Some(23));
        assert_eq!(warn.blocks_active, Some(20));
        assert_eq!(warn.blocks_suppressed, Some(2));
        assert_eq!(warn.blocks_edited, Some(1));
        assert_eq!(warn.tokens_saved, Some(-80));
        assert_eq!(warn.saved_pct, Some(-1.3));
        assert_eq!(warn.cap_ok, Some(false));

        let over = parse_prompt_status_line(
            "\u{1b}[31mgrok\u{1b}[0m blocks=5 (active=5 suppressed=0 edited=0) tokens=1322/1322 saved=0 (-  0.0%) bytes=12000/10000 [over]",
        )
        .expect("over line");
        assert_eq!(over.agent, "grok");
        assert_eq!(over.cap_ok, Some(false));
        assert_eq!(over.saved_pct, Some(0.0));

        assert!(parse_prompt_status_line("").is_none());
        assert!(parse_prompt_status_line("error: unknown agent").is_none());
        assert!(parse_prompt_status_line("meter DOWN").is_none());
    }

    #[test]
    fn parses_status_and_prompt_json_fast_paths() {
        let status_map =
            parse_status_json(REAL_STATUS_JSON_SAMPLE, PATCHER_AGENTS).expect("status json");
        assert_eq!(status_map.len(), 3);
        assert_eq!(status_map["claude"].state, "stock");
        assert_eq!(
            status_map["claude"].drift.as_deref(),
            Some("binary 2.1.331 differs from tweakcc record 2.1.330")
        );
        assert_eq!(status_map["codex"].drift.as_deref(), Some("footer missing"));
        assert_eq!(status_map["qwen"].state, "patched");
        assert!(status_map["qwen"].drift.is_none());
        assert!(!status_map.contains_key("unknown_agent"));

        // Non-JSON returns None so caller falls back cleanly.
        assert!(parse_status_json(REAL_STATUS_SAMPLE, PATCHER_AGENTS).is_none());
        assert!(parse_status_json("{}", PATCHER_AGENTS).is_none());

        let ps =
            parse_prompt_status_json(REAL_PROMPT_STATUS_JSON_SAMPLE).expect("prompt status json");
        assert_eq!(ps.agent, "claude");
        assert_eq!(ps.blocks_total, Some(1415));
        assert_eq!(ps.blocks_active, Some(1162));
        assert_eq!(ps.blocks_suppressed, Some(52));
        assert_eq!(ps.blocks_edited, Some(201));
        assert_eq!(ps.tokens_live, Some(363569));
        assert_eq!(ps.tokens_stock, Some(552454));
        assert_eq!(ps.tokens_saved, Some(188885));
        assert_eq!(ps.saved_pct, Some(34.2));
        assert_eq!(ps.bytes_live, Some(1427383));
        assert_eq!(ps.bytes_cap, Some(250000));
        assert_eq!(ps.cap_ok, Some(true));
        assert!(parse_prompt_status_json(CLAUDE_STATUS_LINE).is_none());
        assert!(parse_prompt_status_json(r#"{"agent":"claude"}"#).is_none());

        // Over-cap JSON sets cap_ok=false
        let over_json = parse_prompt_status_json(
            r#"{"agent":"agy","total_blocks":10,"active_blocks":9,"live_bytes":30000,"max_file_bytes":24000,"over_byte_cap":true}"#,
        )
        .expect("alt prompt status json");
        assert_eq!(over_json.blocks_total, Some(10));
        assert_eq!(over_json.bytes_cap, Some(24000));
        assert_eq!(over_json.cap_ok, Some(false));

        let blocks =
            parse_prompt_list_json(REAL_PROMPT_LIST_JSON_SAMPLE).expect("prompt list json");
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].id, "skill-model-migration-guide");
        assert_eq!(blocks[0].tokens, 28952);
        assert_eq!(blocks[0].delta_tokens, -74444);
        assert_eq!(blocks[1].status, "suppressed");

        // Empty JSON array is valid (does not falsely trigger fallback)
        assert_eq!(parse_prompt_list_json("[]"), Some(Vec::new()));
        // Wrapped object format also works
        let wrapped = parse_prompt_list_json(
            r#"{"blocks":[{"id":"b1","title":"T1","category":"Cat","status":"edited","tokens":100,"stock_tokens":150}]}"#,
        )
        .expect("wrapped list");
        assert_eq!(wrapped.len(), 1);
        assert_eq!(wrapped[0].delta_tokens, -50);
        // Legacy text returns None from JSON parser
        assert!(parse_prompt_list_json(REAL_LIST_SAMPLE).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn run_with_json_fallback_falls_back_cleanly_on_legacy_cli() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let stub = dir.path().join("legacy-patcher");
        // Emulates an older CLI that exits 2 whenever `--json` is passed, and prints text otherwise.
        let script = r#"#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = "--json" ]; then
    echo "usage: agent-patcher status" >&2
    exit 2
  fi
done
echo "claude patched 2.1.330 tweakcc 2.1.330"
"#;
        std::fs::write(&stub, script).expect("write stub");
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        let prefix = vec![stub.to_string_lossy().into_owned()];
        let argv_json = patcher_argv(&prefix, &["status", "--json"]);
        let argv_text = patcher_argv(&prefix, &["status"]);

        let outcome = run_with_json_fallback(
            &argv_json,
            &argv_text,
            "legacy status",
            OVERVIEW_TIMEOUT,
            proc::MAX_CAPTURE,
            |s| parse_status_json(s, PATCHER_AGENTS),
            |s| Some(parse_status_clean(s, PATCHER_AGENTS)),
        );
        match outcome {
            CmdOutcome::Ok(map) => {
                assert_eq!(map["claude"].state, "patched");
                assert!(map["claude"].detail.contains("tweakcc 2.1.330"));
            }
            CmdOutcome::NotFound => panic!("unexpected NotFound"),
            CmdOutcome::Err(e) => panic!("expected fallback success, got error: {e}"),
        }
    }

    #[test]
    fn parses_real_prompt_list_including_padded_zero_delta() {
        let blocks = parse_prompt_list(REAL_LIST_SAMPLE);
        assert_eq!(blocks.len(), 8);

        assert_eq!(
            blocks[0],
            PatcherPromptBlock {
                id: "skill-model-migration-guide".into(),
                title: "Skill: Model migration guide".into(),
                category: "API & Integration".into(),
                status: "active".into(),
                tokens: 28952,
                delta_tokens: -74444,
            }
        );

        assert_eq!(blocks[1].status, "suppressed");
        assert_eq!(blocks[1].tokens, 0);
        assert_eq!(blocks[1].delta_tokens, -24721);
        assert_eq!(blocks[1].category, "Security & Safety");
        assert_eq!(
            blocks[1].id,
            "agent-prompt-security-monitor-for-autonomous-agent-actions-second-part"
        );

        assert_eq!(blocks[2].status, "edited");
        assert_eq!(blocks[2].tokens, 8474);
        assert_eq!(blocks[2].delta_tokens, -1641);
        assert_eq!(blocks[2].category, "Autonomous Agent");
        assert_eq!(blocks[2].id, "skill-auto-mode-setup");

        assert_eq!(blocks[3].status, "edited");
        assert_eq!(blocks[3].tokens, 11268);
        assert_eq!(blocks[3].delta_tokens, 0);
        assert_eq!(blocks[3].id, "skill-doctor-slash-command");

        assert_eq!(blocks[4].delta_tokens, -678);

        assert_eq!(blocks[5].delta_tokens, 120);
        assert_eq!(blocks[5].category, "Grok:explore");
        assert_eq!(blocks[5].id, "explore_00_preamble");

        assert_eq!(blocks[6].category, "Grok:general-purpo");
        assert_eq!(blocks[6].id, "general-purpose_00_preamble");

        assert_eq!(blocks[7].category, "AGY User Rules");
        assert!(blocks[7].title.starts_with('⛔'));
    }

    #[test]
    fn prompt_list_ignores_noise_and_strips_control_chars() {
        let noisy = "\nheader line\n\u{1b}[32m[x]\u{1b}[0m 42 tok (-   0) Cat  my-block :: Hello\u{7}World\n[?] 10 tok (0) Bad bad-id :: Bad\n";
        let blocks = parse_prompt_list(noisy);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].id, "my-block");
        assert_eq!(blocks[0].title, "HelloWorld");
        assert!(!blocks[0].title.chars().any(|c| c.is_control()));
    }

    #[test]
    fn parses_diff_audit_and_snapshots_json_contracts() {
        // 1. 3-way diff JSON (nested placeholders object emitted by agent-patcher)
        let diff_raw = r#"{
          "agent": "claude",
          "id": "skill-auto-mode-setup",
          "title": "Skill: Auto mode setup",
          "status": "edited",
          "diff_base": "pristine",
          "stock": "Stock line\nwith ${VAR_A}",
          "base": "Base line\nwith ${VAR_A}",
          "live": "Live line\napi_key=sk-1234567890abcdef123456",
          "unified_diff": "--- pristine/skill-auto-mode-setup\n+++ live/skill-auto-mode-setup\n-Stock\n+Live",
          "placeholders": {
            "required": ["${VAR_A}", "${VAR_B}"],
            "stock": ["${VAR_A}"],
            "base": ["${VAR_A}"],
            "live": [],
            "missing": ["${VAR_A}", "${VAR_B}"]
          }
        }"#;
        let diff = parse_diff_json(diff_raw, "claude", "skill-auto-mode-setup").expect("diff");
        assert_eq!(diff.agent, "claude");
        assert_eq!(diff.id, "skill-auto-mode-setup");
        assert_eq!(diff.status, "edited");
        assert_eq!(diff.placeholders, vec!["${VAR_A}", "${VAR_B}"]);
        assert_eq!(diff.missing_vars, vec!["${VAR_A}", "${VAR_B}"]);
        assert!(
            !diff.live.contains("sk-1234567890abcdef123456"),
            "secrets in diff must be masked: {}",
            diff.live
        );
        // Flat array contract shape also works
        let flat_diff = parse_diff_json(
            r#"{"agent":"codex","id":"core","title":"Core","status":"active","stock":"a","base":"a","live":"b","unified_diff":"-a\n+b","placeholders":["$X"],"missing_vars":["$Y"]}"#,
            "codex",
            "core",
        )
        .expect("flat diff");
        assert_eq!(flat_diff.placeholders, vec!["$X"]);
        assert_eq!(flat_diff.missing_vars, vec!["$Y"]);
        assert!(parse_diff_json("not json", "claude", "x").is_err());

        // 2. Audit JSON (`healthy: false` + `issues[].type` -> `ok: false` + `issues[].code`)
        let audit_raw = r#"{
          "agent": "claude",
          "healthy": false,
          "bytes_live": 1427383,
          "byte_cap": 250000,
          "over_cap": false,
          "poison_count": 2,
          "issues": [
            {
              "severity": "warning",
              "type": "missing_placeholder",
              "block_id": "agent-prompt-agent-hook",
              "message": "MISSING PLACEHOLDER: ${IS_REMOTE_HOOK_CALL}"
            },
            {
              "severity": "warning",
              "type": "byte_cap",
              "block_id": null,
              "message": "SIZE CAP WARNING"
            }
          ]
        }"#;
        let audit = parse_audit_json(audit_raw, "claude").expect("audit");
        assert_eq!(audit.agent, "claude");
        assert!(!audit.ok);
        assert_eq!(audit.bytes_live, 1_427_383);
        assert_eq!(audit.byte_cap, 250_000);
        assert!(!audit.over_cap);
        assert_eq!(audit.poison_count, 2);
        assert_eq!(audit.issues.len(), 2);
        assert_eq!(audit.issues[0].code, "missing_placeholder");
        assert_eq!(
            audit.issues[0].block_id.as_deref(),
            Some("agent-prompt-agent-hook")
        );
        assert!(audit.issues[1].block_id.is_none());
        assert!(parse_audit_json("[]", "claude").is_err());

        // 3. Snapshots JSON (top-level array emitted by agent-patcher)
        let snaps_raw = r#"[
          {
            "id": "20261124-061220-123-manual",
            "agent": "claude",
            "label": "before-macro",
            "created_at": "2026-11-24T06:12:20Z",
            "stats": {"live_bytes": 987654},
            "saved_files": [{"original": "/secret/path", "backup": "/secret/bkp"}]
          }
        ]"#;
        let snaps = parse_snapshots_json(snaps_raw, "claude").expect("snapshots");
        assert_eq!(snaps.agent, "claude");
        assert_eq!(snaps.snapshots.len(), 1);
        assert_eq!(snaps.snapshots[0].id, "20261124-061220-123-manual");
        assert_eq!(snaps.snapshots[0].note, "before-macro");
        assert_eq!(snaps.snapshots[0].bytes, 987_654);

        // Wrapped object format also works
        let snaps_wrapped = parse_snapshots_json(
            r#"{"agent":"codex","snapshots":[{"id":"snap-1","created_at":"2026-11-24T00:00:00Z","note":"clean","bytes":420}]}"#,
            "codex",
        )
        .expect("wrapped snapshots");
        assert_eq!(snaps_wrapped.snapshots[0].note, "clean");
        assert_eq!(snaps_wrapped.snapshots[0].bytes, 420);
    }

    #[test]
    fn normalizes_bench_history_and_run_json() {
        let dir = tempfile::tempdir().expect("tempdir");
        let hist = dir.path().join("history.jsonl");
        let lines = [
            // Valid real agent-patcher bench record #1 (baseline)
            r#"{"ts_ms":1795499576453,"iso_time":"2026-11-24T05:52:56Z","git_sha":"da01031","label":"baseline","metrics":{"cli_status":{"min_ms":280.0,"p50_ms":300.0,"p95_ms":320.0,"mean_ms":300.0,"ok":true},"import_patcher":{"min_ms":70.0,"p50_ms":80.0,"p95_ms":90.0,"mean_ms":80.0,"ok":true}}}"#,
            // Corrupt line & blank line should be skipped gracefully
            "",
            "{not-valid-json",
            r#"{"unrelated":"object"}"#,
            // Valid record #2 with one failing case (ok:false) that shouldn't skew aggregate ok average
            r#"{"ts_ms":1795500105958,"iso_time":"2026-11-24T06:01:45Z","git_sha":"cbe34ce","label":"mid","metrics":{"cli_status":{"min_ms":200.0,"p50_ms":220.0,"p95_ms":240.0,"mean_ms":225.0,"ok":true},"cli_meter_status":{"min_ms":5.0,"p50_ms":5.0,"p95_ms":5.0,"mean_ms":5.0,"ok":false}}}"#,
            // Valid already-normalized record #3 (latest)
            r#"{"id":"run-3","ts_ms":1795500740015,"iso_time":"2026-11-24T06:12:20Z","git_sha":"5794499","label":"engine-v2","source":"ci","p50_ms":110.5,"p95_ms":130.25,"mean_ms":115.0,"cases":[{"name":"cli_status","p50_ms":110.5,"p95_ms":130.25,"min_ms":100.0,"ok":true}]}"#,
        ];
        std::fs::write(&hist, lines.join("\n") + "\n").expect("write history");

        // Limit=2 returns last 2 in history, while baseline is #1 and latest is #3
        let doc = read_bench_history_from(&hist, 2);
        assert_eq!(doc.history.len(), 2);
        let baseline = doc.baseline.as_ref().expect("baseline");
        assert_eq!(baseline.id, "1795499576453-da01031");
        assert_eq!(baseline.label, "baseline");
        assert_eq!(baseline.source, "agent-patcher");
        assert_eq!(baseline.p50_ms, 190.0);
        assert_eq!(baseline.p95_ms, 205.0);
        assert_eq!(baseline.mean_ms, 190.0);
        assert_eq!(baseline.cases.len(), 2);
        assert_eq!(baseline.cases[0].name, "cli_status");
        assert_eq!(baseline.cases[1].name, "import_patcher");

        // Record #2 excludes ok:false case from aggregate p50/p95/mean while keeping it in cases
        let mid = &doc.history[0];
        assert_eq!(mid.cases.len(), 2);
        assert_eq!(mid.p50_ms, 220.0);
        assert_eq!(mid.p95_ms, 240.0);
        assert_eq!(mid.mean_ms, 225.0);
        assert!(!mid.cases[1].ok);

        let latest = doc.latest.as_ref().expect("latest");
        assert_eq!(latest.id, "run-3");
        assert_eq!(latest.source, "ci");
        assert_eq!(latest.p50_ms, 110.5);

        // Missing file yields empty doc without panicking
        let missing = read_bench_history_from(&dir.path().join("nope.jsonl"), 30);
        assert!(missing.history.is_empty());
        assert!(missing.latest.is_none());
        assert!(missing.baseline.is_none());

        // `agent-patcher bench --json` wrapper parsing
        let bench_wrapper = r#"{"run":{"ts_ms":1795501064434,"iso_time":"2026-11-24T06:17:44Z","git_sha":"b2c20d3","label":"smoke","metrics":{"cli_status":{"min_ms":180.0,"p50_ms":181.46,"p95_ms":185.0,"mean_ms":182.0,"ok":true}}},"previous":null}"#;
        let parsed = parse_bench_run_json(bench_wrapper).expect("bench wrapper");
        assert_eq!(parsed.label, "smoke");
        assert_eq!(parsed.git_sha, "b2c20d3");
        assert_eq!(parsed.p50_ms, 181.46);
        assert_eq!(parsed.cases.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn bench_history_rejects_symlink_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("real.jsonl");
        let link = dir.path().join("history.jsonl");
        std::fs::write(
            &target,
            r#"{"ts_ms":1795500740015,"iso_time":"2026-11-24T06:12:20Z","git_sha":"abc","label":"x","metrics":{}}"#,
        )
        .expect("write target");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");

        let doc = read_bench_history_from(&link, 10);
        assert!(doc.history.is_empty());
        assert!(doc.latest.is_none());
        assert!(doc.baseline.is_none());
    }

    #[test]
    fn merges_patcher_status_and_prompt_metrics_with_drift() {
        let status_map = patcher::parse_status(REAL_STATUS_SAMPLE, PATCHER_AGENTS);
        assert_eq!(status_map.len(), 6);

        let claude_ps = parse_prompt_status_line(CLAUDE_STATUS_LINE);
        let merged_claude =
            merge_summary("claude", status_map.get("claude"), claude_ps).expect("claude summary");
        assert_eq!(merged_claude.state, "patched");
        assert!(merged_claude.detail.contains("tweakcc 2.1.330"));
        assert!(merged_claude.drift.is_none());
        assert_eq!(merged_claude.blocks_total, Some(1415));
        assert_eq!(merged_claude.tokens_saved, Some(188885));

        let merged_agy = merge_summary("agy", status_map.get("agy"), None).expect("agy summary");
        assert_eq!(merged_agy.state, "stock");
        assert_eq!(merged_agy.drift.as_deref(), Some("status says missing"));
    }

    #[test]
    fn agent_patcher_status_state_is_always_authoritative_over_prompt_summary() {
        // Even with ANSI color codes and Windows CRLF line endings, `codex stock` must win.
        let colored_crlf =
            "\u{1b}[33mcodex\u{1b}[0m \u{1b}[36mstock\u{1b}[0m 0.167.2 cxstatusline 0.167.2\r\n";
        let status_map = parse_status_clean(colored_crlf, PATCHER_AGENTS);
        let mut codex_ps =
            parse_prompt_status_line(CODEX_STATUS_LINE).expect("codex prompt status");
        codex_ps.state = "patched".to_string(); // simulate stale/conflicting state in prompt summary
        let merged =
            merge_summary("codex", status_map.get("codex"), Some(codex_ps)).expect("merged codex");
        assert_eq!(merged.state, "stock");
        assert_eq!(merged.detail, "0.167.2 cxstatusline 0.167.2");
        assert_eq!(merged.blocks_total, Some(5));

        // Without authoritative `agent-patcher status`, state stays "unknown".
        let mut no_status_ps =
            parse_prompt_status_line(CLAUDE_STATUS_LINE).expect("claude prompt status");
        no_status_ps.state = "patched".to_string();
        let merged_no_status = merge_summary("claude", None, Some(no_status_ps)).expect("merged");
        assert_eq!(merged_no_status.state, "unknown");
    }

    #[test]
    fn nonexistent_patcher_path_resolves_to_none_cleanly() {
        let missing = Path::new("/nonexistent-muster-test-dir/agent-patcher");
        assert!(resolve_command_prefix(missing).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_executable_plain_file_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().expect("tempdir");
        let bin = dir.path().join("agent-patcher");
        std::fs::write(&bin, "#!/bin/sh\necho ok\n").expect("write stub");
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o644)).expect("chmod 644");

        assert!(
            resolve_candidate_file(&bin).is_none(),
            "non-executable plain file must be rejected on Unix"
        );
        assert!(resolve_command_prefix(&bin).is_none());

        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).expect("chmod 755");
        assert_eq!(resolve_candidate_file(&bin), Some(bin.clone()));
        let (resolved, prefix) = resolve_command_prefix(&bin).expect("executable file resolves");
        assert_eq!(resolved, bin);
        assert_eq!(prefix, vec![bin.to_string_lossy().into_owned()]);
    }

    #[test]
    fn rejects_invalid_agents_actions_macros_labels_and_injections() {
        // Invalid agents across all endpoints
        for bad_agent in [
            "",
            "unknown",
            "CLAUDE",
            "claude;id",
            "../claude",
            "-claude",
            "claude ",
        ] {
            assert!(
                read_prompts(bad_agent).is_err(),
                "read_prompts should reject {bad_agent:?}"
            );
            assert!(
                read_diff(bad_agent, "skill-foo", None).is_err(),
                "read_diff should reject {bad_agent:?}"
            );
            assert!(
                read_audit(bad_agent).is_err(),
                "read_audit should reject {bad_agent:?}"
            );
            assert!(
                read_snapshots(bad_agent).is_err(),
                "read_snapshots should reject {bad_agent:?}"
            );
            assert!(
                run_action(bad_agent, "apply", None).is_err(),
                "run_action should reject agent {bad_agent:?}"
            );
        }

        // Invalid diff bases
        for bad_base in [
            "stock",
            "PRISTINE",
            "--lobotomized",
            "lobotomized;id",
            "../etc",
        ] {
            assert!(
                read_diff("claude", "skill-foo", Some(bad_base)).is_err(),
                "read_diff should reject base {bad_base:?}"
            );
        }
        assert_eq!(validate_diff_base(None).unwrap(), "pristine");
        assert_eq!(validate_diff_base(Some("")).unwrap(), "pristine");
        assert_eq!(validate_diff_base(Some("pristine")).unwrap(), "pristine");
        assert_eq!(
            validate_diff_base(Some("lobotomized")).unwrap(),
            "lobotomized"
        );

        // Invalid actions
        for bad_action in [
            "",
            "patch",
            "exec",
            "shell",
            "apply --force",
            "-h",
            "TOGGLE",
            "delete",
        ] {
            assert!(
                run_action("claude", bad_action, None).is_err(),
                "run_action should reject action {bad_action:?}"
            );
        }

        // Missing target for target-requiring actions
        for action in ["toggle", "suppress", "enable", "restore"] {
            assert!(run_action("claude", action, None).is_err());
            assert!(run_action("claude", action, Some("")).is_err());
            assert!(run_action("claude", action, Some("   ")).is_err());
        }

        // Unexpected target for apply / depatch / snapshot
        for action in ["apply", "depatch", "snapshot"] {
            assert!(run_action("claude", action, Some("skill-foo")).is_err());
            assert!(run_action("claude", action, Some("--force")).is_err());
        }

        // Macro validation: missing, unknown, injected, or passed to non-macro action
        assert!(run_action("claude", "macro", None).is_err());
        assert!(run_action_ext("claude", "macro", None, Some("")).is_err());
        for bad_macro in [
            "strip_caps",
            "STRIP-CAPS",
            "--all",
            "strip-caps;id",
            "../macro",
            "unknown-macro",
        ] {
            assert!(
                run_action_ext("claude", "macro", None, Some(bad_macro)).is_err(),
                "run_action_ext should reject macro {bad_macro:?}"
            );
        }
        assert!(run_action_ext("claude", "macro", Some("--evil"), Some("strip-caps")).is_err());
        assert!(run_action_ext("claude", "macro", Some("   "), Some("strip-caps")).is_err());
        assert!(run_action_ext("claude", "apply", None, Some("strip-caps")).is_err());
        for good_macro in ALLOWED_MACROS {
            assert!(validate_macro_name(good_macro).is_ok());
        }

        // Snapshot ID validation for restore (stricter than block target: no `/` or leading `.`)
        for bad_snap in [
            "-rf",
            ".hidden",
            "..",
            "../other",
            "sub/dir",
            "a\\b",
            "snap;id",
            "snap name",
        ] {
            assert!(
                validate_snapshot_id(bad_snap).is_err(),
                "validate_snapshot_id should reject {bad_snap:?}"
            );
            assert!(
                run_action("claude", "restore", Some(bad_snap)).is_err(),
                "restore should reject {bad_snap:?}"
            );
        }
        assert!(validate_snapshot_id("20261124-061220-123-manual").is_ok());

        // Benchmark label validation (`[A-Za-z0-9._-]{1,40}`, no leading `-`, no `..`)
        let label_41 = "a".repeat(41);
        let label_40 = "a".repeat(40);
        for bad_lbl in [
            "",
            "   ",
            "--no-save",
            "-x",
            "../escape",
            "a..b",
            "foo bar",
            "foo;id",
            "foo/bar",
            "foo:bar",
            "café",
            label_41.as_str(),
        ] {
            assert!(
                validate_bench_label(bad_lbl).is_err(),
                "validate_bench_label should reject {bad_lbl:?}"
            );
            if !bad_lbl.is_empty() {
                assert!(
                    run_bench(1, Some(bad_lbl)).is_err(),
                    "run_bench should reject label {bad_lbl:?}"
                );
            }
        }
        for good_lbl in ["baseline", "wf3-optimized", "v1.2_rc-3", label_40.as_str()] {
            assert!(
                validate_bench_label(good_lbl).is_ok(),
                "validate_bench_label should accept {good_lbl:?}"
            );
        }

        // Flag injection, path traversal, shell metacharacters, control chars, length > 128
        let too_long = "a".repeat(129);
        let bad_targets: Vec<&str> = vec![
            "-rf",
            "--all",
            "--help",
            " --flag",
            "skill ",
            "../etc/passwd",
            "/etc/passwd",
            "foo..bar",
            "id;rm -rf /",
            "id|cat /etc/passwd",
            "id$(whoami)",
            "id`whoami`",
            "id\nwhoami",
            "id\rwhoami",
            "id\x00null",
            "id'quote",
            "id\"quote",
            "id>out",
            "id<in",
            "id\\slash",
            "id:colon",
            "id*glob",
            "id?glob",
            "id$HOME",
            "id(sub)",
            "foo & calc",
            "foo bar",
            "API & Integration",
            "a-b_c.d/e & f",
            "café",
            too_long.as_str(),
        ];
        for bad in bad_targets {
            assert!(
                validate_target(bad).is_err(),
                "validate_target should reject {bad:?}"
            );
            assert!(
                run_action("claude", "suppress", Some(bad)).is_err(),
                "run_action should reject target {bad:?}"
            );
            assert!(
                read_diff("claude", bad, None).is_err(),
                "read_diff should reject target {bad:?}"
            );
        }

        // Valid targets accepted by validator
        let exact_128 = "a".repeat(128);
        for good in [
            "skill-model-migration-guide",
            "02_headless_operation_process_safety",
            "foo/bar.baz",
            "a-b_c.d/e",
            exact_128.as_str(),
        ] {
            assert!(
                validate_target(good).is_ok(),
                "validate_target should accept {good:?}"
            );
        }
    }

    #[test]
    fn overview_and_new_docs_json_shapes_match_contract() {
        let doc = PatcherOverviewDoc {
            installed: true,
            binary: Some("/Users/test/.local/bin/agent-patcher".into()),
            error: None,
            agents: vec![PatcherAgentSummary {
                agent: "claude".into(),
                state: "patched".into(),
                detail: "2.1.330 tweakcc 2.1.330".into(),
                drift: None,
                blocks_total: Some(1415),
                blocks_active: Some(1162),
                blocks_suppressed: Some(52),
                blocks_edited: Some(201),
                tokens_live: Some(363569),
                tokens_stock: Some(552454),
                tokens_saved: Some(188885),
                saved_pct: Some(34.2),
                bytes_live: Some(1427383),
                bytes_cap: Some(250000),
                cap_ok: Some(true),
            }],
        };

        let val = serde_json::to_value(&doc).expect("serialize overview");
        assert_eq!(val["installed"], true);
        assert_eq!(val["binary"], "/Users/test/.local/bin/agent-patcher");
        assert!(val["error"].is_null());
        let agents = val["agents"].as_array().expect("agents array");
        assert_eq!(agents.len(), 1);
        let a = &agents[0];
        for key in [
            "agent",
            "state",
            "detail",
            "drift",
            "blocks_total",
            "blocks_active",
            "blocks_suppressed",
            "blocks_edited",
            "tokens_live",
            "tokens_stock",
            "tokens_saved",
            "saved_pct",
            "bytes_live",
            "bytes_cap",
            "cap_ok",
        ] {
            assert!(
                a.get(key).is_some(),
                "missing key {key} in PatcherAgentSummary JSON"
            );
        }
        let roundtrip: PatcherOverviewDoc =
            serde_json::from_value(val).expect("deserialize overview");
        assert_eq!(roundtrip, doc);

        // PatcherDiffDoc contract keys
        let diff_doc = PatcherDiffDoc {
            agent: "claude".into(),
            id: "b1".into(),
            title: "Block 1".into(),
            status: "edited".into(),
            stock: "s".into(),
            base: "b".into(),
            live: "l".into(),
            unified_diff: "-s\n+l".into(),
            placeholders: vec!["${X}".into()],
            missing_vars: vec![],
        };
        let dv = serde_json::to_value(&diff_doc).expect("serialize diff");
        for key in [
            "agent",
            "id",
            "title",
            "status",
            "stock",
            "base",
            "live",
            "unified_diff",
            "placeholders",
            "missing_vars",
        ] {
            assert!(dv.get(key).is_some(), "missing key {key} in PatcherDiffDoc");
        }
        assert_eq!(
            serde_json::from_value::<PatcherDiffDoc>(dv).unwrap(),
            diff_doc
        );

        // PatcherAuditDoc contract keys
        let audit_doc = PatcherAuditDoc {
            agent: "claude".into(),
            ok: true,
            bytes_live: 100,
            byte_cap: 200,
            over_cap: false,
            poison_count: 0,
            issues: vec![PatcherAuditIssue {
                severity: "warning".into(),
                code: "byte_cap".into(),
                block_id: None,
                message: "ok".into(),
            }],
        };
        let av = serde_json::to_value(&audit_doc).expect("serialize audit");
        for key in [
            "agent",
            "ok",
            "bytes_live",
            "byte_cap",
            "over_cap",
            "poison_count",
            "issues",
        ] {
            assert!(
                av.get(key).is_some(),
                "missing key {key} in PatcherAuditDoc"
            );
        }
        for key in ["severity", "code", "block_id", "message"] {
            assert!(
                av["issues"][0].get(key).is_some(),
                "missing key {key} in PatcherAuditIssue"
            );
        }
        assert_eq!(
            serde_json::from_value::<PatcherAuditDoc>(av).unwrap(),
            audit_doc
        );

        // PatcherSnapshotsDoc contract keys
        let snaps_doc = PatcherSnapshotsDoc {
            agent: "claude".into(),
            snapshots: vec![PatcherSnapshotRow {
                id: "snap-1".into(),
                created_at: "2026-11-24T00:00:00Z".into(),
                note: "manual".into(),
                bytes: 512,
            }],
        };
        let sv = serde_json::to_value(&snaps_doc).expect("serialize snapshots");
        assert!(sv.get("agent").is_some());
        for key in ["id", "created_at", "note", "bytes"] {
            assert!(
                sv["snapshots"][0].get(key).is_some(),
                "missing key {key} in PatcherSnapshotRow"
            );
        }
        assert_eq!(
            serde_json::from_value::<PatcherSnapshotsDoc>(sv).unwrap(),
            snaps_doc
        );

        // PerfBenchDoc & PerfBenchRun contract keys
        let bench_run = PerfBenchRun {
            id: "1795500740015-5794499".into(),
            ts_ms: 1795500740015,
            iso_time: "2026-11-24T06:12:20Z".into(),
            git_sha: "5794499".into(),
            label: "engine-v2".into(),
            source: "agent-patcher".into(),
            p50_ms: 101.0,
            p95_ms: 118.2,
            mean_ms: 105.5,
            cases: vec![PerfBenchCase {
                name: "cli_status".into(),
                p50_ms: 235.62,
                p95_ms: 271.14,
                min_ms: 232.39,
                ok: true,
            }],
        };
        let bench_doc = PerfBenchDoc {
            history: vec![bench_run.clone()],
            latest: Some(bench_run.clone()),
            baseline: Some(bench_run),
        };
        let bv = serde_json::to_value(&bench_doc).expect("serialize bench");
        for key in ["history", "latest", "baseline"] {
            assert!(bv.get(key).is_some(), "missing key {key} in PerfBenchDoc");
        }
        for key in [
            "id", "ts_ms", "iso_time", "git_sha", "label", "source", "p50_ms", "p95_ms", "mean_ms",
            "cases",
        ] {
            assert!(
                bv["latest"].get(key).is_some(),
                "missing key {key} in PerfBenchRun"
            );
        }
        for key in ["name", "p50_ms", "p95_ms", "min_ms", "ok"] {
            assert!(
                bv["latest"]["cases"][0].get(key).is_some(),
                "missing key {key} in PerfBenchCase"
            );
        }
        assert_eq!(
            serde_json::from_value::<PerfBenchDoc>(bv).unwrap(),
            bench_doc
        );
    }

    #[test]
    fn live_read_overview_prompts_diff_audit_snapshots_and_bench_when_installed() {
        if patcher::locate().is_none() {
            return;
        }
        let overview = read_overview();
        assert!(
            overview.installed,
            "agent-patcher should be detected as installed"
        );
        assert!(overview.binary.is_some());
        assert!(
            overview.error.is_none(),
            "unexpected overview error: {:?}",
            overview.error
        );
        assert_eq!(overview.agents.len(), PATCHER_AGENTS.len());

        let claude = overview
            .agents
            .iter()
            .find(|a| a.agent == "claude")
            .expect("claude in overview");
        assert!(
            matches!(claude.state.as_str(), "patched" | "stock"),
            "unexpected claude state: {}",
            claude.state
        );
        assert!(claude.blocks_total.unwrap_or(0) > 0);
        assert!(claude.tokens_stock.unwrap_or(0) > 0);

        let prompts = read_prompts("claude").expect("read_prompts(claude)");
        assert_eq!(prompts.agent, "claude");
        assert!(
            prompts.error.is_none(),
            "unexpected prompts error: {:?}",
            prompts.error
        );
        let summary = prompts.summary.as_ref().expect("claude summary present");
        assert_eq!(summary.state, claude.state);
        assert!(
            !prompts.blocks.is_empty(),
            "claude should have parsed prompt blocks"
        );
        assert!(prompts
            .blocks
            .iter()
            .all(|b| !b.id.is_empty()
                && matches!(b.status.as_str(), "active" | "suppressed" | "edited")));

        // Live 3-way diff on the first block
        let first_id = &prompts.blocks[0].id;
        let diff = read_diff("claude", first_id, Some("pristine")).expect("read_diff(pristine)");
        assert_eq!(diff.agent, "claude");
        assert_eq!(diff.id, *first_id);

        // Live audit (must succeed even when healthy=false and CLI exits 1)
        let audit = read_audit("claude").expect("read_audit(claude)");
        assert_eq!(audit.agent, "claude");
        assert!(audit.byte_cap > 0);

        // Live snapshots list
        let snaps = read_snapshots("claude").expect("read_snapshots(claude)");
        assert_eq!(snaps.agent, "claude");

        // Live bench history read (safe even if empty)
        let bench = read_bench_history(30);
        if let Some(latest) = &bench.latest {
            assert!(!latest.id.is_empty());
            assert!(latest.p50_ms >= 0.0);
        }

        eprintln!(
            "LIVE PATCHER BRIDGE: {} agents; claude state={} blocks={} diff_id={} audit_ok={} issues={} snaps={} bench_history={}",
            overview.agents.len(),
            claude.state,
            prompts.blocks.len(),
            diff.id,
            audit.ok,
            audit.issues.len(),
            snaps.snapshots.len(),
            bench.history.len(),
        );
    }
}
