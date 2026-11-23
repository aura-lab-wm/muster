//! Deterministic prompt-cache manipulation analysis and what-if simulation.
//!
//! Pure, side-effect-free inspection over an AURA session's context view (`points`/`series`,
//! `latest.categories`, and `versions`) so CLI, HTTP API, and web UI share one canonical
//! classification of cache warms, hits, prefix busts, TTL expirations, edit horizons
//! (MCP toggles & prompt/skill patches), and compaction trims.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Standard Anthropic ephemeral prompt-cache TTL (5 minutes).
pub const DEFAULT_CACHE_TTL_SECONDS: u64 = 300;
/// Millisecond gap threshold above which a sharp cache drop is classified as TTL expiry.
const TTL_EXPIRY_GAP_MS: u64 = DEFAULT_CACHE_TTL_SECONDS * 1_000;
/// Fallback input token price ($ per 1M input tokens) when caller passes `<= 0.0`.
const DEFAULT_INPUT_PRICE_PER_M: f64 = 3.0;
/// Anthropic-style prompt cache creation multiplier (1.25x input price).
const CACHE_WRITE_MULTIPLIER: f64 = 1.25;
/// Anthropic-style prompt cache read multiplier (0.10x input price).
const CACHE_READ_MULTIPLIER: f64 = 0.10;
/// Savings fraction per cache-read token relative to uncached input (1.0 - 0.10 = 0.90).
const CACHE_SAVINGS_MULTIPLIER: f64 = 0.90;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheTimelineEvent {
    pub seq: usize,
    pub turn: usize,
    pub ts_ms: Option<u64>,
    pub kind: String,
    pub label: String,
    pub detail: String,
    pub total_tokens: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub uncached_input: u64,
    pub hit_ratio: f64,
    pub delta_cached: i64,
    pub version: Option<u64>,
    pub shifted_layers: Vec<String>,
    pub bust_cost_usd: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheLayerBreakpoint {
    pub id: String,
    pub label: String,
    pub tokens: u64,
    pub share_pct: f64,
    pub mutable: bool,
    pub status: String,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheSummary {
    pub total_calls: usize,
    pub avg_hit_ratio: f64,
    pub latest_hit_ratio: f64,
    pub total_cache_read: u64,
    pub total_cache_write: u64,
    pub bust_count: usize,
    pub ttl_expiry_count: usize,
    pub edit_horizon_count: usize,
    pub estimated_saved_usd: f64,
    pub estimated_bust_cost_usd: f64,
    pub ttl_seconds: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheInspectorDoc {
    pub session_id: String,
    pub agent: String,
    pub model: Option<String>,
    pub summary: CacheSummary,
    pub breakpoints: Vec<CacheLayerBreakpoint>,
    pub events: Vec<CacheTimelineEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheSimRequest {
    pub delta_prefix_tokens: i64,
    pub turns_ahead: Option<u32>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheSimTurn {
    pub turn: u32,
    pub baseline_cost_usd: f64,
    pub modified_cost_usd: f64,
    pub cumulative_delta_usd: f64,
    pub cache_read: u64,
    pub cache_write: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheSimDoc {
    pub label: String,
    pub current_prefix_tokens: u64,
    pub new_prefix_tokens: u64,
    pub delta_prefix_tokens: i64,
    pub one_turn_bust_cost_usd: f64,
    pub per_turn_steady_savings_usd: f64,
    pub break_even_turns: Option<u32>,
    pub net_savings_over_horizon_usd: f64,
    pub turns: Vec<CacheSimTurn>,
}

struct ParsedVersion {
    version: Option<u64>,
    turn: Option<usize>,
    at_point: Option<u64>,
    kind: &'static str,
    summary: String,
    shifted_layers: Vec<String>,
    consumed: bool,
}

struct RawCategory {
    id: String,
    label: String,
    tokens: u64,
    mutable: bool,
    source: String,
}

fn effective_price(input_price_per_m: f64) -> f64 {
    if input_price_per_m > 0.0 && input_price_per_m.is_finite() {
        input_price_per_m
    } else {
        DEFAULT_INPUT_PRICE_PER_M
    }
}

fn round6(v: f64) -> f64 {
    let r = (v * 1_000_000.0).round() / 1_000_000.0;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn parse_ts_ms(point: &Value) -> Option<u64> {
    if let Some(v) = point.get("ts_ms") {
        if let Some(ms) = v.as_u64() {
            return Some(ms);
        }
        if let Some(s) = v.as_str() {
            return crate::clock::parse_rfc3339(s).map(|sec| sec.saturating_mul(1_000));
        }
    }
    for key in ["ts", "t"] {
        if let Some(v) = point.get(key) {
            if let Some(raw) = v.as_u64() {
                // Epoch timestamps in seconds (2001..2286) are normalized to ms;
                // small relative ms values or epoch ms values are kept as-is.
                if (1_000_000_000..10_000_000_000).contains(&raw) {
                    return Some(raw.saturating_mul(1_000));
                }
                return Some(raw);
            }
            if let Some(s) = v.as_str() {
                if let Some(sec) = crate::clock::parse_rfc3339(s) {
                    return Some(sec.saturating_mul(1_000));
                }
            }
        }
    }
    None
}

fn is_mutable_layer(id: &str) -> bool {
    matches!(
        id,
        "system_prompt" | "mcp_tools" | "mcp_instructions" | "skills" | "memory_files"
    )
}

fn is_turn_layer(id: &str) -> bool {
    let lower = id.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "messages"
            | "conversation"
            | "turns"
            | "turn"
            | "chat"
            | "history"
            | "user_messages"
            | "assistant_messages"
    ) || lower.starts_with("messages")
        || lower.starts_with("turn_")
        || lower.starts_with("turn-")
}

fn extract_categories(context_view: &Value) -> Vec<RawCategory> {
    let latest = context_view
        .get("latest")
        .or_else(|| context_view.get("view").and_then(|v| v.get("latest")));
    let default_source = context_view
        .get("origins")
        .or_else(|| context_view.get("view").and_then(|v| v.get("origins")))
        .and_then(|o| o.get("categories"))
        .and_then(Value::as_str)
        .map(|s| {
            if s == "agent" {
                "measured"
            } else {
                "estimated"
            }
        })
        .unwrap_or("estimated");

    let Some(cats) = latest
        .and_then(|l| l.get("categories"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(cats.len());
    for c in cats {
        let id = c
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() {
            continue;
        }
        let kind = c.get("kind").and_then(Value::as_str).unwrap_or("");
        if matches!(kind, "free" | "buffer")
            || matches!(id.as_str(), "free_space" | "autocompact_buffer")
        {
            continue;
        }
        let label = c
            .get("label")
            .or_else(|| c.get("name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        let tokens = c.get("tokens").and_then(Value::as_u64).unwrap_or(0);
        let source = match c.get("source").and_then(Value::as_str) {
            Some("measured" | "agent") => "measured",
            Some("estimated" | "aura" | "est") => "estimated",
            _ => default_source,
        }
        .to_string();
        let mutable = is_mutable_layer(&id);
        out.push(RawCategory {
            id,
            label,
            tokens,
            mutable,
            source,
        });
    }
    out
}

fn parse_versions(versions: &[Value]) -> Vec<ParsedVersion> {
    let mut out = Vec::new();
    for v in versions {
        let reason = v.get("reason").and_then(Value::as_str).unwrap_or("");
        let version = v
            .get("version")
            .or_else(|| v.get("n"))
            .and_then(Value::as_u64);
        let turn = v
            .get("turn")
            .or_else(|| v.get("at_turn"))
            .and_then(Value::as_u64)
            .map(|t| t as usize);
        let at_point = v.get("at_point").and_then(Value::as_u64);
        let changes = v.get("changes");

        let explicit_summary = v
            .get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");

        // Skip baseline v1 "start" record unless it explicitly describes changes.
        let has_structured_changes = changes.is_some_and(|ch| {
            ch.get("mcp_off")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
                || ch
                    .get("skills_off")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                || ch.get("system_prompt").is_some_and(|sp| !sp.is_null())
                || ch.as_array().is_some_and(|a| !a.is_empty())
                || ch.as_str().is_some_and(|s| !s.trim().is_empty())
        });
        if reason.eq_ignore_ascii_case("start")
            && !has_structured_changes
            && (explicit_summary.is_empty() || explicit_summary.eq_ignore_ascii_case("as started"))
        {
            continue;
        }

        let changes_blob = changes.map(|c| c.to_string()).unwrap_or_default();
        let combined = format!("{} {}", explicit_summary, changes_blob).to_ascii_lowercase();

        let mentions_mcp = combined.contains("mcp")
            || changes
                .and_then(|c| c.get("mcp_off"))
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty());
        let mentions_skills = combined.contains("skill")
            || combined.contains("slash")
            || changes
                .and_then(|c| c.get("skills_off"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let mentions_memory = combined.contains("memory") || combined.contains("claude.md");
        let mentions_prompt = combined.contains("prompt")
            || combined.contains("patch")
            || combined.contains("system")
            || changes
                .and_then(|c| c.get("system_prompt"))
                .is_some_and(|sp| !sp.is_null());

        let mut shifted_layers = Vec::new();
        if mentions_prompt {
            shifted_layers.push("system_prompt".to_string());
        }
        if mentions_mcp {
            shifted_layers.push("mcp_tools".to_string());
            if combined.contains("instruction") {
                shifted_layers.push("mcp_instructions".to_string());
            }
        }
        if mentions_skills {
            shifted_layers.push("skills".to_string());
        }
        if mentions_memory {
            shifted_layers.push("memory_files".to_string());
        }

        let kind = if mentions_mcp {
            "mcp_toggle"
        } else {
            "prompt_patch"
        };

        if shifted_layers.is_empty() {
            shifted_layers.push(if kind == "mcp_toggle" {
                "mcp_tools".to_string()
            } else {
                "system_prompt".to_string()
            });
        }

        let summary = if !explicit_summary.is_empty() {
            explicit_summary.to_string()
        } else if kind == "mcp_toggle" {
            "MCP server set updated".to_string()
        } else {
            "Prompt/context layer patched".to_string()
        };

        out.push(ParsedVersion {
            version,
            turn,
            at_point,
            kind,
            summary,
            shifted_layers,
            consumed: false,
        });
    }
    out
}

struct MatchedVersion {
    version: Option<u64>,
    kind: &'static str,
    summary: String,
    shifted_layers: Vec<String>,
}

fn match_version_horizon(
    parsed_versions: &mut [ParsedVersion],
    turn: usize,
    prev_turn: usize,
    point_n: Option<u64>,
    prev_point_n: Option<u64>,
) -> Option<MatchedVersion> {
    let mut matched_indices: Vec<usize> = Vec::new();
    for (idx, ver) in parsed_versions.iter_mut().enumerate() {
        if ver.consumed {
            continue;
        }
        if let (Some(ap), Some(pn)) = (ver.at_point, point_n) {
            if let Some(prev_pn) = prev_point_n {
                if ap < prev_pn {
                    // Already preceded the previous point (e.g. pre-Turn-1 at_point: 0):
                    // retire without leaking onto a later cache-hit turn.
                    ver.consumed = true;
                    continue;
                }
                if ap < pn {
                    ver.consumed = true;
                    matched_indices.push(idx);
                }
            } else if ap < pn {
                ver.consumed = true;
                if ap > 0 {
                    matched_indices.push(idx);
                }
            }
        } else if let Some(vt) = ver.turn {
            if prev_turn > 0 && vt < prev_turn {
                ver.consumed = true;
                continue;
            }
            if vt == turn || (vt > prev_turn && vt < turn) {
                ver.consumed = true;
                matched_indices.push(idx);
            }
        }
    }
    if matched_indices.is_empty() {
        return None;
    }
    let last = &parsed_versions[*matched_indices.last().unwrap()];
    let mut merged_layers: Vec<String> = Vec::new();
    for &idx in &matched_indices {
        for layer in &parsed_versions[idx].shifted_layers {
            if !merged_layers.contains(layer) {
                merged_layers.push(layer.clone());
            }
        }
    }
    Some(MatchedVersion {
        version: last.version,
        kind: last.kind,
        summary: last.summary.clone(),
        shifted_layers: merged_layers,
    })
}

fn is_ttl_expired(
    ts_ms: Option<u64>,
    prev_ts_ms: Option<u64>,
    cache_read: u64,
    prev_cache_read: u64,
) -> bool {
    match (ts_ms, prev_ts_ms) {
        (Some(now), Some(prev)) => {
            now.saturating_sub(prev) > TTL_EXPIRY_GAP_MS
                && prev_cache_read > 0
                && (cache_read as u128) * 100 < (prev_cache_read as u128) * 60
        }
        _ => false,
    }
}

fn infer_bust_layers(categories: &[RawCategory], cache_read: u64) -> Vec<String> {
    if categories.is_empty() {
        return vec!["system_prompt".to_string()];
    }
    if cache_read == 0 {
        return categories.iter().take(1).map(|c| c.id.clone()).collect();
    }
    let mut cum: u64 = 0;
    for cat in categories {
        cum = cum.saturating_add(cat.tokens);
        if cum > cache_read {
            return vec![cat.id.clone()];
        }
    }
    vec![categories[categories.len() - 1].id.clone()]
}

fn build_breakpoints(
    categories: &[RawCategory],
    events: &[CacheTimelineEvent],
) -> Vec<CacheLayerBreakpoint> {
    let total_cat_tokens: u64 = categories.iter().map(|c| c.tokens).sum();
    let latest_event = events.last();
    let mut cum_before: u64 = 0;
    let mut cascade_invalidated = false;

    categories
        .iter()
        .map(|cat| {
            let share_pct = if total_cat_tokens > 0 {
                round4((cat.tokens as f64 / total_cat_tokens as f64) * 100.0)
            } else {
                0.0
            };
            let cum_end = cum_before.saturating_add(cat.tokens);

            let status = match latest_event {
                None => "unmeasured".to_string(),
                Some(ev) => {
                    if cat.tokens == 0 && cat.source == "estimated" {
                        "unmeasured".to_string()
                    } else if ev.kind == "ttl_expired"
                        || (matches!(
                            ev.kind.as_str(),
                            "mcp_toggle" | "prompt_patch" | "prefix_bust"
                        ) && (cascade_invalidated
                            || ev.shifted_layers.iter().any(|l| l == &cat.id)))
                    {
                        cascade_invalidated = true;
                        "invalidated".to_string()
                    } else if ev.kind == "compaction_trim" && cat.id == "messages" {
                        "invalidated".to_string()
                    } else if ev.total_tokens == 0 {
                        "unmeasured".to_string()
                    } else if ev.cache_read == 0 {
                        if ev.kind == "cache_warm" {
                            if is_turn_layer(&cat.id) {
                                "volatile".to_string()
                            } else {
                                "uncached".to_string()
                            }
                        } else {
                            "invalidated".to_string()
                        }
                    } else if cum_end <= ev.cache_read {
                        "cached".to_string()
                    } else if is_turn_layer(&cat.id) {
                        "volatile".to_string()
                    } else {
                        "uncached".to_string()
                    }
                }
            };

            cum_before = cum_end;

            CacheLayerBreakpoint {
                id: cat.id.clone(),
                label: cat.label.clone(),
                tokens: cat.tokens,
                share_pct,
                mutable: cat.mutable,
                status,
                source: cat.source.clone(),
            }
        })
        .collect()
}

/// Analyze a session's context view and version horizons into a deterministic
/// cache-breakpoint timeline, layer status breakdown, and cost/savings summary.
pub fn analyze_context_view(
    session_id: &str,
    agent: &str,
    model: Option<&str>,
    context_view: &Value,
    versions: &[Value],
    input_price_per_m: f64,
) -> CacheInspectorDoc {
    let price = effective_price(input_price_per_m);

    let embedded_versions: Vec<Value> = if versions.is_empty() {
        context_view
            .get("versions")
            .or_else(|| context_view.get("view").and_then(|v| v.get("versions")))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let effective_versions = if versions.is_empty() {
        &embedded_versions[..]
    } else {
        versions
    };
    let mut parsed_versions = parse_versions(effective_versions);

    let categories = extract_categories(context_view);

    let points: &[Value] = context_view
        .get("points")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .or_else(|| context_view.get("series").and_then(Value::as_array))
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let mut events = Vec::with_capacity(points.len());
    let mut prev_total: u64 = 0;
    let mut prev_cache_read: u64 = 0;
    let mut prev_ts_ms: Option<u64> = None;
    let mut prev_turn: usize = 0;
    let mut prev_point_n: Option<u64> = None;

    for (seq, p) in points.iter().enumerate() {
        let turn = p
            .get("turn")
            .and_then(Value::as_u64)
            .map(|t| t as usize)
            .unwrap_or(seq + 1);
        let point_n = p.get("n").and_then(Value::as_u64);
        let ts_ms = parse_ts_ms(p);
        let total_tokens = p.get("total").and_then(Value::as_u64).unwrap_or(0);
        let cache_read_opt = p.get("cache_read").and_then(Value::as_u64);
        let unmeasured_cache = cache_read_opt.is_none();
        let raw_cache_read = cache_read_opt.unwrap_or(0);
        let cache_read = if total_tokens > 0 {
            raw_cache_read.min(total_tokens)
        } else {
            raw_cache_read
        };
        let non_cached = total_tokens.saturating_sub(cache_read);
        let hit_ratio = if total_tokens > 0 {
            round4((cache_read as f64 / total_tokens as f64).clamp(0.0, 1.0))
        } else {
            0.0
        };
        let delta_cached = if seq == 0 {
            cache_read as i64
        } else {
            cache_read as i64 - prev_cache_read as i64
        };

        let explicit_cache_write = p
            .get("cache_write")
            .or_else(|| p.get("cache_creation_input_tokens"))
            .or_else(|| p.get("cache_creation"))
            .and_then(Value::as_u64);

        let compacted_flag = p.get("compacted").and_then(Value::as_bool).unwrap_or(false)
            || p.get("trimmed").and_then(Value::as_bool).unwrap_or(false);

        let mut version_num: Option<u64> = None;
        let mut shifted_layers: Vec<String> = Vec::new();
        let (kind, label, detail): (&str, String, String) = if seq == 0 {
            if unmeasured_cache {
                (
                    "cache_warm",
                    "Cache Warm".to_string(),
                    format!("Cache telemetry unmeasured ({total_tokens} tokens)"),
                )
            } else if cache_read > 0 {
                (
                    "cache_hit",
                    "Cache Hit".to_string(),
                    format!(
                        "{cache_read} cached / {total_tokens} total ({:.1}% hit)",
                        hit_ratio * 100.0
                    ),
                )
            } else {
                (
                    "cache_warm",
                    "Cache Warm".to_string(),
                    format!("Initial prefix warm ({total_tokens} tokens)"),
                )
            }
        } else if let Some(ver) =
            match_version_horizon(&mut parsed_versions, turn, prev_turn, point_n, prev_point_n)
        {
            version_num = ver.version;
            shifted_layers = ver.shifted_layers;
            let lbl = if ver.kind == "mcp_toggle" {
                match ver.version {
                    Some(v) => format!("MCP Toggle (v{v})"),
                    None => "MCP Toggle".to_string(),
                }
            } else {
                match ver.version {
                    Some(v) => format!("Prompt Patch (v{v})"),
                    None => "Prompt Patch".to_string(),
                }
            };
            (ver.kind, lbl, ver.summary)
        } else if compacted_flag
            || (prev_total > 0
                && total_tokens < prev_total
                && prev_total - total_tokens > prev_total / 7)
        {
            shifted_layers = vec!["messages".to_string()];
            let dropped = prev_total.saturating_sub(total_tokens);
            (
                "compaction_trim",
                "Compaction Trim".to_string(),
                format!("Context trimmed by {dropped} tokens ({prev_total} -> {total_tokens})"),
            )
        } else if unmeasured_cache {
            (
                "cache_warm",
                "Cache Warm".to_string(),
                format!("Cache telemetry unmeasured ({total_tokens} tokens)"),
            )
        } else if is_ttl_expired(ts_ms, prev_ts_ms, cache_read, prev_cache_read) {
            let gap_s = ts_ms
                .zip(prev_ts_ms)
                .map(|(now, prev)| now.saturating_sub(prev) / 1_000)
                .unwrap_or(0);
            shifted_layers = if categories.is_empty() {
                vec!["system_prompt".to_string(), "messages".to_string()]
            } else {
                categories.iter().map(|c| c.id.clone()).collect()
            };
            (
                "ttl_expired",
                "TTL Expired".to_string(),
                format!(
                    "Idle {gap_s}s (>{DEFAULT_CACHE_TTL_SECONDS}s TTL); cached tokens dropped {prev_cache_read} -> {cache_read}"
                ),
            )
        } else if prev_cache_read > 2_000 && cache_read < (prev_cache_read * 65) / 100 {
            shifted_layers = infer_bust_layers(&categories, cache_read);
            (
                "prefix_bust",
                "Prefix Bust".to_string(),
                format!("Cached prefix dropped {prev_cache_read} -> {cache_read} tokens"),
            )
        } else if cache_read == 0 {
            (
                "cache_warm",
                "Cache Warm".to_string(),
                format!("Cold repeat — cache still unwarmed ({total_tokens} tokens)"),
            )
        } else {
            (
                "cache_hit",
                "Cache Hit".to_string(),
                format!(
                    "{cache_read} cached / {total_tokens} total ({:.1}% hit)",
                    hit_ratio * 100.0
                ),
            )
        };

        let cache_write = explicit_cache_write
            .map(|cw| {
                if total_tokens > 0 {
                    cw.min(non_cached)
                } else {
                    cw
                }
            })
            .unwrap_or(if kind == "cache_hit" { 0 } else { non_cached });
        let uncached_input = non_cached.saturating_sub(cache_write);

        let bust_cost_usd = match kind {
            "prefix_bust" | "ttl_expired" | "mcp_toggle" | "prompt_patch" | "compaction_trim"
                if cache_write > 0 =>
            {
                Some(round6(
                    cache_write as f64 * price * CACHE_WRITE_MULTIPLIER / 1_000_000.0,
                ))
            }
            _ => None,
        };

        events.push(CacheTimelineEvent {
            seq,
            turn,
            ts_ms,
            kind: kind.to_string(),
            label,
            detail,
            total_tokens,
            cache_read,
            cache_write,
            uncached_input,
            hit_ratio,
            delta_cached,
            version: version_num,
            shifted_layers,
            bust_cost_usd,
        });

        prev_total = total_tokens;
        prev_cache_read = cache_read;
        prev_ts_ms = ts_ms;
        prev_turn = turn;
        prev_point_n = point_n;
    }

    let total_calls = events.len();
    let avg_hit_ratio = if total_calls > 0 {
        round4(events.iter().map(|e| e.hit_ratio).sum::<f64>() / total_calls as f64)
    } else {
        0.0
    };
    let latest_hit_ratio = events.last().map(|e| e.hit_ratio).unwrap_or(0.0);
    let total_cache_read: u64 = events.iter().map(|e| e.cache_read).sum();
    let total_cache_write: u64 = events.iter().map(|e| e.cache_write).sum();
    let bust_count = events.iter().filter(|e| e.kind == "prefix_bust").count();
    let ttl_expiry_count = events.iter().filter(|e| e.kind == "ttl_expired").count();
    let edit_horizon_count = events
        .iter()
        .filter(|e| matches!(e.kind.as_str(), "mcp_toggle" | "prompt_patch"))
        .count();
    let estimated_saved_usd =
        round6(total_cache_read as f64 * price * CACHE_SAVINGS_MULTIPLIER / 1_000_000.0);
    let estimated_bust_cost_usd =
        round6(events.iter().filter_map(|e| e.bust_cost_usd).sum::<f64>());

    let breakpoints = build_breakpoints(&categories, &events);

    CacheInspectorDoc {
        session_id: session_id.to_string(),
        agent: agent.to_string(),
        model: model.map(str::to_string),
        summary: CacheSummary {
            total_calls,
            avg_hit_ratio,
            latest_hit_ratio,
            total_cache_read,
            total_cache_write,
            bust_count,
            ttl_expiry_count,
            edit_horizon_count,
            estimated_saved_usd,
            estimated_bust_cost_usd,
            ttl_seconds: DEFAULT_CACHE_TTL_SECONDS,
        },
        breakpoints,
        events,
    }
}

/// Simulate the multi-turn USD trade-off of mutating the cached prefix by `delta_prefix_tokens`.
///
/// Turn 1 incurs a one-time cache-write burst (`1.25x`) on `new_prefix_tokens` against a baseline
/// steady cache read (`0.10x`) of `current_prefix_tokens`. Subsequent turns `2..=N` compare steady
/// cache reads of `new_prefix_tokens` vs `current_prefix_tokens`.
pub fn simulate_manipulation(
    current_prefix_tokens: u64,
    input_price_per_m: f64,
    req: &CacheSimRequest,
) -> CacheSimDoc {
    let price = effective_price(input_price_per_m);
    let horizon = req.turns_ahead.unwrap_or(10).clamp(1, 50);
    let new_prefix_tokens =
        (current_prefix_tokens as i128 + req.delta_prefix_tokens as i128).max(0) as u64;
    let effective_delta = new_prefix_tokens as i64 - current_prefix_tokens as i64;

    let label = req
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if effective_delta < 0 {
                format!("Trim {} prefix tokens", -effective_delta)
            } else if effective_delta > 0 {
                format!("Add {} prefix tokens", effective_delta)
            } else {
                "No prefix change (0 token delta)".to_string()
            }
        });

    let baseline_read_cost =
        current_prefix_tokens as f64 * price * CACHE_READ_MULTIPLIER / 1_000_000.0;
    let new_write_cost = new_prefix_tokens as f64 * price * CACHE_WRITE_MULTIPLIER / 1_000_000.0;
    let new_read_cost = new_prefix_tokens as f64 * price * CACHE_READ_MULTIPLIER / 1_000_000.0;

    let turn1_net_delta = if effective_delta == 0 {
        0.0
    } else {
        new_write_cost - baseline_read_cost
    };
    let one_turn_bust_cost_usd = round6(turn1_net_delta.max(0.0));
    let per_turn_steady_savings_usd = round6(baseline_read_cost - new_read_cost);

    // Exact integer-scaled break-even turn (avoids floating-point ceil drift).
    let break_even_turns = if effective_delta < 0 {
        let write_units = new_prefix_tokens as i128 * 125;
        let base_read_units = current_prefix_tokens as i128 * 10;
        let turn1_net_units = write_units - base_read_units;
        let savings_units = (current_prefix_tokens - new_prefix_tokens) as i128 * 10;
        if turn1_net_units <= 0 {
            Some(1)
        } else {
            let extra_turns = (turn1_net_units + savings_units - 1) / savings_units;
            u32::try_from(1 + extra_turns).ok()
        }
    } else {
        None
    };

    let mut turns = Vec::with_capacity(horizon as usize);
    let mut cumulative_delta = 0.0_f64;

    for t in 1..=horizon {
        let (modified_cost, cache_read, cache_write) = if t == 1 && effective_delta != 0 {
            (new_write_cost, 0, new_prefix_tokens)
        } else {
            (new_read_cost, new_prefix_tokens, 0)
        };
        cumulative_delta += modified_cost - baseline_read_cost;
        turns.push(CacheSimTurn {
            turn: t,
            baseline_cost_usd: round6(baseline_read_cost),
            modified_cost_usd: round6(modified_cost),
            cumulative_delta_usd: round6(cumulative_delta),
            cache_read,
            cache_write,
        });
    }

    let net_savings_over_horizon_usd = round6(-cumulative_delta);

    CacheSimDoc {
        label,
        current_prefix_tokens,
        new_prefix_tokens,
        delta_prefix_tokens: effective_delta,
        one_turn_bust_cost_usd,
        per_turn_steady_savings_usd,
        break_even_turns,
        net_savings_over_horizon_usd,
        turns,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classifies_warm_hit_bust_ttl_edits_and_compaction() {
        let view = json!({
            "origins": { "categories": "agent" },
            "latest": {
                "categories": [
                    { "id": "system_prompt", "label": "System Prompt", "tokens": 12000, "source": "measured" },
                    { "id": "mcp_tools", "label": "MCP Tools", "tokens": 8000, "source": "measured" },
                    { "id": "mcp_instructions", "label": "MCP Instructions", "tokens": 2000, "source": "estimated" },
                    { "id": "skills", "label": "Skills", "tokens": 1500, "source": "measured" },
                    { "id": "memory_files", "label": "Memory Files", "tokens": 1500, "source": "measured" },
                    { "id": "messages", "label": "Messages", "tokens": 25000, "source": "measured" },
                    { "id": "free_space", "label": "Free", "tokens": 150000, "kind": "free" }
                ]
            },
            "points": [
                // seq 0: initial warm
                { "turn": 1, "ts_ms": 1_000, "total": 25_000, "cache_read": 0 },
                // seq 1: steady cache hit
                { "turn": 2, "ts_ms": 30_000, "total": 30_000, "cache_read": 25_000 },
                // seq 2: MCP toggle via version horizon v2
                { "turn": 3, "ts_ms": 60_000, "total": 28_000, "cache_read": 12_000 },
                // seq 3: prompt patch via version horizon v3
                { "turn": 4, "ts_ms": 90_000, "total": 31_000, "cache_read": 4_000 },
                // seq 4: warm hit back up
                { "turn": 5, "ts_ms": 120_000, "total": 40_000, "cache_read": 31_000 },
                // seq 5: compaction trim (>15% drop)
                { "turn": 6, "ts_ms": 150_000, "total": 24_000, "cache_read": 18_000 },
                // seq 6: TTL expired (>300_000 ms gap and >40% cache_read drop)
                { "turn": 7, "ts_ms": 500_000, "total": 28_000, "cache_read": 2_000 },
                // seq 7: recovered hit
                { "turn": 8, "ts_ms": 530_000, "total": 34_000, "cache_read": 28_000 },
                // seq 8: unexplained prefix bust (prev > 2000 and <65% retained)
                { "turn": 9, "ts_ms": 560_000, "total": 36_000, "cache_read": 10_000 }
            ]
        });

        let versions = vec![
            json!({ "n": 1, "at_turn": 0, "reason": "start", "summary": "as started" }),
            json!({ "version": 2, "turn": 3, "summary": "Disabled github MCP server", "changes": { "mcp_off": ["github"] } }),
            json!({ "version": 3, "turn": 4, "summary": "Patched system prompt +2 lines", "changes": { "system_prompt": { "mode": "append", "lines": 2 } } }),
        ];

        let doc = analyze_context_view(
            "sess-1",
            "claude",
            Some("claude-sonnet-4-6"),
            &view,
            &versions,
            3.0,
        );

        assert_eq!(doc.session_id, "sess-1");
        assert_eq!(doc.agent, "claude");
        assert_eq!(doc.model.as_deref(), Some("claude-sonnet-4-6"));

        let kinds: Vec<&str> = doc.events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(
            kinds,
            vec![
                "cache_warm",
                "cache_hit",
                "mcp_toggle",
                "prompt_patch",
                "cache_hit",
                "compaction_trim",
                "ttl_expired",
                "cache_hit",
                "prefix_bust",
            ]
        );

        // Verify warm has cache_write but no bust_cost_usd.
        assert_eq!(doc.events[0].cache_write, 25_000);
        assert_eq!(doc.events[0].bust_cost_usd, None);

        // Verify steady hit has 0 cache_write and no bust_cost_usd.
        assert_eq!(doc.events[1].cache_write, 0);
        assert_eq!(doc.events[1].bust_cost_usd, None);

        // Verify version alignment and shifted_layers.
        assert_eq!(doc.events[2].version, Some(2));
        assert!(doc.events[2]
            .shifted_layers
            .contains(&"mcp_tools".to_string()));
        assert_eq!(doc.events[2].cache_write, 16_000);
        assert!(doc.events[2].bust_cost_usd.unwrap() > 0.0);

        assert_eq!(doc.events[3].version, Some(3));
        assert!(doc.events[3]
            .shifted_layers
            .contains(&"system_prompt".to_string()));

        // Verify summary counters.
        assert_eq!(doc.summary.total_calls, 9);
        assert_eq!(doc.summary.bust_count, 1);
        assert_eq!(doc.summary.ttl_expiry_count, 1);
        assert_eq!(doc.summary.edit_horizon_count, 2);
        assert_eq!(doc.summary.ttl_seconds, 300);

        // Verify saved USD = total_cache_read * 3.0 * 0.90 / 1e6.
        let expected_cache_read: u64 =
            25_000 + 12_000 + 4_000 + 31_000 + 18_000 + 2_000 + 28_000 + 10_000;
        assert_eq!(doc.summary.total_cache_read, expected_cache_read);
        let expected_saved = round6(expected_cache_read as f64 * 3.0 * 0.90 / 1_000_000.0);
        assert_eq!(doc.summary.estimated_saved_usd, expected_saved);

        // Verify breakpoints exclude free_space and mark mutable layers accurately.
        assert_eq!(doc.breakpoints.len(), 6);
        for bp in &doc.breakpoints {
            let expected_mutable = matches!(
                bp.id.as_str(),
                "system_prompt" | "mcp_tools" | "mcp_instructions" | "skills" | "memory_files"
            );
            assert_eq!(
                bp.mutable, expected_mutable,
                "mutable mismatch for {}",
                bp.id
            );
        }
        // Last event was prefix_bust with cache_read=10_000 (< system_prompt 12_000), so all prefix layers cascade-invalidated.
        assert_eq!(doc.breakpoints[0].status, "invalidated");
        assert_eq!(doc.breakpoints[1].status, "invalidated");
    }

    #[test]
    fn first_call_with_cache_read_is_cache_hit() {
        let view = json!({
            "series": [
                { "turn": 1, "t": 1_700_000_000_000u64, "total": 20_000, "cache_read": 15_000 }
            ]
        });
        let doc = analyze_context_view("sess-resumed", "claude", None, &view, &[], 0.0);
        assert_eq!(doc.events.len(), 1);
        assert_eq!(doc.events[0].kind, "cache_hit");
        assert_eq!(doc.events[0].hit_ratio, 0.75);
        assert_eq!(doc.summary.latest_hit_ratio, 0.75);
    }

    #[test]
    fn supports_series_and_embedded_versions_with_cascade_breakpoints() {
        let view = json!({
            "latest": {
                "categories": [
                    { "id": "system_prompt", "name": "System", "tokens": 10_000 },
                    { "id": "mcp_tools", "name": "MCP", "tokens": 10_000 },
                    { "id": "messages", "name": "Messages", "tokens": 10_000 }
                ]
            },
            "series": [
                { "n": 1, "turn": 1, "t": 1_700_000_000u64, "total": 30_000, "cache_read": 0 },
                { "n": 2, "turn": 2, "t": 1_700_000_030u64, "total": 30_000, "cache_read": 25_000 }
            ],
            "versions": []
        });
        let doc = analyze_context_view("s2", "claude", None, &view, &[], 3.0);
        assert_eq!(doc.events[0].ts_ms, Some(1_700_000_000_000));
        assert_eq!(doc.events[1].kind, "cache_hit");
        assert_eq!(doc.breakpoints[0].status, "cached");
        assert_eq!(doc.breakpoints[1].status, "cached");
        assert_eq!(doc.breakpoints[2].status, "volatile");
    }

    #[test]
    fn simulate_trim_computes_exact_break_even_and_savings() {
        // 100k prefix, trim 50k -> 50k prefix at $3/M:
        // baseline read/turn = 100k * 3 * 0.10 / 1e6 = $0.030
        // turn 1 write = 50k * 3 * 1.25 / 1e6 = $0.1875 -> bust delta = $0.1575
        // steady read/turn = 50k * 3 * 0.10 / 1e6 = $0.015 -> steady savings = $0.015/turn
        // break-even: 0.1575 / 0.015 = 10.5 -> 11 extra turns -> turn 12!
        let req = CacheSimRequest {
            delta_prefix_tokens: -50_000,
            turns_ahead: Some(15),
            label: Some("Disable unused MCPs".into()),
        };
        let sim = simulate_manipulation(100_000, 3.0, &req);

        assert_eq!(sim.label, "Disable unused MCPs");
        assert_eq!(sim.current_prefix_tokens, 100_000);
        assert_eq!(sim.new_prefix_tokens, 50_000);
        assert_eq!(sim.delta_prefix_tokens, -50_000);
        assert_eq!(sim.one_turn_bust_cost_usd, 0.1575);
        assert_eq!(sim.per_turn_steady_savings_usd, 0.015);
        assert_eq!(sim.break_even_turns, Some(12));
        assert_eq!(sim.turns.len(), 15);

        // Turn 11 cumulative delta is still positive (+0.0075); Turn 12 crosses <= 0 (-0.0075).
        assert!(sim.turns[10].cumulative_delta_usd > 0.0);
        assert!(sim.turns[11].cumulative_delta_usd <= 0.0);
        assert_eq!(sim.turns[0].cache_write, 50_000);
        assert_eq!(sim.turns[0].cache_read, 0);
        assert_eq!(sim.turns[1].cache_write, 0);
        assert_eq!(sim.turns[1].cache_read, 50_000);

        // Over 15 turns: 14 steady savings * 0.015 - 0.1575 = 0.210 - 0.1575 = $0.0525 net savings.
        assert_eq!(sim.net_savings_over_horizon_usd, 0.0525);
    }

    #[test]
    fn simulate_addition_never_breaks_even_and_clamps_horizon_and_default_price() {
        let req = CacheSimRequest {
            delta_prefix_tokens: 10_000,
            turns_ahead: Some(999),
            label: None,
        };
        // Price <= 0.0 defaults to 3.0; turns_ahead clamps to 50.
        let sim = simulate_manipulation(40_000, 0.0, &req);
        assert_eq!(sim.turns.len(), 50);
        assert_eq!(sim.new_prefix_tokens, 50_000);
        assert_eq!(sim.break_even_turns, None);
        assert!(sim.per_turn_steady_savings_usd < 0.0);
        assert!(sim.net_savings_over_horizon_usd < 0.0);
        assert!(sim.label.contains("Add 10000"));
    }

    #[test]
    fn simulate_total_trim_breaks_even_on_turn_one() {
        let req = CacheSimRequest {
            delta_prefix_tokens: -200_000,
            turns_ahead: None, // defaults to 10
            label: None,
        };
        let sim = simulate_manipulation(50_000, 3.0, &req);
        assert_eq!(sim.turns.len(), 10);
        assert_eq!(sim.new_prefix_tokens, 0);
        assert_eq!(sim.delta_prefix_tokens, -50_000);
        assert_eq!(sim.one_turn_bust_cost_usd, 0.0);
        assert_eq!(sim.break_even_turns, Some(1));
        assert!(sim.net_savings_over_horizon_usd > 0.0);
    }

    #[test]
    fn serde_roundtrip_for_inspector_and_sim_docs() {
        let view = json!({
            "points": [{ "turn": 1, "total": 10_000, "cache_read": 0 }],
            "latest": { "categories": [{ "id": "system_prompt", "label": "System", "tokens": 10_000 }] }
        });
        let doc = analyze_context_view("s", "claude", Some("opus"), &view, &[], 15.0);
        let json_str = serde_json::to_string(&doc).expect("serialize CacheInspectorDoc");
        let back: CacheInspectorDoc =
            serde_json::from_str(&json_str).expect("deserialize CacheInspectorDoc");
        assert_eq!(doc, back);

        let sim = simulate_manipulation(
            80_000,
            3.0,
            &CacheSimRequest {
                delta_prefix_tokens: -20_000,
                turns_ahead: Some(5),
                label: None,
            },
        );
        let sim_str = serde_json::to_string(&sim).expect("serialize CacheSimDoc");
        let sim_back: CacheSimDoc =
            serde_json::from_str(&sim_str).expect("deserialize CacheSimDoc");
        assert_eq!(sim, sim_back);
    }

    #[test]
    fn handles_empty_view_small_prefix_threshold_and_explicit_compacted_flag() {
        let empty = analyze_context_view("empty", "codex", None, &json!({}), &[], 3.0);
        assert_eq!(empty.summary.total_calls, 0);
        assert_eq!(empty.summary.avg_hit_ratio, 0.0);
        assert_eq!(empty.summary.latest_hit_ratio, 0.0);
        assert_eq!(empty.summary.ttl_seconds, 300);
        assert!(empty.events.is_empty());
        assert!(empty.breakpoints.is_empty());

        // prev_cache_read <= 2000 should NOT classify as prefix_bust even if it drops to 0.
        // explicit trimmed: true should classify as compaction_trim even with <15% drop.
        let view = json!({
            "points": [
                { "turn": 1, "ts_ms": 1_000, "total": 2_000, "cache_read": 1_800 },
                { "turn": 2, "ts_ms": 2_000, "total": 2_200, "cache_read": 500 },
                { "turn": 3, "ts_ms": 3_000, "total": 2_100, "cache_read": 500, "trimmed": true }
            ]
        });
        let doc = analyze_context_view("edge", "claude", None, &view, &[], 3.0);
        assert_eq!(doc.events[0].kind, "cache_hit");
        assert_eq!(doc.events[1].kind, "cache_hit");
        assert_eq!(doc.events[2].kind, "compaction_trim");
        assert_eq!(doc.summary.bust_count, 0);
    }

    #[test]
    fn version_horizon_at_point_attributes_strictly_after_at_point() {
        let view = json!({
            "series": [
                { "n": 1, "turn": 1, "total": 20_000, "cache_read": 0 },
                { "n": 2, "turn": 2, "total": 22_000, "cache_read": 20_000 },
                { "n": 3, "turn": 3, "total": 24_000, "cache_read": 22_000 },
                { "n": 4, "turn": 4, "total": 26_000, "cache_read": 24_000 },
                { "n": 5, "turn": 5, "total": 28_000, "cache_read": 26_000 },
                { "n": 6, "turn": 6, "total": 25_000, "cache_read": 10_000 }
            ]
        });
        let versions = vec![json!({
            "n": 2,
            "at_point": 5,
            "summary": "Disabled github MCP",
            "changes": { "mcp_off": ["github"] }
        })];

        let doc = analyze_context_view("horizon", "claude", None, &view, &versions, 3.0);
        assert_eq!(doc.events.len(), 6);
        // Call n=5 (index 4) occurred BEFORE version v2 took effect; n=6 (index 5) gets it.
        assert_eq!(doc.events[4].version, None);
        assert_eq!(doc.events[4].kind, "cache_hit");
        assert_eq!(doc.events[5].version, Some(2));
        assert_eq!(doc.events[5].kind, "mcp_toggle");
    }

    #[test]
    fn token_accounting_sums_to_total_across_warm_hit_and_bust() {
        let view = json!({
            "points": [
                // warm (no explicit cache_write)
                { "turn": 1, "ts_ms": 1_000, "total": 25_000, "cache_read": 0 },
                // hit (no explicit cache_write)
                { "turn": 2, "ts_ms": 10_000, "total": 30_000, "cache_read": 24_000 },
                // bust (no explicit cache_write)
                { "turn": 3, "ts_ms": 20_000, "total": 32_000, "cache_read": 8_000 },
                // hit with explicit cache_write within non_cached
                { "turn": 4, "ts_ms": 30_000, "total": 35_000, "cache_read": 20_000, "cache_write": 10_000 },
                // bust with oversized explicit cache_write (clamped to non_cached)
                { "turn": 5, "ts_ms": 40_000, "total": 36_000, "cache_read": 6_000, "cache_write": 99_000 }
            ]
        });

        let doc = analyze_context_view("acct", "claude", None, &view, &[], 3.0);
        assert_eq!(doc.events[0].kind, "cache_warm");
        assert_eq!(doc.events[0].cache_write, 25_000);
        assert_eq!(doc.events[0].uncached_input, 0);

        assert_eq!(doc.events[1].kind, "cache_hit");
        assert_eq!(doc.events[1].cache_write, 0);
        assert_eq!(doc.events[1].uncached_input, 6_000);

        assert_eq!(doc.events[2].kind, "prefix_bust");
        assert_eq!(doc.events[2].cache_write, 24_000);
        assert_eq!(doc.events[2].uncached_input, 0);

        assert_eq!(doc.events[3].cache_write, 10_000);
        assert_eq!(doc.events[3].uncached_input, 5_000);

        assert_eq!(doc.events[4].cache_write, 30_000);
        assert_eq!(doc.events[4].uncached_input, 0);

        for ev in &doc.events {
            assert_eq!(
                ev.cache_read + ev.cache_write + ev.uncached_input,
                ev.total_tokens,
                "token invariant failed on seq {} ({})",
                ev.seq,
                ev.kind
            );
        }
    }

    #[test]
    fn unmeasured_and_cold_repeat_calls_are_never_classified_as_cache_hit() {
        let unmeasured_view = json!({
            "points": [
                { "turn": 1, "ts_ms": 1_000, "total": 12_000, "cache_read": null },
                { "turn": 2, "ts_ms": 10_000, "total": 14_000, "cache_read": null },
                { "turn": 3, "ts_ms": 20_000, "total": 16_000 }
            ]
        });
        let unmeasured_doc =
            analyze_context_view("unmeasured", "codex", None, &unmeasured_view, &[], 3.0);
        assert_eq!(unmeasured_doc.events.len(), 3);
        for ev in &unmeasured_doc.events {
            assert_eq!(ev.kind, "cache_warm");
            assert!(
                ev.detail.to_ascii_lowercase().contains("unmeasured"),
                "expected unmeasured detail, got {:?}",
                ev.detail
            );
            assert_ne!(ev.kind, "cache_hit");
        }

        let cold_repeat_view = json!({
            "points": [
                { "turn": 1, "ts_ms": 1_000, "total": 22_000, "cache_read": 0 },
                { "turn": 2, "ts_ms": 10_000, "total": 24_000, "cache_read": 0 },
                { "turn": 3, "ts_ms": 20_000, "total": 26_000, "cache_read": 0 }
            ]
        });
        let cold_doc = analyze_context_view("cold", "claude", None, &cold_repeat_view, &[], 3.0);
        assert_eq!(cold_doc.events.len(), 3);
        for ev in &cold_doc.events {
            assert_eq!(ev.kind, "cache_warm");
            assert_ne!(ev.kind, "cache_hit");
        }
    }

    #[test]
    fn simulate_zero_delta_keeps_turn_one_warm_with_zero_penalty() {
        let req = CacheSimRequest {
            delta_prefix_tokens: 0,
            turns_ahead: Some(8),
            label: None,
        };
        let sim = simulate_manipulation(50_000, 3.0, &req);
        assert_eq!(sim.current_prefix_tokens, 50_000);
        assert_eq!(sim.new_prefix_tokens, 50_000);
        assert_eq!(sim.delta_prefix_tokens, 0);
        assert_eq!(sim.one_turn_bust_cost_usd, 0.0);
        assert_eq!(sim.per_turn_steady_savings_usd, 0.0);
        assert_eq!(sim.break_even_turns, None);
        assert_eq!(sim.net_savings_over_horizon_usd, 0.0);
        assert!(!sim.net_savings_over_horizon_usd.is_sign_negative());
        assert_eq!(sim.turns.len(), 8);
        for t in &sim.turns {
            assert_eq!(t.modified_cost_usd, t.baseline_cost_usd);
            assert_eq!(t.cumulative_delta_usd, 0.0);
            assert_eq!(t.cache_write, 0);
            assert_eq!(t.cache_read, 50_000);
        }
    }

    #[test]
    fn cold_start_and_partial_hit_reserve_volatile_for_turn_layers() {
        let cold_view = json!({
            "latest": {
                "categories": [
                    { "id": "system_prompt", "label": "System", "tokens": 10_000 },
                    { "id": "mcp_tools", "label": "MCP", "tokens": 8_000 },
                    { "id": "messages", "label": "Messages", "tokens": 12_000 }
                ]
            },
            "points": [
                { "turn": 1, "total": 30_000, "cache_read": 0 }
            ]
        });
        let cold_doc = analyze_context_view("cold-bp", "claude", None, &cold_view, &[], 3.0);
        assert_eq!(cold_doc.breakpoints[0].status, "uncached");
        assert_eq!(cold_doc.breakpoints[1].status, "uncached");
        assert_eq!(cold_doc.breakpoints[2].status, "volatile");

        let partial_view = json!({
            "latest": {
                "categories": [
                    { "id": "system_prompt", "label": "System", "tokens": 10_000 },
                    { "id": "mcp_tools", "label": "MCP", "tokens": 8_000 },
                    { "id": "messages", "label": "Messages", "tokens": 12_000 }
                ]
            },
            "points": [
                { "turn": 1, "total": 30_000, "cache_read": 12_000 }
            ]
        });
        let partial_doc =
            analyze_context_view("partial-bp", "claude", None, &partial_view, &[], 3.0);
        assert_eq!(partial_doc.breakpoints[0].status, "cached");
        assert_eq!(partial_doc.breakpoints[1].status, "uncached");
        assert_eq!(partial_doc.breakpoints[2].status, "volatile");
    }

    #[test]
    fn multi_edit_and_pre_turn_one_versions_never_leak_onto_later_cache_hits() {
        let view = json!({
            "points": [
                { "n": 1, "turn": 1, "ts_ms": 1_000, "total": 20_000, "cache_read": 0 },
                { "n": 2, "turn": 2, "ts_ms": 10_000, "total": 22_000, "cache_read": 19_500 },
                { "n": 3, "turn": 3, "ts_ms": 20_000, "total": 24_000, "cache_read": 21_500 },
                { "n": 4, "turn": 4, "ts_ms": 30_000, "total": 25_000, "cache_read": 23_000 },
                { "n": 5, "turn": 5, "ts_ms": 40_000, "total": 26_000, "cache_read": 24_500 },
                { "n": 6, "turn": 6, "ts_ms": 50_000, "total": 24_000, "cache_read": 6_000 },
                { "n": 7, "turn": 7, "ts_ms": 60_000, "total": 25_000, "cache_read": 23_500 }
            ]
        });
        let versions = vec![
            // Pre-Turn-1 edit (at_point: 0) must not leak onto n = 2
            json!({
                "n": 1,
                "reason": "apply",
                "at_point": 0,
                "changes": { "system_prompt": { "mode": "append" } },
                "summary": "pre-start prompt tweak"
            }),
            // Two edits between n = 5 and n = 6 must both resolve onto n = 6, never spilling to n = 7
            json!({
                "n": 2,
                "reason": "apply",
                "at_point": 5,
                "changes": { "mcp_off": ["github"] },
                "summary": "disabled github MCP"
            }),
            json!({
                "n": 3,
                "reason": "apply",
                "at_point": 5,
                "changes": { "system_prompt": { "mode": "replace" } },
                "summary": "trimmed system prompt"
            }),
        ];

        let doc = analyze_context_view("no-leak", "claude", None, &view, &versions, 3.0);
        assert_eq!(doc.events.len(), 7);
        assert_eq!(doc.events[0].kind, "cache_warm");
        // n = 2 is a clean cache hit (pre-Turn-1 edit did not leak)
        assert_eq!(doc.events[1].kind, "cache_hit");
        assert_eq!(doc.events[1].version, None);
        // n = 6 attributes latest version v3 with merged shifted layers from v2 + v3
        assert_eq!(doc.events[5].kind, "prompt_patch");
        assert_eq!(doc.events[5].version, Some(3));
        assert!(doc.events[5]
            .shifted_layers
            .contains(&"mcp_tools".to_string()));
        assert!(doc.events[5]
            .shifted_layers
            .contains(&"system_prompt".to_string()));
        // n = 7 is a clean cache hit (v3 did not spill over)
        assert_eq!(doc.events[6].kind, "cache_hit");
        assert_eq!(doc.events[6].version, None);
        assert_eq!(doc.summary.edit_horizon_count, 1);
    }

    #[test]
    fn small_prefix_cold_repeat_is_never_cache_hit() {
        let view = json!({
            "points": [
                { "n": 1, "turn": 1, "ts_ms": 1_000, "total": 800, "cache_read": 0 },
                { "n": 2, "turn": 2, "ts_ms": 5_000, "total": 1_100, "cache_read": 0 }
            ]
        });
        let doc = analyze_context_view("small-cold", "claude", None, &view, &[], 3.0);
        assert_eq!(doc.events[0].kind, "cache_warm");
        assert_eq!(doc.events[1].kind, "cache_warm");
        assert_ne!(doc.events[1].kind, "cache_hit");
    }
}
