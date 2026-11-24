//! HTTP endpoints for the Live Cache Manipulation Inspector and `agent-patcher` Bridge.
//!
//! All 5 routes are mounted inside the `security::guard`-protected router in `lib.rs`
//! (loopback-only `Host`, pinned `Origin`, session cookie, and `X-Aura: 1` CSRF header on POST):
//!
//! - `GET  /api/v1/sessions/{id}/context/cache`
//! - `POST /api/v1/sessions/{id}/context/cache/simulate`
//! - `GET  /api/v1/patcher/overview`
//! - `GET  /api/v1/patcher/prompts?agent=<name>`
//! - `POST /api/v1/patcher/action`

use crate::api::blocking;
use crate::live::lock;
use crate::perf_api;
use crate::util::{bad, err};
use crate::AppState;
use aura_core::cache_analysis::{self, CacheInspectorDoc, CacheSimRequest};
use aura_core::ctxversion::{self, ContextVersion};
use aura_core::patcher_bridge::{self, PatcherPromptsDoc};
use aura_core::sanitize;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

type St = State<Arc<AppState>>;

/// Maximum absolute prefix token delta accepted by the simulator.
const MAX_SIM_DELTA_TOKENS: u64 = 2_000_000;
/// Maximum label length accepted by the simulator.
const MAX_SIM_LABEL_LEN: usize = 256;
/// Maximum target block id length accepted by patcher actions.
const MAX_TARGET_LEN: usize = 128;
/// Default input token price ($ / 1M input tokens) when a model has no known rate.
const DEFAULT_INPUT_PRICE_PER_M: f64 = 3.0;

/// Actions accepted by `POST /api/v1/patcher/action`.
const TARGETED_ACTIONS: &[&str] = &["toggle", "suppress", "enable"];
const AGENT_WIDE_ACTIONS: &[&str] = &["apply", "depatch"];

/// Context categories that represent dynamic turn conversation or unallocated window space
/// rather than the reusable cached prefix.
const NON_PREFIX_CATEGORY_IDS: &[&str] = &[
    "messages",
    "free_space",
    "autocompact_buffer",
    "reserved",
    "output",
];

#[derive(Debug, Deserialize)]
pub struct PatcherPromptsQuery {
    pub agent: String,
}

#[derive(Debug, Deserialize)]
pub struct PatcherActionBody {
    pub agent: String,
    pub action: String,
    #[serde(default)]
    pub target: Option<String>,
}

/// Validate an agent identifier against `patcher_bridge::PATCHER_AGENTS` (exact match, no whitespace).
fn validate_agent(raw: &str) -> Result<String, Response> {
    if !patcher_bridge::PATCHER_AGENTS.contains(&raw) {
        return Err(bad(format!(
            "unknown or invalid patcher agent: {:?}; expected one of: {}",
            sanitize::clean_trunc(raw, 64),
            patcher_bridge::PATCHER_AGENTS.join(", ")
        )));
    }
    Ok(raw.to_string())
}

/// Validate a prompt block or category target identifier (matches `patcher_bridge` rules:
/// blocks flag injection, path traversal, control chars, shell metacharacters, and whitespace).
fn validate_target(raw: &str) -> Result<String, Response> {
    if raw.is_empty()
        || raw.trim() != raw
        || raw.len() > MAX_TARGET_LEN
        || raw.starts_with('-')
        || raw.contains("..")
        || !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'))
    {
        return Err(bad("malformed patcher target"));
    }
    Ok(raw.to_string())
}

/// Validate a patcher action and its optional target.
fn validate_action(
    raw_action: &str,
    raw_target: Option<&str>,
) -> Result<(String, Option<String>), Response> {
    if TARGETED_ACTIONS.contains(&raw_action) {
        let Some(t) = raw_target.filter(|s| !s.is_empty()) else {
            return Err(bad(format!("action {raw_action:?} requires a target")));
        };
        let target = validate_target(t)?;
        Ok((raw_action.to_string(), Some(target)))
    } else if AGENT_WIDE_ACTIONS.contains(&raw_action) {
        if let Some(t) = raw_target.filter(|s| !s.is_empty()) {
            return Err(bad(format!(
                "action {raw_action:?} does not accept a target ({:?})",
                sanitize::clean_trunc(t, 64)
            )));
        }
        Ok((raw_action.to_string(), None))
    } else {
        Err(bad(format!(
            "unknown patcher action: {:?}",
            sanitize::clean_trunc(raw_action, 64)
        )))
    }
}

