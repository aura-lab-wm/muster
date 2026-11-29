//! Deterministic prompt-cache analysis and what-if simulation.
//!
//! Pure, side-effect-free inspection over an Muster session's context view (`series`/`points`,
//! `latest.categories` and `versions`), so the CLI (`muster cache`), the HTTP API and the web view
//! show ONE classification of every API call: the web view shows this document and classifies
//! nothing itself. A call is a cache warm, hit, prefix bust, TTL expiry, edit horizon (an MCP toggle
//! or a prompt or skill patch), compaction trim, or a call whose cache use is not reported.
//!
//! It says only what the data supports:
//! * a count the agent does not report stays `None` (`null` in JSON): never a 0, and never a
//!   number made from the others (an agent that reports no cache writes has unknown writes, not
//!   "the rest of its input");
//! * a cost needs its counts, the model's prices ([`crate::cache_prices`], the one table: nothing
//!   here holds a price) and, for a write, the lifetime it bought. Without a price it is `None`;
//!   when only the lifetime is not reported, the write is priced at the provider's short-lifetime
//!   rate and the cost is marked `estimated`;
//! * a layer's cache status is given only where the latest call's totals decide it, whatever the
//!   order of the layers in the request (Claude Code does not document it for all of them);
//! * deferred tools are no part of the prefix (Anthropic: "Deferred tools are not included in the
//!   system-prompt prefix"; a discovered one is appended to the messages): they are listed apart.