/// Validate simulator request bounds without risking signed overflow on `i64::MIN`.
fn validate_sim_request(req: &CacheSimRequest) -> Result<(), Response> {
    if req.delta_prefix_tokens.unsigned_abs() > MAX_SIM_DELTA_TOKENS {
        return Err(bad(format!(
            "delta_prefix_tokens must be within ±{MAX_SIM_DELTA_TOKENS}"
        )));
    }
    if req.turns_ahead == Some(0) {
        return Err(bad("turns_ahead must be at least 1"));
    }
    if req
        .label
        .as_deref()
        .is_some_and(|l| l.len() > MAX_SIM_LABEL_LEN)
    {
        return Err(bad(format!(
            "label must be at most {MAX_SIM_LABEL_LEN} bytes"
        )));
    }
    Ok(())
}

/// Map post-validation `patcher_bridge` failures directly to 502 Bad Gateway.
/// Inputs (`agent`, `action`, `target`) are already validated before invoking `patcher_bridge`.
fn map_patcher_error(msg: String) -> Response {
    err(StatusCode::BAD_GATEWAY, msg)
}

/// Load a session's canonical `ContextView` JSON (live or archived), returning 404 when missing.
async fn load_session_context(st: &Arc<AppState>, id: &str) -> Result<Value, Response> {
    let Json(view) = crate::context::context(State(st.clone()), Path(id.to_string())).await?;
    Ok(view)
}

/// Convert stored `ContextVersion` records into sanitized JSON enriched with `at_point`/`turn`
/// from the context view's event log, stripping any on-disk prompt filename.
fn merge_versions(disk_versions: &[ContextVersion], view: &Value) -> Vec<Value> {
    let view_versions = view
        .get("versions")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    if disk_versions.is_empty() {
        return view_versions;
    }

    let by_n: HashMap<u64, &Value> = view_versions
        .iter()
        .filter_map(|v| {
            let n = v
                .get("n")
                .or_else(|| v.get("version"))
                .and_then(Value::as_u64)?;
            Some((n, v))
        })
        .collect();

    disk_versions
        .iter()
        .map(|v| {
            let mut j = serde_json::to_value(v).unwrap_or(Value::Null);
            j["summary"] = json!(v.changes.summary());
            // Never expose internal on-disk prompt filenames in API responses.
            if let Some(p) = j.pointer_mut("/changes/system_prompt") {
                if let Some(o) = p.as_object_mut() {
                    o.remove("file");
                }
            }
            if let Some(ev) = by_n.get(&(v.n as u64)) {
                if let Some(at_point) = ev.get("at_point").and_then(Value::as_u64) {
                    j["at_point"] = json!(at_point);
                }
                if let Some(turn) = ev.get("turn").and_then(Value::as_u64) {
                    j["turn"] = json!(turn);
                }
            }
            j
        })
        .collect()
}

/// Heuristic fallback USD / 1M input token price by model name, defaulting to `$3.0/1M`.
fn infer_input_price_per_m(model: Option<&str>) -> f64 {
    let m = model.unwrap_or("").to_ascii_lowercase();
    if m.contains("opus") {
        15.0
    } else if m.contains("haiku") {
        0.80
    } else if m.contains("sonnet") {
        3.0
    } else if m.contains("gpt-5") || m.contains("o3") || m.contains("o1") || m.contains("codex") {
        2.50
    } else if m.contains("gpt-4o-mini") || m.contains("flash") {
        0.15
    } else if m.contains("gemini") {
        1.25
    } else {
        DEFAULT_INPUT_PRICE_PER_M
    }
}

/// Resolve the session's input token price ($ / 1M input tokens) from gateway meter/catalogue
/// pricing when available, falling back to model-family defaults (`$3.0/1M` if unpriced).
async fn resolve_input_price(st: &Arc<AppState>, id: &str, model: Option<&str>) -> f64 {
    let live_route = st.live(id).and_then(|lv| lock(&lv.state).cur.route.clone());

    if st.external_tools && (live_route.is_some() || model.is_some()) {
        let st2 = st.clone();
        let route = live_route.clone();
        let model_owned = model.map(str::to_string);
        if let Ok(Some(rate)) = blocking(move || {
            let gw = st2.gateway();
            for key in [route.as_deref(), model_owned.as_deref()]
                .into_iter()
                .flatten()
            {
                if let Some(mp) = gw.meter_prices.get(key) {
                    if mp.in_per_m.is_finite() && mp.in_per_m > 0.0 {
                        return Some(mp.in_per_m);
                    }
                }
                if let Some(gm) = gw
                    .models
                    .iter()
                    .find(|m| (m.id == key || m.upstream == key) && m.billing != "unpriced")
                {
                    if let Some(per_tok) = gm.cost_per_token.input {
                        let per_m = per_tok * 1_000_000.0;
                        if per_m.is_finite() && per_m > 0.0 {
                            return Some(per_m);
                        }
                    }
                }
            }
            None
        })
        .await
        {
            return rate;
        }
    }

    infer_input_price_per_m(model)
}

/// Determine the current cached prefix size in tokens from a session's `ContextView`:
/// 1. Sum of non-turn/static prefix categories (`latest.categories` excluding messages/free/buffer).
/// 2. Fallback to `latest.total`.
/// 3. Fallback to the latest observed `cache_read` (or point `total`) in `series`/`points`.
fn current_prefix_tokens(view: &Value) -> u64 {
    if let Some(cats) = view.pointer("/latest/categories").and_then(Value::as_array) {
        let static_sum: u64 = cats
            .iter()
            .filter(|c| {
                let kind = c.get("kind").and_then(Value::as_str).unwrap_or("");
                let id = c.get("id").and_then(Value::as_str).unwrap_or("");
                !matches!(kind, "free" | "buffer")
                    && !id.is_empty()
                    && !NON_PREFIX_CATEGORY_IDS.contains(&id)
            })
            .filter_map(|c| c.get("tokens").and_then(Value::as_u64))
            .sum();
        if static_sum > 0 {
            return static_sum;
        }
    }

    if let Some(total) = view.pointer("/latest/total").and_then(Value::as_u64) {
        if total > 0 {
            return total;
        }
    }

    let points = view
        .get("series")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .or_else(|| view.get("points").and_then(Value::as_array));

    if let Some(pts) = points {
        if let Some(cr) = pts
            .iter()
            .rev()
            .filter_map(|p| p.get("cache_read").and_then(Value::as_u64))
            .find(|&n| n > 0)
        {
            return cr;
        }
        if let Some(tot) = pts
            .iter()
            .rev()
            .filter_map(|p| p.get("total").and_then(Value::as_u64))
            .find(|&n| n > 0)
        {
            return tot;
        }
    }

    0
}

/// `GET /api/v1/sessions/{id}/context/cache`
pub async fn session_cache(
    State(st): St,
    Path(id): Path<String>,
) -> Result<Json<CacheInspectorDoc>, Response> {
    let view = load_session_context(&st, &id).await?;
    let agent = view["agent"].as_str().unwrap_or("").to_string();
    let model = view
        .pointer("/latest/model")
        .and_then(Value::as_str)
        .or_else(|| view.get("model").and_then(Value::as_str))
        .map(str::to_string)
        .or_else(|| {
            st.live(&id)
                .and_then(|lv| lock(&lv.state).model_reported.clone())
        });

    let home = st.home.clone();
    let id_for_versions = id.clone();
    let disk_versions = blocking(move || ctxversion::load(&home, &id_for_versions)).await?;
    let versions = merge_versions(&disk_versions, &view);

    let price = resolve_input_price(&st, &id, model.as_deref()).await;
    let doc = cache_analysis::analyze_context_view(
        &id,
        &agent,
        model.as_deref(),
        &view,
        &versions,
        price,
    );
    Ok(Json(doc))
}

/// `POST /api/v1/sessions/{id}/context/cache/simulate`
pub async fn simulate_cache(
    State(st): St,
    Path(id): Path<String>,
    Json(req): Json<CacheSimRequest>,
) -> Result<Json<Value>, Response> {
    validate_sim_request(&req)?;
    let view = load_session_context(&st, &id).await?;
    let model = view
        .pointer("/latest/model")
        .and_then(Value::as_str)
        .or_else(|| view.get("model").and_then(Value::as_str))
        .map(str::to_string)
        .or_else(|| {
            st.live(&id)
                .and_then(|lv| lock(&lv.state).model_reported.clone())
        });

    let prefix = current_prefix_tokens(&view);
    let price = resolve_input_price(&st, &id, model.as_deref()).await;
    let effective_price = if price.is_finite() && price > 0.0 {
        price
    } else {
        DEFAULT_INPUT_PRICE_PER_M
    };
    let doc = cache_analysis::simulate_manipulation(prefix, effective_price, &req);
    let mut val = serde_json::to_value(&doc)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if let Some(obj) = val.as_object_mut() {
        obj.entry("input_price_per_m")
            .or_insert_with(|| json!(effective_price));
    }
    Ok(Json(val))
}