use crate::cache_prices::{self, ModelRow, PriceInfo, Provider};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A cache read that drops below this percentage of the previous call's, after an idle gap longer
/// than the lifetime of the cached entries, is a TTL expiry.
const TTL_DROP_PCT: u64 = 60;
/// A cache read that drops below this percentage of the previous call's (when that one read more
/// than [`BUST_MIN_PREV_READ`] tokens) is a prefix bust.
const BUST_DROP_PCT: u64 = 65;
const BUST_MIN_PREV_READ: u64 = 2_000;
/// An edit horizon kept the cached prefix when the call's read reaches the previous call's read plus
/// write, less this many tokens. Anthropic reads the longest cached prefix up to a breakpoint, so an
/// untouched prefix reads back exactly (a real Claude Code session read 87,483 after 86,232 read and
/// 1,251 written); the slack only absorbs a report that rounds.
const KEPT_SLACK: u64 = 32;
/// The longest projection of the simulator, in turns (its table has at most this many rows).
pub const MAX_SIM_TURNS: u32 = 50;
/// The projection when the request names none.
const DEFAULT_SIM_TURNS: u32 = 10;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheTimelineEvent {
    pub seq: usize,
    pub turn: usize,
    pub ts_ms: Option<u64>,
    /// `cache_warm` | `cache_hit` | `prefix_bust` | `ttl_expired` | `mcp_toggle` | `prompt_patch`
    /// | `compaction_trim` | `unreported` (the agent reported no cache read for the call).
    pub kind: String,
    pub label: String,
    pub detail: String,
    /// The call's context (`context_used`): its whole input, and its output for an agent whose
    /// context counts it (Codex).
    pub total_tokens: u64,
    /// Of the call's input: read from the cache, written to it, and of the writes the one-hour
    /// (Anthropic) part, and the uncached rest, as the agent reports them for the call. `None`: not
    /// reported (never a 0 standing in, never imputed).
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
    pub cache_write_1h: Option<u64>,
    pub uncached_input: Option<u64>,
    /// `cache_read / total_tokens`; `None` when the read is not reported.
    pub hit_ratio: Option<f64>,
    /// This call's cache read less the previous call's; `None` when either is not reported.
    pub delta_cached: Option<i64>,
    /// The lifetime of the cache entries after this call, in seconds, from the reported 5-minute /
    /// 1-hour split of its writes (or of the last call that wrote); `None`: not reported.
    pub ttl_seconds: Option<u64>,
    pub version: Option<u64>,
    /// For an edit horizon (`mcp_toggle`, `prompt_patch`): the layers the context version edited,
    /// as the version names them. For a compaction, the layers it trimmed. Whether the edit reached
    /// the cached prefix is [`Self::prefix_kept`], from the measured counts.
    pub shifted_layers: Vec<String>,
    /// For an edit horizon only: whether this call still read the whole prefix the previous call left
    /// cached (that call's read plus its write), so the edit did not reach the cached prefix.
    /// `None` for other calls, and when a count it needs is not reported.
    #[serde(default)]
    pub prefix_kept: Option<bool>,
    /// What this call's cache writes cost at the full write price; `None` when its writes or the
    /// model's prices are unknown.
    pub write_cost_usd: Option<f64>,
    /// `write_cost_usd` used an assumed lifetime (the provider's short one) or estimated rates.
    pub cost_estimated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheLayerBreakpoint {
    pub id: String,
    pub label: String,
    pub tokens: u64,
    /// Of the layers sent with the request (deferred tools are not: 0 for them).
    pub share_pct: f64,
    pub mutable: bool,
    /// What the latest call's totals decide: `cached` (it read at least the whole prefix),
    /// `uncached` (it read nothing from the cache), `partial` (it read part of the prefix: which
    /// layers, the totals cannot tell), `changed` (a context edit changed it), `volatile` (the
    /// conversation, which grows every call), `deferred` (not part of the prefix) or `unmeasured`.
    pub status: String,
    pub source: String,
    /// Part of the cacheable prefix (deferred tools and the conversation are not).
    pub in_prefix: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheSummary {
    pub total_calls: usize,
    /// Calls (with a context) that reported their cache read, and their writes.
    pub calls_with_reads: usize,
    pub calls_with_writes: usize,
    /// TOKEN-WEIGHTED hit ratio: the tokens read from the cache over all the context tokens of the
    /// calls that reported a read (not a mean of per-call ratios). `None`: no call reported one.
    pub hit_ratio: Option<f64>,
    pub latest_hit_ratio: Option<f64>,
    /// Sums over the calls that reported them; `None`: no call did.
    pub total_cache_read: Option<u64>,
    pub total_cache_write: Option<u64>,
    pub total_cache_write_1h: Option<u64>,
    pub bust_count: usize,
    pub ttl_expiry_count: usize,
    pub edit_horizon_count: usize,
    /// Cache reads x (input price - read price): what the reads saved against paying for the same
    /// tokens as uncached input. `None`: a call's read or the model's prices are unknown.
    pub read_savings_usd: Option<f64>,
    /// Cache writes x (write price - input price), each write at the price of the lifetime it
    /// bought: what the writes cost above uncached input. `None`: a call's writes are not
    /// reported, or the prices are unknown.
    pub write_premium_usd: Option<f64>,
    /// Net cache benefit = read savings - write premium: what the cache saved against sending every
    /// input token uncached. `None` when either part is unknown.
    pub net_benefit_usd: Option<f64>,
    /// The full write price of the cache writes of the calls right after a disruption (a bust, a
    /// TTL expiry, a context edit or a compaction): what writing the cache again cost. `None`: such
    /// a call's writes, or the prices, are unknown.
    pub rewrite_cost_usd: Option<f64>,
    /// A cost above used an assumed lifetime or estimated rates.
    pub costs_estimated: bool,
    /// The lifetime of the cache entries after the latest call (see the events); `None`: not
    /// reported.
    pub ttl_seconds: Option<u64>,
    /// The cacheable prefix: the layers sent before the conversation, deferred tools excluded.
    pub prefix_tokens: u64,
    /// Deferred tools, listed apart: not part of the prefix.
    pub deferred_tokens: u64,
    pub pricing: PriceInfo,
    /// How each figure above is defined, and what it assumes.
    pub definitions: Vec<String>,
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
    /// The layer the change is in (`mcp_tools`, `system_prompt`, ...). `None`: the change is taken
    /// to be at the start of the request, so all of it is written again.
    #[serde(default)]
    pub layer: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheSimTurn {
    pub turn: u32,
    pub baseline_cost_usd: f64,
    pub modified_cost_usd: f64,
    pub cumulative_delta_usd: f64,
    /// Tokens read from and written to the cache in the changed case.
    pub cache_read: u64,
    pub cache_write: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CacheSimDoc {
    pub label: String,
    /// The layer the change was applied to (`None`: the start of the request).
    pub layer: Option<String>,
    /// The part of the request it is taken to be in: `tools`, `system`, `messages` or `start`.
    pub group: String,
    pub current_prefix_tokens: u64,
    pub new_prefix_tokens: u64,
    pub delta_prefix_tokens: i64,
    /// The conversation after the prefix: written again with the part of the prefix after the
    /// change.
    pub conversation_tokens: u64,
    /// Tokens before the changed part: still read from the cache on the turn after the change.
    pub kept_cached_tokens: u64,
    /// Tokens from the changed part on, the conversation included: written on that turn.
    pub rewritten_tokens: u64,
    pub priced_as: String,
    /// $ per million tokens.
    pub input_price_per_m: f64,
    pub read_price_per_m: f64,
    pub write_price_per_m: f64,
    /// The lifetime the rewrite is priced for, in seconds.
    pub write_ttl_seconds: u64,
    pub one_turn_bust_cost_usd: f64,
    pub per_turn_steady_savings_usd: f64,
    /// The first turn whose cumulative cost is no higher than without the change (it may lie
    /// beyond the projected turns). `None`: never (the prefix grew, or nothing changed).
    pub break_even_turns: Option<u64>,
    pub net_savings_over_horizon_usd: f64,
    /// At most [`MAX_SIM_TURNS`] rows.
    pub turns: Vec<CacheSimTurn>,
    /// What the projection assumes, in words.
    pub assumptions: Vec<String>,
    /// A price above used an assumed lifetime or estimated rates.
    pub estimated: bool,
}

/// The prices an analysis uses: the session model's row of the price table, if it has one.
#[derive(Debug, Clone)]
pub struct Pricing {
    /// The row in force today: for a caller with no call time (the simulator, the prices shown).
    pub row: Option<&'static ModelRow>,
    pub info: PriceInfo,
    model: Option<String>,
}

impl Pricing {
    pub fn of(model: Option<&str>) -> Pricing {
        Pricing {
            row: model.and_then(cache_prices::lookup),
            info: PriceInfo::of(model),
            model: model.map(str::to_string),
        }
    }

    /// The row in force when a call was made, from its own epoch timestamp (a model whose price
    /// changed on a known date has a row per period); a call with no epoch time is priced by
    /// [`Pricing::row`], today's.
    pub fn row_at(&self, ts_ms: Option<u64>) -> Option<&'static ModelRow> {
        match (self.model.as_deref(), cache_prices::epoch_ms(ts_ms)) {
            (Some(m), Some(t)) => cache_prices::lookup_at(m, t),
            _ => self.row,
        }
    }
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
    /// Deferred tools (`kind: "deferred"`, `mcp_tools_deferred`): not part of the prefix.
    deferred: bool,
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

/// Deferred tools: listed by the agent, sent with no request until the model looks one up.
fn is_deferred(id: &str, kind: &str) -> bool {
    kind == "deferred" || id.ends_with("_deferred")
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
            // `"aura"`: what muster wrote before the rename; still read.
            Some("estimated" | "muster" | "aura" | "est") => "estimated",
            _ => default_source,
        }
        .to_string();
        let mutable = is_mutable_layer(&id);
        let deferred = is_deferred(&id, kind);
        out.push(RawCategory {
            id,
            label,
            tokens,
            mutable,
            source,
            deferred,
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

/// Pico-dollars (signed: a difference may be negative) as dollars.
fn usd(pico: i128) -> f64 {
    pico as f64 / 1e12
}

fn pct(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 / whole as f64 * 100.0
    }
}

/// A call right after which the cache had to be written again.
fn is_disruption(kind: &str) -> bool {
    matches!(
        kind,
        "prefix_bust" | "ttl_expired" | "mcp_toggle" | "prompt_patch" | "compaction_trim"
    )
}

fn is_edit(kind: &str) -> bool {
    matches!(kind, "mcp_toggle" | "prompt_patch")
}

/// The lifetime of the cache entries after a call that wrote `write` tokens, `write_1h` of them for
/// an hour (Anthropic's split), given the lifetime before it. A call that writes nothing leaves the
/// entries as they were (a read refreshes an entry for its own lifetime); writes whose split is not
/// reported, or writes not reported, leave the lifetime unknown.
fn ttl_after(write: Option<u64>, write_1h: Option<u64>, before: Option<u64>) -> Option<u64> {
    let (short, long) = Provider::Anthropic.ttls();
    match (write, write_1h) {
        (Some(0), _) => before,
        (Some(_), Some(h)) => Some(if h > 0 { long } else { short }),
        _ => None,
    }
}

fn ttl_words(seconds: u64) -> String {
    match seconds {
        s if s % 3_600 == 0 => format!("{}-hour", s / 3_600),
        s if s % 60 == 0 => format!("{}-minute", s / 60),
        s => format!("{s}-second"),
    }
}

/// One call's costs in pico-dollars: its cache writes at the full write price, their premium over
/// uncached input, and what its reads saved against uncached input. A part whose counts are not
/// reported is `None`.
#[derive(Debug, Clone, Copy, Default)]
struct CallCosts {
    write: Option<i128>,
    premium: Option<i128>,
    savings: Option<i128>,
    /// A write was priced at an assumed lifetime, or the rates are estimates.
    estimated: bool,
}

fn call_costs(row: &ModelRow, ev: &CacheTimelineEvent) -> CallCosts {
    // the call's context picks the rates of a model priced by prompt length (Haiku 5.5, Grok, OpenAI)
    let r = row.rates_for(ev.total_tokens);
    let mut estimated = row.provider.always_estimated();
    let split = ev.cache_write.map(|w| match ev.cache_write_1h {
        Some(h) if row.provider.reports_ttl() => (w - h.min(w), h.min(w)),
        _ => {
            // the lifetime is not reported: priced at the provider's short (default) one (a
            // provider with no write lifetimes charges the input rate whichever it was)
            if w > 0 && row.provider.lifetimes_stated() {
                estimated = true;
            }
            (w, 0)
        }
    });
    let px = |n: u64, rate: u64| n as i128 * rate as i128;
    let write = split.map(|(short, long)| px(short, r.write_short) + px(long, r.write_long));
    CallCosts {
        write,
        premium: split
            .zip(write)
            .map(|((short, long), w)| w - px(short + long, r.input)),
        savings: ev.cache_read.map(|n| px(n, r.input) - px(n, r.cache_read)),
        estimated,
    }
}

fn unreported_call(total: u64) -> (&'static str, String, String) {
    (
        "unreported",
        "Not reported".to_string(),
        format!("The agent reported no cache read for this call ({total} tokens of context)"),
    )
}

fn build_breakpoints(
    categories: &[RawCategory],
    events: &[CacheTimelineEvent],
) -> Vec<CacheLayerBreakpoint> {
    let sent: u64 = categories
        .iter()
        .filter(|c| !c.deferred)
        .map(|c| c.tokens)
        .sum();
    let prefix: u64 = categories
        .iter()
        .filter(|c| !c.deferred && !is_turn_layer(&c.id))
        .map(|c| c.tokens)
        .sum();
    let latest = events.last();
    categories
        .iter()
        .map(|cat| {
            let in_prefix = !cat.deferred && !is_turn_layer(&cat.id);
            let share_pct = if cat.deferred || sent == 0 {
                0.0
            } else {
                round4(cat.tokens as f64 / sent as f64 * 100.0)
            };
            let status = match latest {
                _ if cat.deferred => "deferred",
                None => "unmeasured",
                Some(_) if cat.tokens == 0 && cat.source == "estimated" => "unmeasured",
                Some(_) if is_turn_layer(&cat.id) => "volatile",
                Some(ev) if is_edit(&ev.kind) && ev.shifted_layers.iter().any(|l| l == &cat.id) => {
                    "changed"
                }
                // the latest call read its first `r` tokens from the cache: all of the prefix when
                // r covers it, none of it when r is 0, and otherwise a part whose layers the totals
                // cannot tell (their order in the request is not reported)
                Some(ev) => match ev.cache_read {
                    None => "unmeasured",
                    Some(0) => "uncached",
                    Some(r) if r >= prefix => "cached",
                    Some(_) => "partial",
                },
            };
            CacheLayerBreakpoint {
                id: cat.id.clone(),
                label: cat.label.clone(),
                tokens: cat.tokens,
                share_pct,
                mutable: cat.mutable,
                status: status.to_string(),
                source: cat.source.clone(),
                in_prefix,
            }
        })
        .collect()
}

/// Analyze a session's context view and version horizons into a deterministic cache timeline,
/// layer statuses and a cost summary priced by `pricing` (see the module's rules).
pub fn analyze_context_view(
    session_id: &str,
    agent: &str,
    model: Option<&str>,
    context_view: &Value,
    versions: &[Value],
    pricing: &Pricing,
) -> CacheInspectorDoc {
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

    let mut events: Vec<CacheTimelineEvent> = Vec::with_capacity(points.len());
    let mut prev_total: u64 = 0;
    let mut prev_read: Option<u64> = None;
    let mut prev_write: Option<u64> = None;
    let mut prev_ts_ms: Option<u64> = None;
    let mut prev_turn: usize = 0;
    let mut prev_point_n: Option<u64> = None;
    let mut ttl: Option<u64> = None;

    for (seq, p) in points.iter().enumerate() {
        let turn = p
            .get("turn")
            .and_then(Value::as_u64)
            .map(|t| t as usize)
            .unwrap_or(seq + 1);
        let point_n = p.get("n").and_then(Value::as_u64);
        let ts_ms = parse_ts_ms(p);
        let total = p.get("total").and_then(Value::as_u64).unwrap_or(0);
        // a part larger than the whole it is part of is cut to it
        let cap = |v: u64, max: u64| if total > 0 { v.min(max) } else { v };
        let read = p
            .get("cache_read")
            .and_then(Value::as_u64)
            .map(|r| cap(r, total));
        let write = p
            .get("cache_write")
            .or_else(|| p.get("cache_creation_input_tokens"))
            .and_then(Value::as_u64)
            .map(|w| cap(w, total.saturating_sub(read.unwrap_or(0))));
        let write_1h = p
            .get("cache_write_1h")
            .and_then(Value::as_u64)
            .and_then(|h| write.map(|w| h.min(w)));
        let uncached = p
            .get("uncached")
            .and_then(Value::as_u64)
            .map(|u| cap(u, total));
        let hit_ratio = read.map(|r| {
            if total > 0 {
                round4((r as f64 / total as f64).clamp(0.0, 1.0))
            } else {
                0.0
            }
        });
        let delta_cached = match (read, prev_read) {
            (Some(r), _) if seq == 0 => Some(r as i64),
            (Some(r), Some(pr)) => Some(r as i64 - pr as i64),
            _ => None,
        };
        let gap_ms = ts_ms
            .zip(prev_ts_ms)
            .map(|(now, prev)| now.saturating_sub(prev));
        let compacted_flag = p.get("compacted").and_then(Value::as_bool).unwrap_or(false)
            || p.get("trimmed").and_then(Value::as_bool).unwrap_or(false);

        let mut version_num: Option<u64> = None;
        let mut shifted_layers: Vec<String> = Vec::new();
        let mut prefix_kept: Option<bool> = None;
        let (kind, label, detail): (&str, String, String) = if seq == 0 {
            match read {
                None => unreported_call(total),
                Some(r) if r > 0 => (
                    "cache_hit",
                    "Cache Hit".to_string(),
                    format!("{r} cached / {total} total ({:.1}% hit)", pct(r, total)),
                ),
                Some(_) => (
                    "cache_warm",
                    "Cache Warm".to_string(),
                    format!("Initial prefix warm ({total} tokens)"),
                ),
            }
        } else if let Some(ver) =
            match_version_horizon(&mut parsed_versions, turn, prev_turn, point_n, prev_point_n)
        {
            version_num = ver.version;
            shifted_layers = ver.shifted_layers;
            prefix_kept = read.zip(prev_read).map(|(r, pr)| {
                r.saturating_add(KEPT_SLACK) >= pr.saturating_add(prev_write.unwrap_or(0))
            });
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
            let detail = match (prefix_kept, read, write) {
                (Some(true), Some(r), _) => {
                    format!("{} · prefix kept ({r} of {total} read)", ver.summary)
                }
                (Some(false), _, Some(w)) => format!("{} · {w} written again", ver.summary),
                (Some(false), _, None) => format!("{} · prefix partly read", ver.summary),
                _ => ver.summary,
            };
            (ver.kind, lbl, detail)
        } else if compacted_flag
            || (prev_total > 0 && total < prev_total && prev_total - total > prev_total / 7)
        {
            shifted_layers = vec!["messages".to_string()];
            let dropped = prev_total.saturating_sub(total);
            (
                "compaction_trim",
                "Compaction Trim".to_string(),
                format!("Context trimmed by {dropped} tokens ({prev_total} -> {total})"),
            )
        } else if let Some(r) = read {
            let expired = match (gap_ms, ttl, prev_read) {
                (Some(gap), Some(life), Some(pr)) => {
                    gap > life.saturating_mul(1_000)
                        && pr > 0
                        && (r as u128) * 100 < (pr as u128) * TTL_DROP_PCT as u128
                }
                _ => false,
            };
            let busted = prev_read.filter(|pr| {
                *pr > BUST_MIN_PREV_READ
                    && (r as u128) * 100 < (*pr as u128) * BUST_DROP_PCT as u128
            });
            if expired {
                let gap_s = gap_ms.unwrap_or(0) / 1_000;
                let pr = prev_read.unwrap_or(0);
                shifted_layers = if categories.is_empty() {
                    vec!["system_prompt".to_string(), "messages".to_string()]
                } else {
                    categories
                        .iter()
                        .filter(|c| !c.deferred)
                        .map(|c| c.id.clone())
                        .collect()
                };
                (
                    "ttl_expired",
                    "TTL Expired".to_string(),
                    format!(
                        "Idle {gap_s}s (> the {}s lifetime of the cached entries); cached tokens dropped {pr} -> {r}",
                        ttl.unwrap_or(0)
                    ),
                )
            } else if let Some(pr) = busted {
                // which layer changed is not reported (the drop says how much, not where)
                let short = Provider::Anthropic.ttls().0;
                let idle = match (gap_ms, ttl) {
                    (Some(gap), None) if gap > short * 1_000 => format!(
                        "; after {}s idle, with the cache's lifetime not reported, so an expiry cannot be told from a prefix change",
                        gap / 1_000
                    ),
                    _ => String::new(),
                };
                (
                    "prefix_bust",
                    "Prefix Bust".to_string(),
                    format!("Cached prefix dropped {pr} -> {r} tokens{idle}"),
                )
            } else if r == 0 {
                (
                    "cache_warm",
                    "Cache Warm".to_string(),
                    format!("Cold repeat: nothing read from the cache ({total} tokens)"),
                )
            } else {
                (
                    "cache_hit",
                    "Cache Hit".to_string(),
                    format!("{r} cached / {total} total ({:.1}% hit)", pct(r, total)),
                )
            }
        } else {
            unreported_call(total)
        };

        let ttl_now = ttl_after(write, write_1h, ttl);
        let mut ev = CacheTimelineEvent {
            seq,
            turn,
            ts_ms,
            kind: kind.to_string(),
            label,
            detail,
            total_tokens: total,
            cache_read: read,
            cache_write: write,
            cache_write_1h: write_1h,
            uncached_input: uncached,
            hit_ratio,
            delta_cached,
            ttl_seconds: ttl_now,
            version: version_num,
            shifted_layers,
            prefix_kept,
            write_cost_usd: None,
            cost_estimated: false,
        };
        if let Some(row) = pricing.row_at(ts_ms) {
            let c = call_costs(row, &ev);
            ev.write_cost_usd = c.write.map(|p| round6(usd(p)));
            ev.cost_estimated = c.estimated && ev.write_cost_usd.is_some();
        }
        events.push(ev);

        prev_total = total;
        prev_read = read;
        prev_write = write;
        prev_ts_ms = ts_ms;
        prev_turn = turn;
        prev_point_n = point_n;
        ttl = ttl_now;
    }

    let summary = summarize(&events, &categories, pricing);
    let breakpoints = build_breakpoints(&categories, &events);

    CacheInspectorDoc {
        session_id: session_id.to_string(),
        agent: agent.to_string(),
        model: model.map(str::to_string),
        summary,
        breakpoints,
        events,
    }
}

fn summarize(
    events: &[CacheTimelineEvent],
    categories: &[RawCategory],
    pricing: &Pricing,
) -> CacheSummary {
    // a call with no context (an agent's 0 at start) has nothing to report
    let counted: Vec<&CacheTimelineEvent> = events.iter().filter(|e| e.total_tokens > 0).collect();
    let calls_with_reads = counted.iter().filter(|e| e.cache_read.is_some()).count();
    let calls_with_writes = counted.iter().filter(|e| e.cache_write.is_some()).count();
    let read_sum: u64 = counted.iter().filter_map(|e| e.cache_read).sum();
    let read_ctx: u64 = counted
        .iter()
        .filter(|e| e.cache_read.is_some())
        .map(|e| e.total_tokens)
        .sum();
    let hit_ratio =
        (read_ctx > 0).then(|| round4((read_sum as f64 / read_ctx as f64).clamp(0.0, 1.0)));
    let total_cache_write_1h = counted
        .iter()
        .any(|e| e.cache_write_1h.is_some())
        .then(|| counted.iter().filter_map(|e| e.cache_write_1h).sum());

    let mut costs_estimated = false;
    let (read_savings_usd, write_premium_usd, net_benefit_usd, rewrite_cost_usd) =
        match pricing.row.filter(|_| !counted.is_empty()) {
            None => (None, None, None, None),
            Some(row) => {
                // each call by the prices in force on its own day
                let costs: Vec<(bool, CallCosts)> = counted
                    .iter()
                    .map(|e| {
                        let r = pricing.row_at(e.ts_ms).unwrap_or(row);
                        (is_disruption(&e.kind), call_costs(r, e))
                    })
                    .collect();
                costs_estimated = costs.iter().any(|(_, c)| c.estimated);
                let savings: Option<i128> = costs.iter().map(|(_, c)| c.savings).sum();
                let premium: Option<i128> = costs.iter().map(|(_, c)| c.premium).sum();
                let rewrite: Option<i128> = costs
                    .iter()
                    .filter(|(disruption, _)| *disruption)
                    .map(|(_, c)| c.write)
                    .sum();
                let net = savings.zip(premium).map(|(s, p)| s - p);
                let d = |v: Option<i128>| v.map(|p| round6(usd(p)));
                (d(savings), d(premium), d(net), d(rewrite))
            }
        };

    let mut definitions = vec![
        "hit ratio: the tokens read from the cache over all the context tokens of the calls that reported a cache read (token-weighted, not a mean of per-call ratios)".to_string(),
        "read savings: cache reads x (input price - cache read price)".to_string(),
        "write premium: cache writes x (write price - input price), each write at the price of the lifetime it bought".to_string(),
        "net cache benefit: read savings - write premium (what the cache saved against sending every input token uncached)".to_string(),
        "rewrite cost: the cache writes, at the full write price, of the calls right after a bust, a TTL expiry, a context edit or a compaction".to_string(),
        "a count the agent did not report is shown as not reported, and a cost that needs it as not known".to_string(),
    ];
    if costs_estimated {
        definitions.push(
            "estimate: a write whose lifetime is not reported is priced at the provider's short-lifetime rate (Anthropic 5 minutes, OpenAI 30 minutes); for OpenAI the long-context threshold of the Standard table is not stated, and Codex's context count includes its output".to_string(),
        );
    }
    if let Some(note) = &pricing.info.note {
        definitions.push(format!("prices: {note}"));
    }

    CacheSummary {
        total_calls: events.len(),
        calls_with_reads,
        calls_with_writes,
        hit_ratio,
        latest_hit_ratio: events.last().and_then(|e| e.hit_ratio),
        total_cache_read: (calls_with_reads > 0).then_some(read_sum),
        total_cache_write: (calls_with_writes > 0)
            .then(|| counted.iter().filter_map(|e| e.cache_write).sum()),
        total_cache_write_1h,
        bust_count: events.iter().filter(|e| e.kind == "prefix_bust").count(),
        ttl_expiry_count: events.iter().filter(|e| e.kind == "ttl_expired").count(),
        edit_horizon_count: events.iter().filter(|e| is_edit(&e.kind)).count(),
        read_savings_usd,
        write_premium_usd,
        net_benefit_usd,
        rewrite_cost_usd,
        costs_estimated,
        ttl_seconds: events.last().and_then(|e| e.ttl_seconds),
        prefix_tokens: categories
            .iter()
            .filter(|c| !c.deferred && !is_turn_layer(&c.id))
            .map(|c| c.tokens)
            .sum(),
        deferred_tokens: categories
            .iter()
            .filter(|c| c.deferred)
            .map(|c| c.tokens)
            .sum(),
        pricing: pricing.info.clone(),
        definitions,
    }
}

/// Where the simulator takes a layer to be in the request: (rank, part, documented). Anthropic
/// documents the order `tools`, `system`, `messages`, and that a change of one part invalidates
/// it and every later part (a tool change: the whole cache). Which part Claude Code puts its
/// agents, skills, commands, MCP instructions and memory files in is not documented: those places
/// are assumptions, stated in the output. A layer the simulator does not know is taken to be at the
/// start (all of the request written again).
fn request_part(id: &str) -> (u8, &'static str, bool) {
    match id {
        "system_tools" | "mcp_tools" => (0, "tools", true),
        "custom_agents" | "slash_commands" | "skills" | "builtin_tools" => (0, "tools", false),
        "system_prompt" => (1, "system", true),
        "mcp_instructions" => (1, "system", false),
        "memory_files" | "instruction_files" | "startup_context" => (2, "messages", false),
        _ if is_turn_layer(id) => (2, "messages", true),
        _ => (0, "tools", false),
    }
}

/// The prefix the simulator changes, and the conversation after it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SimPrefix {
    /// (layer id, tokens) of every prefix layer, deferred tools and the conversation left out.
    pub layers: Vec<(String, u64)>,
    /// The conversation after the prefix: written again with whatever part of the prefix is.
    pub conversation: u64,
    /// Deferred tools: no part of the prefix.
    pub deferred: u64,
    /// How the prefix was measured, in words.
    pub basis: String,
}

impl SimPrefix {
    pub fn tokens(&self) -> u64 {
        self.layers.iter().map(|(_, t)| *t).sum()
    }

    /// The prefix of a context view: its latest breakdown's layers (deferred tools, the free space
    /// and the buffer left out; the messages as the conversation), in the request order the
    /// simulator assumes. Without a breakdown: the last reported cache read, as one layer of
    /// unknown place.
    pub fn of_view(view: &Value) -> SimPrefix {
        let cats = extract_categories(view);
        let sent = |c: &&RawCategory| !c.deferred;
        if cats
            .iter()
            .any(|c| !c.deferred && !is_turn_layer(&c.id) && c.tokens > 0)
        {
            let mut layers: Vec<(String, u64)> = cats
                .iter()
                .filter(sent)
                .filter(|c| !is_turn_layer(&c.id))
                .map(|c| (c.id.clone(), c.tokens))
                .collect();
            layers.sort_by_key(|(id, _)| request_part(id).0);
            return SimPrefix {
                layers,
                conversation: cats
                    .iter()
                    .filter(sent)
                    .filter(|c| is_turn_layer(&c.id))
                    .map(|c| c.tokens)
                    .sum(),
                deferred: cats.iter().filter(|c| c.deferred).map(|c| c.tokens).sum(),
                basis: "the latest breakdown of the context (its layers' token counts)".to_string(),
            };
        }
        let read = view
            .get("series")
            .or_else(|| view.get("points"))
            .and_then(Value::as_array)
            .and_then(|pts| {
                pts.iter().rev().find_map(|p| {
                    p.get("cache_read")
                        .and_then(Value::as_u64)
                        .filter(|n| *n > 0)
                })
            });
        SimPrefix {
            layers: read
                .map(|n| vec![("prefix".to_string(), n)])
                .unwrap_or_default(),
            conversation: 0,
            deferred: 0,
            basis: match read {
                Some(n) => format!(
                    "no breakdown of the context: the prefix is taken to be the last call's cache read ({n} tokens), with no conversation after it"
                ),
                None => "no breakdown of the context and no cache read reported: no prefix".to_string(),
            },
        }
    }
}

/// Project, turn by turn, what changing the prefix by `req.delta_prefix_tokens` in `req.layer`
/// costs against leaving it, at `row`'s prices. The turn of the change reads the parts of the
/// request before the changed one from the cache and writes the changed part, every part after
/// it and the conversation again (at the long-lifetime write price when `long_ttl` is
/// `Some(true)`, the short one otherwise: `None`, a lifetime not reported, is an estimate); every
/// later turn reads the new prefix and the conversation. What it assumes is in the output.
pub fn simulate_manipulation(
    prefix: &SimPrefix,
    row: &ModelRow,
    long_ttl: Option<bool>,
    req: &CacheSimRequest,
) -> CacheSimDoc {
    let horizon = req
        .turns_ahead
        .unwrap_or(DEFAULT_SIM_TURNS)
        .clamp(1, MAX_SIM_TURNS);
    let current = prefix.tokens();
    let conversation = prefix.conversation;
    let named = req
        .layer
        .as_deref()
        .and_then(|id| prefix.layers.iter().find(|(l, _)| l == id));
    let (rank, group, documented) = match named {
        Some((id, _)) => request_part(id),
        None => (0, "start", true),
    };
    // the change cannot remove more than its layer holds (more than the prefix, with no layer)
    let room = named.map(|(_, t)| *t).unwrap_or(current);
    let floor = -(i64::try_from(room).unwrap_or(i64::MAX));
    let new_prefix = (current as i128 + req.delta_prefix_tokens.max(floor) as i128).max(0) as u64;
    let delta = new_prefix as i64 - current as i64;
    let changed = delta != 0 || named.is_some();
    let kept: u64 = match named {
        Some(_) => prefix
            .layers
            .iter()
            .filter(|(id, _)| request_part(id).0 < rank)
            .map(|(_, t)| *t)
            .sum(),
        None => 0,
    };
    let rewritten = if changed {
        (new_prefix + conversation).saturating_sub(kept)
    } else {
        0
    };

    let (short, long) = row.provider.ttls();
    let use_long = long_ttl.unwrap_or(false);
    let write_ttl = if use_long { long } else { short };
    let before = row.rates_for(current + conversation);
    let after = row.rates_for(new_prefix + conversation);
    let write_rate = if use_long {
        after.write_long
    } else {
        after.write_short
    };
    let px = |n: u64, rate: u64| n as i128 * rate as i128;
    let baseline = px(current + conversation, before.cache_read);
    let steady = px(new_prefix + conversation, after.cache_read);
    let first = if changed {
        px(kept, after.cache_read) + px(rewritten, write_rate)
    } else {
        steady
    };
    let extra = first - baseline;
    let saving = baseline - steady;
    let break_even_turns = if !changed {
        None
    } else if extra <= 0 {
        Some(1)
    } else if saving <= 0 {
        None
    } else {
        u64::try_from(1 + (extra + saving - 1) / saving).ok()
    };

    let mut turns = Vec::with_capacity(horizon as usize);
    let mut cumulative: i128 = 0;
    for t in 1..=horizon {
        let cost = if t == 1 { first } else { steady };
        cumulative += cost - baseline;
        let changing = t == 1 && changed;
        turns.push(CacheSimTurn {
            turn: t,
            baseline_cost_usd: round6(usd(baseline)),
            modified_cost_usd: round6(usd(cost)),
            cumulative_delta_usd: round6(usd(cumulative)),
            cache_read: if changing {
                kept
            } else {
                new_prefix + conversation
            },
            cache_write: if changing { rewritten } else { 0 },
        });
    }

    let per_m = |micro: u64| micro as f64 / 1e6;
    let (prices_url, caching_url) = row.provider.sources();
    let mut assumptions = vec![
        if row.provider.lifetimes_stated() {
            format!(
                "Prices: {} at ${}/MTok input, ${}/MTok cache reads and ${}/MTok for {} cache writes ({prices_url} and {caching_url}, read {}).",
                row.model,
                per_m(after.input),
                per_m(after.cache_read),
                per_m(write_rate),
                ttl_words(write_ttl),
                cache_prices::PRICES_ACCESSED
            )
        } else {
            format!(
                "Prices: {} at ${}/MTok input and ${}/MTok cache reads; the provider states no cache-write price, so a write costs the input rate and no lifetime applies ({prices_url} and {caching_url}, read {}).",
                row.model,
                per_m(after.input),
                per_m(after.cache_read),
                cache_prices::PRICES_ACCESSED
            )
        },
        "One API call per turn reads the whole prefix and the conversation; a turn of several calls reads them several times, and so breaks even in fewer turns.".to_string(),
        "The cache stays warm between turns (no expiry with or without the change), and each turn's new tokens are the same either way, so they are left out.".to_string(),
        format!(
            "The request is taken in Anthropic's documented order, tools, then system, then messages: a change writes its own part and every later part again, the {conversation} conversation tokens included, and the earlier parts stay cached only if the agent puts a cache breakpoint at the end of each."
        ),
    ];
    if row.from != cache_prices::SINCE_EVER {
        assumptions.push(format!(
            "The rates are the ones in force from {} (UTC): the projection is priced as of today, the simulator having no call time.",
            row.from
        ));
    }
    match (req.layer.as_deref(), named) {
        (Some(id), None) => assumptions.push(format!(
            "{} is not in the context's breakdown: the change is taken to be at the start of the request, so all of it is written again.",
            crate::sanitize::clean_trunc(id, 64)
        )),
        (None, _) => assumptions.push(
            "No layer named: the change is taken to be at the start of the request, so all of it is written again.".to_string(),
        ),
        (Some(id), Some(_)) if !documented => assumptions.push(format!(
            "Which part of the request Claude Code puts {id} in is not documented: it is taken to be in {group}."
        )),
        _ => {}
    }
    if long_ttl.is_none() && row.provider.lifetimes_stated() {
        assumptions.push(format!(
            "The lifetime of the session's cache writes is not reported: the rewrite is priced at the {} rate (an estimate).",
            ttl_words(short)
        ));
    }
    if row.provider.always_estimated() {
        assumptions.push(
            "OpenAI: the long-context threshold of the Standard table is not stated, so a prompt near it may be priced by the wrong row (an estimate)."
                .to_string(),
        );
    }
    if prefix.deferred > 0 {
        assumptions.push(format!(
            "The {} tokens of deferred tools are no part of the prefix (Anthropic: a discovered tool is appended to the messages).",
            prefix.deferred
        ));
    }
    assumptions.push(format!("The prefix: {}.", prefix.basis));

    let label = req
        .label
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let what = named.map(|(id, _)| format!(" of {id}")).unwrap_or_default();
            if delta < 0 {
                format!("Trim {} prefix tokens{what}", -delta)
            } else if delta > 0 {
                format!("Add {delta} prefix tokens{what}")
            } else if changed {
                format!("Edit{what} (same size)")
            } else {
                "No prefix change (0 token delta)".to_string()
            }
        });

    CacheSimDoc {
        label,
        layer: named.map(|(id, _)| id.clone()),
        group: group.to_string(),
        current_prefix_tokens: current,
        new_prefix_tokens: new_prefix,
        delta_prefix_tokens: delta,
        conversation_tokens: conversation,
        kept_cached_tokens: if changed {
            kept
        } else {
            new_prefix + conversation
        },
        rewritten_tokens: rewritten,
        priced_as: row.model.to_string(),
        input_price_per_m: per_m(after.input),
        read_price_per_m: per_m(after.cache_read),
        write_price_per_m: per_m(write_rate),
        write_ttl_seconds: write_ttl,
        one_turn_bust_cost_usd: round6(usd(extra.max(0))),
        per_turn_steady_savings_usd: round6(usd(saving)),
        break_even_turns,
        net_savings_over_horizon_usd: round6(usd(-cumulative)),
        turns,
        assumptions,
        estimated: (long_ttl.is_none() && row.provider.lifetimes_stated())
            || row.provider.always_estimated(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn priced(model: &str) -> Pricing {
        let p = Pricing::of(Some(model));
        assert!(p.row.is_some(), "{model} is priced");
        p
    }

    /// The fixture call of `web/e2e/tokens-agent.py`: Claude reports 9,000 read, 200 written and 5
    /// uncached. The inspector shows exactly those (no write imputed from a hit), and the next call's
    /// 9,200 / 0 / 3. The writes' lifetime is not reported, so their cost is an estimate.
    #[test]
    fn the_9000_200_5_call_shows_the_numbers_claude_reported() {
        let view = json!({"series": [
            {"n": 1, "turn": 1, "call": 1, "t": 1_000, "total": 9_205, "cache_read": 9_000,
             "cache_write": 200, "cache_write_1h": null, "uncached": 5, "trimmed": false, "end": false},
            {"n": 2, "turn": 1, "call": 2, "t": 2_000, "total": 9_203, "cache_read": 9_200,
             "cache_write": 0, "cache_write_1h": null, "uncached": 3, "trimmed": false, "end": true}
        ]});
        let doc = analyze_context_view(
            "s",
            "claude",
            Some("claude-haiku-5-5"),
            &view,
            &[],
            &priced("claude-haiku-5-5"),
        );
        let e = &doc.events;
        assert_eq!(
            (
                e[0].cache_read,
                e[0].cache_write,
                e[0].uncached_input,
                e[0].cache_write_1h
            ),
            (Some(9_000), Some(200), Some(5), None)
        );
        assert_eq!(e[0].kind, "cache_hit");
        assert_eq!(
            (e[1].cache_read, e[1].cache_write, e[1].uncached_input),
            (Some(9_200), Some(0), Some(3))
        );
        // 200 tokens at Haiku 5.5's 5-minute write price ($0.125/MTok), the lifetime assumed
        assert_eq!(e[0].write_cost_usd, Some(0.000025));
        assert!(e[0].cost_estimated);
        assert_eq!(
            (e[1].write_cost_usd, e[1].cost_estimated),
            (Some(0.0), false)
        );
        assert_eq!(
            e[0].ttl_seconds, None,
            "the lifetime of the writes is not reported"
        );
        let s = &doc.summary;
        assert_eq!(
            (s.total_cache_read, s.total_cache_write),
            (Some(18_200), Some(200))
        );
        assert_eq!(s.hit_ratio, Some(0.9887));
    }

    /// An agent that reports no cache writes (Codex's thread usage without the field): its writes
    /// are unknown on every call, warm-up and bust included, never "the rest of the input", and
    /// every cost that needs them is unknown too; what the reads saved is still priced.
    #[test]
    fn unreported_writes_stay_unknown_and_are_never_charged() {
        let view = json!({"points": [
            { "turn": 1, "ts_ms": 1_000, "total": 25_000, "cache_read": 0 },
            { "turn": 2, "ts_ms": 10_000, "total": 30_000, "cache_read": 24_000 },
            { "turn": 3, "ts_ms": 20_000, "total": 32_000, "cache_read": 8_000 }
        ]});
        let doc = analyze_context_view(
            "s",
            "codex",
            Some("gpt-6.2-astra"),
            &view,
            &[],
            &priced("gpt-6.2-astra"),
        );
        let kinds: Vec<&str> = doc.events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["cache_warm", "cache_hit", "prefix_bust"]);
        for e in &doc.events {
            assert_eq!(
                (e.cache_write, e.uncached_input, e.write_cost_usd),
                (None, None, None),
                "{e:?}"
            );
        }
        let s = &doc.summary;
        assert_eq!((s.total_cache_write, s.calls_with_writes), (None, 0));
        assert_eq!(
            (s.write_premium_usd, s.net_benefit_usd, s.rewrite_cost_usd),
            (None, None, None)
        );
        // 32,000 reads x ($8.00 - $0.40)/MTok, an OpenAI estimate
        assert_eq!(s.read_savings_usd, Some(0.2432));
        assert!(s.costs_estimated);
    }

    #[test]
    fn the_hit_ratio_is_token_weighted() {
        let view = json!({"points": [
            { "turn": 1, "total": 1_000, "cache_read": 0 },
            { "turn": 2, "total": 100_000, "cache_read": 99_000 }
        ]});
        let doc = analyze_context_view("s", "claude", None, &view, &[], &Pricing::of(None));
        // a mean of the two per-call ratios would say 49.5%
        assert_eq!(doc.summary.hit_ratio, Some(0.9802));
        assert_eq!(doc.summary.latest_hit_ratio, Some(0.99));
    }

    /// Net cache benefit = what the reads saved against uncached input less what the writes cost
    /// above it, each write at the price of the lifetime Claude reported (here one hour, 2x).
    #[test]
    fn the_net_benefit_is_read_savings_less_the_write_premium() {
        let view = json!({"series": [
            {"n": 1, "turn": 1, "t": 1_000, "total": 53_425, "cache_read": 16_484,
             "cache_write": 36_939, "cache_write_1h": 36_939, "uncached": 2}
        ]});
        let doc = analyze_context_view(
            "s",
            "claude",
            Some("claude-sonnet-5"),
            &view,
            &[],
            &priced("claude-sonnet-5"),
        );
        let s = &doc.summary;
        // 16,484 x ($2.00 - $0.20) and 36,939 x ($4.00 - $2.00), per million tokens
        assert_eq!(s.read_savings_usd, Some(0.029671));
        assert_eq!(s.write_premium_usd, Some(0.073878));
        assert_eq!(s.net_benefit_usd, Some(-0.044207));
        assert!(!s.costs_estimated);
        assert_eq!(doc.events[0].write_cost_usd, Some(0.147756));
        assert_eq!(
            (doc.events[0].ttl_seconds, s.ttl_seconds),
            (Some(3_600), Some(3_600))
        );
    }

    fn two_calls(gap_ms: u64, split: Value) -> Value {
        let h1 = |w: u64| match &split {
            Value::Bool(true) => json!(w),
            Value::Bool(false) => json!(0),
            _ => Value::Null,
        };
        json!({"points": [
            { "n": 1, "turn": 1, "ts_ms": 1_000, "total": 50_000, "cache_read": 40_000,
              "cache_write": 5_000, "cache_write_1h": h1(5_000), "uncached": 5_000 },
            { "n": 2, "turn": 2, "ts_ms": 1_000 + gap_ms, "total": 52_000, "cache_read": 1_000,
              "cache_write": 50_000, "cache_write_1h": h1(50_000), "uncached": 1_000 }
        ]})
    }

    /// The lifetime follows the reported split: a 6-minute pause expires 5-minute entries, not
    /// 1-hour ones; with no split reported an expiry cannot be told from a prefix change.
    #[test]
    fn the_ttl_follows_the_reported_write_split() {
        let six_min = 360_000;
        let analyze =
            |v: &Value| analyze_context_view("s", "claude", None, v, &[], &Pricing::of(None));
        let five = analyze(&two_calls(six_min, json!(false)));
        assert_eq!(five.events[1].kind, "ttl_expired");
        assert_eq!(five.summary.ttl_seconds, Some(300));
        let hour = analyze(&two_calls(six_min, json!(true)));
        assert_eq!(hour.events[1].kind, "prefix_bust");
        assert!(!hour.events[1].detail.contains("not reported"));
        assert_eq!(hour.summary.ttl_seconds, Some(3_600));
        let unknown = analyze(&two_calls(six_min, Value::Null));
        assert_eq!(unknown.events[1].kind, "prefix_bust");
        assert!(
            unknown.events[1].detail.contains("lifetime not reported"),
            "{}",
            unknown.events[1].detail
        );
        assert_eq!(unknown.summary.ttl_seconds, None);
        // the live session of 2026-11-28 (1-hour writes): after a 6-minute pause the next turn
        // read 186,862 and wrote 705, a hit
        let live = json!({"points": [
            { "turn": 1, "ts_ms": 1_000, "total": 200_000, "cache_read": 186_000, "cache_write": 13_000,
              "cache_write_1h": 13_000, "uncached": 1_000 },
            { "turn": 2, "ts_ms": 361_000, "total": 187_571, "cache_read": 186_862, "cache_write": 705,
              "cache_write_1h": 705, "uncached": 4 }
        ]});
        assert_eq!(analyze(&live).events[1].kind, "cache_hit");
    }

    fn claude_breakdown(read: u64) -> Value {
        json!({
            "origins": { "categories": "agent" },
            "latest": { "categories": [
                { "id": "system_prompt", "name": "System prompt", "tokens": 3_000, "kind": "used" },
                { "id": "system_tools", "name": "System tools", "tokens": 12_000, "kind": "used" },
                { "id": "mcp_tools", "name": "MCP tools", "tokens": 5_000, "kind": "used" },
                { "id": "mcp_tools_deferred", "name": "MCP tools (deferred)", "tokens": 6_900, "kind": "deferred" },
                { "id": "messages", "name": "Messages", "tokens": 12_000, "kind": "used" },
                { "id": "free_space", "name": "Free space", "tokens": 168_000, "kind": "free" }
            ]},
            "series": [{ "n": 1, "turn": 1, "total": 32_000, "cache_read": read }]
        })
    }

    /// Deferred MCP tools are listed, as Claude Code lists them, but no part of the prefix (nor of
    /// the layers' shares), as Anthropic documents.
    #[test]
    fn deferred_tools_are_no_part_of_the_prefix() {
        let doc = analyze_context_view(
            "s",
            "claude",
            None,
            &claude_breakdown(20_000),
            &[],
            &Pricing::of(None),
        );
        assert_eq!(
            (doc.summary.prefix_tokens, doc.summary.deferred_tokens),
            (20_000, 6_900)
        );
        let bp = |id: &str| doc.breakpoints.iter().find(|b| b.id == id).unwrap().clone();
        let d = bp("mcp_tools_deferred");
        assert_eq!(
            (d.status.as_str(), d.in_prefix, d.share_pct),
            ("deferred", false, 0.0)
        );
        assert_eq!(bp("system_tools").share_pct, 37.5);
        assert!(!bp("messages").in_prefix);
        let sim = SimPrefix::of_view(&claude_breakdown(20_000));
        assert_eq!(
            (sim.tokens(), sim.conversation, sim.deferred),
            (20_000, 12_000, 6_900)
        );
        // in the request order: tools before the system prompt
        let ids: Vec<&str> = sim.layers.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["system_tools", "mcp_tools", "system_prompt"]);
    }

    /// A layer's status only where the latest call's totals decide it.
    #[test]
    fn layer_status_is_given_only_where_the_totals_decide_it() {
        let status = |read: u64| {
            let doc = analyze_context_view(
                "s",
                "claude",
                None,
                &claude_breakdown(read),
                &[],
                &Pricing::of(None),
            );
            doc.breakpoints
                .iter()
                .map(|b| (b.id.clone(), b.status.clone()))
                .collect::<Vec<_>>()
        };
        let all = |read: u64, want: &str| {
            for (id, st) in status(read) {
                let expect = match id.as_str() {
                    "mcp_tools_deferred" => "deferred",
                    "messages" => "volatile",
                    _ => want,
                };
                assert_eq!(st, expect, "{id} at read {read}");
            }
        };
        all(0, "uncached");
        all(20_000, "cached");
        all(25_000, "cached");
        all(10_000, "partial");
        let no_read = json!({"latest": {"categories": [{"id": "system_prompt", "tokens": 100, "kind": "used"}]},
            "series": [{"turn": 1, "total": 500, "cache_read": null}]});
        let doc = analyze_context_view("s", "qwen", None, &no_read, &[], &Pricing::of(None));
        assert_eq!(doc.breakpoints[0].status, "unmeasured");
        assert_eq!(doc.events[0].kind, "unreported");
    }

    #[test]
    fn an_edit_that_misses_the_cached_prefix_is_said_to_keep_it() {
        // an MCP server switched off whose tools are deferred (not in the prefix): the next call reads
        // back everything the previous one left cached, and writes only what is new
        let view = json!({
            "origins": { "categories": "agent" },
            "latest": { "categories": [
                { "id": "system_prompt", "label": "System Prompt", "tokens": 6000, "source": "measured" },
                { "id": "messages", "label": "Messages", "tokens": 16000, "source": "measured" }
            ] },
            "points": [
                { "turn": 1, "ts_ms": 1_000, "total": 20_000, "cache_read": 0, "cache_write": 20_000, "cache_write_1h": 20_000 },
                { "turn": 2, "ts_ms": 30_000, "total": 22_002, "cache_read": 20_000, "cache_write": 2_000, "cache_write_1h": 2_000 },
                { "turn": 3, "ts_ms": 60_000, "total": 23_002, "cache_read": 22_000, "cache_write": 1_000, "cache_write_1h": 1_000 },
                { "turn": 4, "ts_ms": 90_000, "total": 24_002, "cache_read": 23_000, "cache_write": 1_000, "cache_write_1h": 1_000 }
            ]
        });
        let versions = vec![
            json!({ "n": 1, "at_turn": 0, "reason": "start", "summary": "as started" }),
            json!({ "version": 2, "turn": 3, "summary": "-1 MCP", "changes": { "mcp_off": ["figma"] } }),
        ];
        let doc = analyze_context_view(
            "s",
            "claude",
            Some("claude-sonnet-5"),
            &view,
            &versions,
            &priced("claude-sonnet-5"),
        );
        let ev = &doc.events[2];
        assert_eq!(ev.kind, "mcp_toggle");
        assert_eq!(ev.prefix_kept, Some(true));
        assert_eq!(ev.detail, "-1 MCP · prefix kept (22000 of 23002 read)");
        // the version still names the layer it edited
        assert!(ev.shifted_layers.contains(&"mcp_tools".to_string()));

        // the same edit, the read not reported: its effect is not known
        let mut unreported = view.clone();
        unreported["points"][2]
            .as_object_mut()
            .unwrap()
            .remove("cache_read");
        let doc = analyze_context_view(
            "s",
            "claude",
            Some("claude-sonnet-5"),
            &unreported,
            &versions,
            &priced("claude-sonnet-5"),
        );
        assert_eq!(doc.events[2].kind, "mcp_toggle");
        assert_eq!(doc.events[2].prefix_kept, None);
        assert_eq!(doc.events[2].detail, "-1 MCP");
    }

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
            // every write with the 5-minute lifetime (`cache_write_1h: 0`)
            "points": [
                { "turn": 1, "ts_ms": 1_000, "total": 25_000, "cache_read": 0, "cache_write": 25_000, "cache_write_1h": 0 },
                { "turn": 2, "ts_ms": 30_000, "total": 30_000, "cache_read": 25_000, "cache_write": 5_000, "cache_write_1h": 0 },
                { "turn": 3, "ts_ms": 60_000, "total": 28_000, "cache_read": 12_000, "cache_write": 16_000, "cache_write_1h": 0 },
                { "turn": 4, "ts_ms": 90_000, "total": 31_000, "cache_read": 4_000, "cache_write": 27_000, "cache_write_1h": 0 },
                { "turn": 5, "ts_ms": 120_000, "total": 40_000, "cache_read": 31_000, "cache_write": 9_000, "cache_write_1h": 0 },
                // compaction trim (more than a seventh fewer tokens)
                { "turn": 6, "ts_ms": 150_000, "total": 24_000, "cache_read": 18_000, "cache_write": 6_000, "cache_write_1h": 0 },
                // 350 s idle, beyond the 5-minute lifetime, and the read dropped below 60%
                { "turn": 7, "ts_ms": 500_000, "total": 28_000, "cache_read": 2_000, "cache_write": 26_000, "cache_write_1h": 0 },
                { "turn": 8, "ts_ms": 530_000, "total": 34_000, "cache_read": 28_000, "cache_write": 6_000, "cache_write_1h": 0 },
                // an unexplained prefix bust (more than 2,000 read before, under 65% now)
                { "turn": 9, "ts_ms": 560_000, "total": 36_000, "cache_read": 10_000, "cache_write": 26_000, "cache_write_1h": 0 }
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
            &priced("claude-sonnet-4-6"),
        );
        assert_eq!(
            (doc.session_id.as_str(), doc.agent.as_str()),
            ("sess-1", "claude")
        );
        let kinds: Vec<&str> = doc.events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(
            kinds,
            [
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
        assert_eq!(doc.events[2].version, Some(2));
        assert!(doc.events[2]
            .shifted_layers
            .contains(&"mcp_tools".to_string()));
        // 12,000 read after 25,000 read and 5,000 written: the edit reached the cached prefix
        assert_eq!(doc.events[2].prefix_kept, Some(false));
        assert!(
            doc.events[2].detail.ends_with("16000 written again"),
            "{}",
            doc.events[2].detail
        );
        assert_eq!(doc.events[3].prefix_kept, Some(false));
        // only an edit horizon says whether the prefix was kept
        assert!(doc
            .events
            .iter()
            .enumerate()
            .all(|(i, e)| i == 2 || i == 3 || e.prefix_kept.is_none()));
        assert_eq!(doc.events[3].version, Some(3));
        assert!(doc.events[3]
            .shifted_layers
            .contains(&"system_prompt".to_string()));
        // a bust says how much dropped, not which layer changed: none is named
        assert!(doc.events[8].shifted_layers.is_empty());
        assert!(doc.events.iter().all(|e| e.ttl_seconds == Some(300)));

        let s = &doc.summary;
        assert_eq!(
            (
                s.total_calls,
                s.bust_count,
                s.ttl_expiry_count,
                s.edit_horizon_count
            ),
            (9, 1, 1, 2)
        );
        assert_eq!(
            (s.total_cache_read, s.total_cache_write),
            (Some(130_000), Some(146_000))
        );
        assert_eq!(s.hit_ratio, Some(0.471));
        // Sonnet 4.6: input $3, 5-minute writes $3.75, reads $0.30 per million tokens
        assert_eq!(s.read_savings_usd, Some(0.351));
        assert_eq!(s.write_premium_usd, Some(0.1095));
        assert_eq!(s.net_benefit_usd, Some(0.2415));
        // the writes of the five calls after a disruption (101,000 tokens) at $3.75
        assert_eq!(s.rewrite_cost_usd, Some(0.37875));
        assert!(!s.costs_estimated);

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
        // the last call read 10,000 of the 25,000-token prefix: which layers, the totals cannot tell
        assert_eq!(doc.breakpoints[0].status, "partial");
        assert_eq!(doc.breakpoints[5].status, "volatile");
    }

    #[test]
    fn first_call_with_cache_read_is_cache_hit() {
        let view = json!({
            "series": [
                { "turn": 1, "t": 1_700_000_000_000u64, "total": 20_000, "cache_read": 15_000 }
            ]
        });
        let doc = analyze_context_view(
            "sess-resumed",
            "claude",
            None,
            &view,
            &[],
            &Pricing::of(None),
        );
        assert_eq!(doc.events.len(), 1);
        assert_eq!(doc.events[0].kind, "cache_hit");
        assert_eq!(doc.events[0].hit_ratio, Some(0.75));
        assert_eq!(doc.summary.latest_hit_ratio, Some(0.75));
    }

    #[test]
    fn supports_series_and_embedded_versions_with_layer_statuses() {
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
        let doc = analyze_context_view("s2", "claude", None, &view, &[], &Pricing::of(None));
        assert_eq!(doc.events[0].ts_ms, Some(1_700_000_000_000));
        assert_eq!(doc.events[1].kind, "cache_hit");
        assert_eq!(doc.breakpoints[0].status, "cached");
        assert_eq!(doc.breakpoints[1].status, "cached");
        assert_eq!(doc.breakpoints[2].status, "volatile");
    }

    #[test]
    fn cold_start_and_partial_hit_say_only_what_the_totals_decide() {
        let layers = json!([
            { "id": "system_prompt", "label": "System", "tokens": 10_000 },
            { "id": "mcp_tools", "label": "MCP", "tokens": 8_000 },
            { "id": "messages", "label": "Messages", "tokens": 12_000 }
        ]);
        let statuses = |read: u64| {
            let view = json!({ "latest": { "categories": layers }, "points": [{ "turn": 1, "total": 30_000, "cache_read": read }] });
            analyze_context_view("s", "claude", None, &view, &[], &Pricing::of(None))
                .breakpoints
                .into_iter()
                .map(|b| b.status)
                .collect::<Vec<_>>()
        };
        assert_eq!(statuses(0), ["uncached", "uncached", "volatile"]);
        // 12,000 read of an 18,000-token prefix: part of it, whichever layers that is
        assert_eq!(statuses(12_000), ["partial", "partial", "volatile"]);
    }

    #[test]
    fn serde_roundtrip_for_inspector_and_sim_docs() {
        let view = json!({
            "points": [{ "turn": 1, "total": 10_000, "cache_read": 0, "cache_write": 9_000, "cache_write_1h": 9_000 }],
            "latest": { "categories": [{ "id": "system_prompt", "label": "System", "tokens": 10_000 }] }
        });
        let doc = analyze_context_view(
            "s",
            "claude",
            Some("claude-opus-5-5"),
            &view,
            &[],
            &priced("claude-opus-5-5"),
        );
        let back: CacheInspectorDoc =
            serde_json::from_str(&serde_json::to_string(&doc).unwrap()).unwrap();
        assert_eq!(doc, back);
        let sim = simulate_manipulation(
            &SimPrefix::of_view(&view),
            priced("claude-opus-5-5").row.unwrap(),
            Some(true),
            &CacheSimRequest {
                delta_prefix_tokens: -2_000,
                turns_ahead: Some(5),
                label: None,
                layer: None,
            },
        );
        let back: CacheSimDoc =
            serde_json::from_str(&serde_json::to_string(&sim).unwrap()).unwrap();
        assert_eq!(sim, back);
    }

    #[test]
    fn handles_empty_view_small_prefix_threshold_and_explicit_trim_flag() {
        let empty =
            analyze_context_view("empty", "codex", None, &json!({}), &[], &Pricing::of(None));
        assert_eq!(empty.summary.total_calls, 0);
        assert_eq!(
            (empty.summary.hit_ratio, empty.summary.latest_hit_ratio),
            (None, None)
        );
        assert_eq!(empty.summary.ttl_seconds, None);
        assert!(empty.events.is_empty() && empty.breakpoints.is_empty());

        // a previous read of 2,000 or less is no bust; an explicit `trimmed` is a compaction trim
        let view = json!({
            "points": [
                { "turn": 1, "ts_ms": 1_000, "total": 2_000, "cache_read": 1_800 },
                { "turn": 2, "ts_ms": 2_000, "total": 2_200, "cache_read": 500 },
                { "turn": 3, "ts_ms": 3_000, "total": 2_100, "cache_read": 500, "trimmed": true }
            ]
        });
        let doc = analyze_context_view("edge", "claude", None, &view, &[], &Pricing::of(None));
        let kinds: Vec<&str> = doc.events.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(kinds, ["cache_hit", "cache_hit", "compaction_trim"]);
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
        let doc = analyze_context_view(
            "horizon",
            "claude",
            None,
            &view,
            &versions,
            &Pricing::of(None),
        );
        assert_eq!(doc.events.len(), 6);
        assert_eq!(
            (doc.events[4].version, doc.events[4].kind.as_str()),
            (None, "cache_hit")
        );
        assert_eq!(
            (doc.events[5].version, doc.events[5].kind.as_str()),
            (Some(2), "mcp_toggle")
        );
    }

    #[test]
    fn unreported_and_cold_repeat_calls_are_never_classified_as_cache_hit() {
        let unmeasured_view = json!({
            "points": [
                { "turn": 1, "ts_ms": 1_000, "total": 12_000, "cache_read": null },
                { "turn": 2, "ts_ms": 10_000, "total": 14_000, "cache_read": null },
                { "turn": 3, "ts_ms": 20_000, "total": 16_000 }
            ]
        });
        let doc = analyze_context_view(
            "unmeasured",
            "codex",
            None,
            &unmeasured_view,
            &[],
            &Pricing::of(None),
        );
        assert_eq!(doc.events.len(), 3);
        for ev in &doc.events {
            assert_eq!(ev.kind, "unreported");
            assert_eq!(
                (ev.cache_read, ev.hit_ratio, ev.delta_cached),
                (None, None, None)
            );
        }
        assert_eq!(
            (doc.summary.hit_ratio, doc.summary.total_cache_read),
            (None, None)
        );

        let cold_repeat_view = json!({
            "points": [
                { "turn": 1, "ts_ms": 1_000, "total": 22_000, "cache_read": 0 },
                { "turn": 2, "ts_ms": 10_000, "total": 24_000, "cache_read": 0 },
                { "turn": 3, "ts_ms": 20_000, "total": 26_000, "cache_read": 0 }
            ]
        });
        let cold = analyze_context_view(
            "cold",
            "claude",
            None,
            &cold_repeat_view,
            &[],
            &Pricing::of(None),
        );
        assert!(cold.events.iter().all(|e| e.kind == "cache_warm"));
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
            json!({ "n": 1, "reason": "apply", "at_point": 0, "changes": { "system_prompt": { "mode": "append" } }, "summary": "pre-start prompt tweak" }),
            json!({ "n": 2, "reason": "apply", "at_point": 5, "changes": { "mcp_off": ["github"] }, "summary": "disabled github MCP" }),
            json!({ "n": 3, "reason": "apply", "at_point": 5, "changes": { "system_prompt": { "mode": "replace" } }, "summary": "trimmed system prompt" }),
        ];
        let doc = analyze_context_view(
            "no-leak",
            "claude",
            None,
            &view,
            &versions,
            &Pricing::of(None),
        );
        assert_eq!(doc.events.len(), 7);
        assert_eq!(doc.events[0].kind, "cache_warm");
        assert_eq!(
            (doc.events[1].kind.as_str(), doc.events[1].version),
            ("cache_hit", None)
        );
        assert_eq!(
            (doc.events[5].kind.as_str(), doc.events[5].version),
            ("prompt_patch", Some(3))
        );
        assert!(doc.events[5]
            .shifted_layers
            .contains(&"mcp_tools".to_string()));
        assert!(doc.events[5]
            .shifted_layers
            .contains(&"system_prompt".to_string()));
        assert_eq!(
            (doc.events[6].kind.as_str(), doc.events[6].version),
            ("cache_hit", None)
        );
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
        let doc =
            analyze_context_view("small-cold", "claude", None, &view, &[], &Pricing::of(None));
        assert_eq!(
            (doc.events[0].kind.as_str(), doc.events[1].kind.as_str()),
            ("cache_warm", "cache_warm")
        );
    }

    /// A model the price table does not hold (Gemini, here) gets its token counts and no cost: no
    /// other provider's multipliers are applied to it.
    #[test]
    fn an_unpriced_model_gets_counts_and_no_costs() {
        let view = json!({"points": [
            { "turn": 1, "total": 319_129, "cache_read": 270_204, "cache_write": null },
            { "turn": 2, "total": 330_000, "cache_read": 300_000, "cache_write": 2_000 }
        ]});
        let doc = analyze_context_view(
            "s",
            "agy",
            Some("glm-5.2"),
            &view,
            &[],
            &Pricing::of(Some("glm-5.2")),
        );
        let s = &doc.summary;
        assert_eq!(s.total_cache_read, Some(570_204));
        assert_eq!(
            (
                s.read_savings_usd,
                s.write_premium_usd,
                s.net_benefit_usd,
                s.rewrite_cost_usd
            ),
            (None, None, None, None)
        );
        assert!(doc.events.iter().all(|e| e.write_cost_usd.is_none()));
        assert!(s
            .pricing
            .note
            .as_deref()
            .unwrap()
            .contains("not in muster's price table"));
    }

    fn layered() -> SimPrefix {
        SimPrefix {
            layers: vec![
                ("system_tools".into(), 12_000),
                ("mcp_tools".into(), 8_000),
                ("system_prompt".into(), 5_000),
            ],
            conversation: 20_000,
            deferred: 0,
            basis: "test".into(),
        }
    }

    fn sim(
        prefix: &SimPrefix,
        model: &str,
        long: Option<bool>,
        delta: i64,
        layer: Option<&str>,
        turns: Option<u32>,
    ) -> CacheSimDoc {
        simulate_manipulation(
            prefix,
            priced(model).row.unwrap(),
            long,
            &CacheSimRequest {
                delta_prefix_tokens: delta,
                turns_ahead: turns,
                label: None,
                layer: layer.map(str::to_string),
            },
        )
    }

    /// A change of the system prompt keeps the tools before it cached and writes the prompt and the
    /// conversation after it again; a change at the start of the request writes all of it again.
    #[test]
    fn a_change_rewrites_only_its_part_and_what_follows() {
        // Sonnet 4.6: reads $0.30, 5-minute writes $3.75 per million tokens
        let s = sim(
            &layered(),
            "claude-sonnet-4-6",
            Some(false),
            -2_000,
            Some("system_prompt"),
            None,
        );
        assert_eq!(
            (s.group.as_str(), s.layer.as_deref()),
            ("system", Some("system_prompt"))
        );
        assert_eq!(
            (
                s.current_prefix_tokens,
                s.new_prefix_tokens,
                s.delta_prefix_tokens
            ),
            (25_000, 23_000, -2_000)
        );
        assert_eq!(
            (
                s.kept_cached_tokens,
                s.rewritten_tokens,
                s.conversation_tokens
            ),
            (20_000, 23_000, 20_000)
        );
        // baseline: 45,000 read ($0.0135); the change: 20,000 read + 23,000 written ($0.09225)
        assert_eq!(
            (s.turns[0].baseline_cost_usd, s.turns[0].modified_cost_usd),
            (0.0135, 0.09225)
        );
        assert_eq!(
            (s.turns[0].cache_read, s.turns[0].cache_write),
            (20_000, 23_000)
        );
        assert_eq!(s.one_turn_bust_cost_usd, 0.07875);
        // 2,000 fewer tokens read each later turn: $0.0006
        assert_eq!(s.per_turn_steady_savings_usd, 0.0006);
        assert_eq!(s.break_even_turns, Some(133));
        assert_eq!(s.turns.len(), 10);
        assert_eq!(s.net_savings_over_horizon_usd, -0.07335);
        assert!(!s.estimated);
        // no layer named: the change is at the start, and all 43,000 tokens are written again
        let start = sim(
            &layered(),
            "claude-sonnet-4-6",
            Some(false),
            -2_000,
            None,
            None,
        );
        assert_eq!(
            (
                start.group.as_str(),
                start.kept_cached_tokens,
                start.rewritten_tokens
            ),
            ("start", 0, 43_000)
        );
        assert_eq!(start.break_even_turns, Some(248));
        assert!(start
            .assumptions
            .iter()
            .any(|a| a.contains("No layer named")));
        // an MCP tool is a tool: its change invalidates everything (Anthropic's rule)
        let mcp = sim(
            &layered(),
            "claude-sonnet-4-6",
            Some(false),
            -8_000,
            Some("mcp_tools"),
            None,
        );
        assert_eq!(
            (
                mcp.group.as_str(),
                mcp.kept_cached_tokens,
                mcp.rewritten_tokens
            ),
            ("tools", 0, 37_000)
        );
    }

    #[test]
    fn the_rewrite_is_priced_at_the_sessions_write_lifetime() {
        let hour = sim(
            &layered(),
            "claude-sonnet-4-6",
            Some(true),
            -2_000,
            Some("system_prompt"),
            None,
        );
        assert_eq!(
            (hour.write_price_per_m, hour.write_ttl_seconds),
            (6.0, 3_600)
        );
        assert!(!hour.estimated);
        assert!(
            hour.assumptions[0].contains("1-hour cache writes"),
            "{}",
            hour.assumptions[0]
        );
        let unknown = sim(
            &layered(),
            "claude-sonnet-4-6",
            None,
            -2_000,
            Some("system_prompt"),
            None,
        );
        assert_eq!(
            (unknown.write_price_per_m, unknown.write_ttl_seconds),
            (3.75, 300)
        );
        assert!(unknown.estimated);
        assert!(unknown
            .assumptions
            .iter()
            .any(|a| a.contains("not reported")));
        // Opus 5.5 reads at 0.05x its input price
        let opus = sim(
            &layered(),
            "claude-opus-5-5",
            Some(true),
            -2_000,
            Some("system_prompt"),
            None,
        );
        assert_eq!((opus.input_price_per_m, opus.read_price_per_m), (4.0, 0.2));
    }

    #[test]
    fn the_projection_is_bounded_and_edge_cases_hold() {
        // growth never breaks even, and the table stops at 50 turns
        let grow = sim(
            &layered(),
            "claude-sonnet-4-6",
            Some(false),
            10_000,
            None,
            Some(999),
        );
        assert_eq!(grow.turns.len(), MAX_SIM_TURNS as usize);
        assert_eq!(grow.break_even_turns, None);
        assert!(grow.per_turn_steady_savings_usd < 0.0 && grow.net_savings_over_horizon_usd < 0.0);
        // no change at all: nothing is written, nothing changes
        let none = sim(
            &layered(),
            "claude-sonnet-4-6",
            Some(false),
            0,
            None,
            Some(8),
        );
        assert_eq!(
            (
                none.break_even_turns,
                none.rewritten_tokens,
                none.kept_cached_tokens
            ),
            (None, 0, 45_000)
        );
        assert!(none
            .turns
            .iter()
            .all(|t| t.cumulative_delta_usd == 0.0 && t.cache_write == 0));
        assert_eq!(none.label, "No prefix change (0 token delta)");
        // an edit that keeps the size still writes its part again, and never pays back
        let edit = sim(
            &layered(),
            "claude-sonnet-4-6",
            Some(false),
            0,
            Some("system_prompt"),
            None,
        );
        assert!(edit.one_turn_bust_cost_usd > 0.0);
        assert_eq!(edit.break_even_turns, None);
        // a trim cannot remove more than its layer holds
        let all = sim(
            &layered(),
            "claude-sonnet-4-6",
            Some(false),
            -200_000,
            Some("mcp_tools"),
            None,
        );
        assert_eq!(
            (all.delta_prefix_tokens, all.new_prefix_tokens),
            (-8_000, 17_000)
        );
        // removing the whole prefix, with no conversation, pays back at once
        let only = SimPrefix {
            layers: vec![("mcp_tools".into(), 50_000)],
            conversation: 0,
            deferred: 0,
            basis: "t".into(),
        };
        let gone = sim(
            &only,
            "claude-sonnet-4-6",
            Some(false),
            -200_000,
            None,
            None,
        );
        assert_eq!(
            (gone.new_prefix_tokens, gone.break_even_turns),
            (0, Some(1))
        );
    }

    #[test]
    fn without_a_breakdown_the_prefix_is_the_last_cache_read() {
        let view = json!({"series": [
            { "turn": 1, "total": 30_000, "cache_read": 18_000 },
            { "turn": 2, "total": 35_000, "cache_read": 24_500 }
        ]});
        let p = SimPrefix::of_view(&view);
        assert_eq!((p.tokens(), p.conversation), (24_500, 0));
        assert!(p.basis.contains("last call's cache read"));
        assert_eq!(SimPrefix::of_view(&json!({})).tokens(), 0);
    }

    /// Gemini 4 Carbon's price doubles on 2026-12-01 (Google's page): two otherwise equal calls,
    /// one on each side, are each priced by the rates of their own day; a call with no epoch time
    /// is priced by today's row.
    #[test]
    fn a_calls_prices_are_those_of_its_own_day() {
        let day =
            |ms: u64| json!({"turn": 1, "total": 1_000_000, "cache_read": 1_000_000, "t": ms});
        let (nov_30, dec_1) = (1_796_040_000_000u64, 1_796_083_200_000u64);
        let one = |ms: u64| {
            let view = json!({"points": [day(ms)]});
            let p = Pricing::of(Some("gemini-4-carbon-medium"));
            analyze_context_view("s", "agy", Some("gemini-4-carbon-medium"), &view, &[], &p)
                .summary
                .read_savings_usd
        };
        // 1M tokens read: input less cache read, $2 - $0.10 before, $4 - $0.20 after
        assert_eq!(one(nov_30), Some(1.9));
        assert_eq!(one(dec_1), Some(3.8));
        // both in one session: the sum of the two
        let view = json!({"points": [day(nov_30), day(dec_1)]});
        let p = Pricing::of(Some("gemini-4-carbon-medium"));
        let doc = analyze_context_view("s", "agy", Some("gemini-4-carbon-medium"), &view, &[], &p);
        assert_eq!(doc.summary.read_savings_usd, Some(5.7));
        // a relative time (a small `t`) is not a date: today's row
        let today = cache_prices::lookup("gemini-4-carbon").unwrap();
        let rel = json!({"points": [day(5_000)]});
        let doc = analyze_context_view("s", "agy", Some("gemini-4-carbon"), &rel, &[], &p);
        let want = (today.rates.input - today.rates.cache_read) as f64 / 1e6;
        assert_eq!(doc.summary.read_savings_usd, Some(want));
    }

    /// Google and xAI charge no write premium: an agent that reports writes (grok) shows a premium
    /// of 0 and no estimate; the simulator says so instead of naming a lifetime.
    #[test]
    fn a_provider_without_a_write_price_has_no_premium_and_no_lifetime() {
        let view = json!({"points": [
            {"turn": 1, "total": 50_000, "cache_read": 0, "cache_write": 50_000, "uncached": 0}
        ]});
        let p = priced("grok-4.7");
        let doc = analyze_context_view("s", "grok", Some("grok-4.7"), &view, &[], &p);
        assert_eq!(doc.summary.write_premium_usd, Some(0.0));
        assert!(!doc.summary.costs_estimated);
        let row = p.row.unwrap();
        let sim = simulate_manipulation(
            &SimPrefix {
                layers: vec![("prefix".to_string(), 20_000)],
                conversation: 0,
                deferred: 0,
                basis: "test".to_string(),
            },
            row,
            None,
            &CacheSimRequest {
                delta_prefix_tokens: -5_000,
                turns_ahead: Some(3),
                label: None,
                layer: None,
            },
        );
        assert!(!sim.estimated);
        // the rewrite of 15,000 tokens is written at the input rate, $2/MTok
        assert_eq!(sim.write_price_per_m, 2.0);
        assert!(
            sim.assumptions[0].contains("no cache-write price"),
            "{:?}",
            sim.assumptions
        );
    }
}