/// `GET /api/v1/patcher/overview`
pub async fn patcher_overview() -> Result<Json<Value>, Response> {
    if let Some(cached) = perf_api::get_patcher_cached(perf_api::PATCHER_OVERVIEW_CACHE_KEY) {
        return Ok(Json(cached));
    }
    let doc = blocking(patcher_bridge::read_overview).await?;
    let val = serde_json::to_value(&doc)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if doc.error.is_none() || !doc.installed {
        perf_api::set_patcher_cached(perf_api::PATCHER_OVERVIEW_CACHE_KEY, val.clone());
    }
    Ok(Json(val))
}

/// `GET /api/v1/patcher/prompts?agent=<name>`
pub async fn patcher_prompts(
    Query(q): Query<PatcherPromptsQuery>,
) -> Result<Json<Value>, Response> {
    let agent = validate_agent(&q.agent)?;
    let cache_key = perf_api::patcher_prompts_cache_key(&agent);
    if let Some(cached) = perf_api::get_patcher_cached(&cache_key) {
        return Ok(Json(cached));
    }
    let res = blocking(move || patcher_bridge::read_prompts(&agent)).await?;
    let doc = res.map_err(map_patcher_error)?;
    let val = serde_json::to_value(&doc)
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if doc.error.is_none() {
        perf_api::set_patcher_cached(cache_key, val.clone());
    }
    Ok(Json(val))
}

/// `POST /api/v1/patcher/action`
pub async fn patcher_action(
    State(st): St,
    Json(body): Json<PatcherActionBody>,
) -> Result<Json<PatcherPromptsDoc>, Response> {
    let agent = validate_agent(&body.agent)?;
    let (action, target) = validate_action(&body.action, body.target.as_deref())?;
    let should_reload_inventory = matches!(action.as_str(), "apply" | "depatch");

    // Invalidate before and after executing the action so no concurrent or subsequent GET serves
    // stale overview/prompt payloads.
    perf_api::invalidate_patcher_cache();

    let st2 = st.clone();
    let res = blocking(move || -> Result<PatcherPromptsDoc, String> {
        let action_res = patcher_bridge::run_action(&agent, &action, target.as_deref());
        perf_api::invalidate_patcher_cache();
        action_res?;
        if should_reload_inventory {
            let _ = st2.reload_inventory();
        }
        patcher_bridge::read_prompts(&agent)
    })
    .await?;

    res.map(Json).map_err(map_patcher_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aura_core::ctxversion::{Changes, PromptEdit};

    #[test]
    fn validates_agents_strictly() {
        for ok in ["claude", "codex", "qwen", "kimi", "agy", "grok"] {
            assert_eq!(validate_agent(ok).unwrap(), ok);
        }
        for bad_agent in [
            "",
            "   ",
            "unknown",
            "CLAUDE",
            "../claude",
            "--help",
            "claude;rm",
            "claude\n",
            " claude",
        ] {
            let err = validate_agent(bad_agent).unwrap_err();
            assert_eq!(err.status(), StatusCode::BAD_REQUEST, "{bad_agent:?}");
        }
    }

    #[test]
    fn validates_actions_and_targets_strictly() {
        assert_eq!(
            validate_action("toggle", Some("system/core_rules")).unwrap(),
            ("toggle".into(), Some("system/core_rules".into()))
        );
        assert_eq!(
            validate_action("suppress", Some("api/integration_v1")).unwrap(),
            ("suppress".into(), Some("api/integration_v1".into()))
        );
        assert_eq!(
            validate_action("enable", Some("block-a.v2")).unwrap(),
            ("enable".into(), Some("block-a.v2".into()))
        );
        assert_eq!(
            validate_action("apply", None).unwrap(),
            ("apply".into(), None)
        );
        assert_eq!(
            validate_action("depatch", Some("")).unwrap(),
            ("depatch".into(), None)
        );

        // Missing required target
        for act in ["toggle", "suppress", "enable"] {
            assert_eq!(
                validate_action(act, None).unwrap_err().status(),
                StatusCode::BAD_REQUEST
            );
            assert_eq!(
                validate_action(act, Some("   ")).unwrap_err().status(),
                StatusCode::BAD_REQUEST
            );
        }
        // Malformed targets (flag injection, traversal, shell chars, spaces, ampersand, oversized)
        let huge = "a".repeat(MAX_TARGET_LEN + 1);
        for bad_t in [
            "--flag",
            "../escape",
            "a\\b",
            " leading",
            "trailing ",
            "foo & calc",
            "foo bar",
            "API & Integration",
            "a;ls",
            "a:b",
            huge.as_str(),
        ] {
            assert_eq!(
                validate_action("toggle", Some(bad_t)).unwrap_err().status(),
                StatusCode::BAD_REQUEST,
                "{bad_t:?}"
            );
        }
        // Unexpected target on agent-wide action
        assert_eq!(
            validate_action("apply", Some("block_1"))
                .unwrap_err()
                .status(),
            StatusCode::BAD_REQUEST
        );
        // Unknown action
        assert_eq!(
            validate_action("exec", Some("sh")).unwrap_err().status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn validation_400_responses_truncate_reflected_input() {
        use axum::body::to_bytes;

        let giant = "x".repeat(2048);

        for resp in [
            validate_agent(&giant).unwrap_err(),
            validate_action(&giant, None).unwrap_err(),
            validate_action("apply", Some(&giant)).unwrap_err(),
        ] {
            assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
            let bytes = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
            let text = String::from_utf8(bytes.to_vec()).unwrap();
            assert!(
                text.len() < 300,
                "expected truncated 400 body, got {} bytes",
                text.len()
            );
            assert!(text.contains('…'), "expected ellipsis in {text:?}");
        }
    }

    #[test]
    fn post_validation_patcher_errors_always_map_to_bad_gateway() {
        for msg in [
            "invalid json from subprocess",
            "unknown error from binary",
            "unsupported version on disk",
            "patcher binary exited 1",
        ] {
            assert_eq!(
                map_patcher_error(msg.to_string()).status(),
                StatusCode::BAD_GATEWAY,
                "{msg}"
            );
        }
    }

    #[test]
    fn validates_sim_request_bounds() {
        let ok = CacheSimRequest {
            delta_prefix_tokens: -2_000_000,
            turns_ahead: Some(10),
            label: Some("trim mcp".into()),
        };
        assert!(validate_sim_request(&ok).is_ok());

        for bad_delta in [2_000_001, -2_000_001, i64::MIN, i64::MAX] {
            let r = CacheSimRequest {
                delta_prefix_tokens: bad_delta,
                turns_ahead: Some(5),
                label: None,
            };
            assert_eq!(
                validate_sim_request(&r).unwrap_err().status(),
                StatusCode::BAD_REQUEST
            );
        }

        let zero_turns = CacheSimRequest {
            delta_prefix_tokens: -100,
            turns_ahead: Some(0),
            label: None,
        };
        assert_eq!(
            validate_sim_request(&zero_turns).unwrap_err().status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn computes_current_prefix_tokens_with_fallbacks() {
        // 1. Static prefix categories preferred over messages & free_space
        let with_cats = json!({
            "latest": {
                "total": 90_000,
                "categories": [
                    {"id": "system_prompt", "tokens": 12_000, "kind": "used"},
                    {"id": "mcp_tools", "tokens": 8_000, "kind": "used"},
                    {"id": "messages", "tokens": 70_000, "kind": "used"},
                    {"id": "free_space", "tokens": 110_000, "kind": "free"}
                ]
            },
            "series": [{"total": 90_000, "cache_read": 50_000}]
        });
        assert_eq!(current_prefix_tokens(&with_cats), 20_000);

        // 2. Falls back to latest.total when no static categories
        let with_total = json!({
            "latest": {
                "total": 42_000,
                "categories": [{"id": "messages", "tokens": 42_000, "kind": "used"}]
            },
            "series": [{"total": 42_000, "cache_read": 35_000}]
        });
        assert_eq!(current_prefix_tokens(&with_total), 42_000);

        // 3. Falls back to latest series cache_read when latest.total is absent/zero
        let with_cache_read = json!({
            "latest": {},
            "series": [
                {"total": 30_000, "cache_read": 18_000},
                {"total": 35_000, "cache_read": 24_500}
            ]
        });
        assert_eq!(current_prefix_tokens(&with_cache_read), 24_500);

        // 4. Empty view returns 0 without panicking
        assert_eq!(current_prefix_tokens(&json!({})), 0);
    }

    #[test]
    fn merges_versions_and_strips_prompt_filename() {
        let disk = vec![ContextVersion {
            n: 2,
            at_turn: 3,
            created_at: "2026-11-23T00:00:00Z".into(),
            reason: "apply".into(),
            restored_from: None,
            changes: Changes {
                mcp_off: vec!["github".into()],
                skills_off: false,
                system_prompt: Some(PromptEdit {
                    mode: "append".into(),
                    file: "prompt-v2.txt".into(),
                    chars: 42,
                    lines: 2,
                }),
            },
            applied_via: "live+resume".into(),
            claude_folder_key: None,
            key_error: None,
            total_before: Some(40_000),
            total_after: Some(32_000),
        }];
        let view = json!({
            "versions": [{"n": 2, "turn": 3, "at_point": 7}]
        });
        let merged = merge_versions(&disk, &view);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0]["at_point"], 7);
        assert!(merged[0].pointer("/changes/system_prompt/file").is_none());
        assert_eq!(merged[0]["changes"]["system_prompt"]["chars"], 42);
    }

    #[test]
    fn defaults_unpriced_model_to_three_dollars() {
        assert!((infer_input_price_per_m(None) - 3.0).abs() < 1e-9);
        assert!((infer_input_price_per_m(Some("custom-unpriced-model")) - 3.0).abs() < 1e-9);
        assert!((infer_input_price_per_m(Some("claude-opus-4-6")) - 15.0).abs() < 1e-9);
    }

    #[tokio::test]
    async fn handlers_enforce_validation_404_and_recorded_session_analysis() {
        const SID: &str = "11111111-2222-3333-4444-555555555555";
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("aura-home");
        std::fs::create_dir_all(home.join(format!("sessions/{SID}"))).unwrap();
        std::fs::write(
            home.join("launches.jsonl"),
            format!(
                "{}\n",
                json!({
                    "session": SID,
                    "agent": "claude",
                    "build": "default",
                    "cwd": dir.path().to_string_lossy(),
                    "start": "2026-11-23T12:00:00Z",
                })
            ),
        )
        .unwrap();
        let events = [
            json!({"seq": 1, "t": 1_763_900_000_000u64, "type": "session_started", "model_reported": "claude-sonnet-4-5"}),
            json!({"seq": 2, "t": 1_763_900_001_000u64, "type": "user_prompt", "text": "hello"}),
            json!({
                "seq": 3,
                "t": 1_763_900_002_000u64,
                "type": "context_usage",
                "snapshot": {
                    "source": "claude get_context_usage",
                    "model": "claude-sonnet-4-5",
                    "total": 45_000,
                    "categories": [
                        {"id": "system_prompt", "label": "System prompt", "tokens": 12_000, "kind": "used"},
                        {"id": "mcp_tools", "label": "MCP tools", "tokens": 8_000, "kind": "used"},
                        {"id": "messages", "label": "Messages", "tokens": 25_000, "kind": "used"}
                    ]
                }
            }),
            json!({"seq": 4, "t": 1_763_900_003_000u64, "type": "usage", "context_used": 45_000, "context_cache_read": 18_000}),
            json!({"seq": 5, "t": 1_763_900_004_000u64, "type": "turn_end"}),
        ];
        let mut lines = String::new();
        for ev in &events {
            lines.push_str(&ev.to_string());
            lines.push('\n');
        }
        std::fs::write(home.join(format!("sessions/{SID}/events.jsonl")), lines).unwrap();

        let mut cfg = crate::ServerConfig::new(dir.path().to_path_buf());
        cfg.port = 0;
        cfg.home = home;
        cfg.claude_home = dir.path().to_path_buf();
        cfg.external_tools = false;
        cfg.warm = false;

        let (_addr, _token, handle) = crate::start(cfg).await.unwrap();
        let st = handle.state.clone();

        // 1. Missing session -> 404 (never panics)
        let err = session_cache(State(st.clone()), Path("does_not_exist".into()))
            .await
            .unwrap_err();
        assert_eq!(err.status(), StatusCode::NOT_FOUND);

        let err = simulate_cache(
            State(st.clone()),
            Path("does_not_exist".into()),
            Json(CacheSimRequest {
                delta_prefix_tokens: -1_000,
                turns_ahead: Some(5),
                label: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status(), StatusCode::NOT_FOUND);

        // 2. Input validation -> 400
        let err = simulate_cache(
            State(st.clone()),
            Path(SID.into()),
            Json(CacheSimRequest {
                delta_prefix_tokens: 2_000_001,
                turns_ahead: Some(5),
                label: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);

        let err = patcher_prompts(Query(PatcherPromptsQuery {
            agent: "unknown".into(),
        }))
        .await
        .unwrap_err();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);

        let err = patcher_action(
            State(st.clone()),
            Json(PatcherActionBody {
                agent: "claude".into(),
                action: "toggle".into(),
                target: Some("--evil".into()),
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);

        let err = patcher_action(
            State(st.clone()),
            Json(PatcherActionBody {
                agent: "claude".into(),
                action: "exec".into(),
                target: None,
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);

        // 3. Valid recorded session GET /context/cache -> 200
        let Json(doc) = session_cache(State(st.clone()), Path(SID.into()))
            .await
            .unwrap();
        assert_eq!(doc.session_id, SID);
        assert_eq!(doc.agent, "claude");
        assert_eq!(doc.model.as_deref(), Some("claude-sonnet-4-5"));
        assert_eq!(doc.summary.total_calls, 1);
        assert!(!doc.breakpoints.is_empty());

        // 4. Valid recorded session POST /context/cache/simulate -> 200 (with input_price_per_m)
        let Json(sim_val) = simulate_cache(
            State(st.clone()),
            Path(SID.into()),
            Json(CacheSimRequest {
                delta_prefix_tokens: -4_000,
                turns_ahead: Some(10),
                label: Some("Drop MCP".into()),
            }),
        )
        .await
        .unwrap();
        let sim_price = sim_val["input_price_per_m"]
            .as_f64()
            .expect("simulate response must include input_price_per_m");
        assert!((sim_price - 3.0).abs() < 1e-9);
        let sim: aura_core::cache_analysis::CacheSimDoc = serde_json::from_value(sim_val).unwrap();
        assert_eq!(sim.current_prefix_tokens, 20_000);
        assert_eq!(sim.new_prefix_tokens, 16_000);
        assert_eq!(sim.delta_prefix_tokens, -4_000);
        assert_eq!(sim.turns.len(), 10);
        assert!(sim.one_turn_bust_cost_usd > 0.0);

        handle.stop().await;
    }

    #[tokio::test]
    async fn patcher_getters_hit_warm_ttl_cache_without_spawning_python() {
        let _guard = perf_api::PATCHER_CACHE_TEST_LOCK.lock().await;
        perf_api::invalidate_patcher_cache();
        let overview_payload = json!({
            "installed": true,
            "binary": "/usr/local/bin/agent-patcher",
            "error": null,
            "agents": []
        });
        let prompts_payload = json!({
            "agent": "claude",
            "summary": null,
            "blocks": [],
            "error": null
        });

        perf_api::set_patcher_cached(
            perf_api::PATCHER_OVERVIEW_CACHE_KEY,
            overview_payload.clone(),
        );
        perf_api::set_patcher_cached(
            perf_api::patcher_prompts_cache_key("claude"),
            prompts_payload.clone(),
        );

        let Json(before) = perf_api::live_perf_handler().await;
        let hits_before = before["cache_hits"].as_u64().unwrap();

        let t0 = std::time::Instant::now();
        let Json(ov) = patcher_overview().await.unwrap();
        let Json(pr) = patcher_prompts(Query(PatcherPromptsQuery {
            agent: "claude".into(),
        }))
        .await
        .unwrap();
        let elapsed = t0.elapsed();

        assert_eq!(ov, overview_payload);
        assert_eq!(pr, prompts_payload);
        assert!(
            elapsed < std::time::Duration::from_millis(200),
            "warm cache hits should be sub-millisecond, got {elapsed:?}"
        );

        let Json(after) = perf_api::live_perf_handler().await;
        assert!(
            after["cache_hits"].as_u64().unwrap() >= hits_before + 2,
            "expected at least 2 cache hits (before={hits_before}, after={})",
            after["cache_hits"]
        );

        perf_api::invalidate_patcher_cache();
        assert!(perf_api::patcher_cache()
            .get(perf_api::PATCHER_OVERVIEW_CACHE_KEY)
            .is_none());
        assert!(perf_api::patcher_cache()
            .get(&perf_api::patcher_prompts_cache_key("claude"))
            .is_none());
    }
}
