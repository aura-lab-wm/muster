//! Live API latency instrumentation (`Server-Timing` middleware), `/api/v1/perf/live` endpoint,
//! and shared short-TTL cache helpers for the patcher bridge endpoints.
//!
//! Security notes:
//! - Mounted inside `security::guard` (loopback-only `Host`, pinned `Origin`, session cookie,
//!   `Cache-Control: no-store`, no CORS).
//! - Route keys are normalized via [`crate::perf_cache::normalize_route`] so session IDs, UUIDs,
//!   and query strings are never stored, and unmatched 404/401/403 probes are collapsed to
//!   `"/api/v1/unmatched"` so arbitrary paths cannot consume the tracker's route budget or leak
//!   raw path inputs.

use crate::perf_cache::{normalize_route, ApiLatencyTracker, TtlCache};
use axum::extract::Request;
use axum::http::header::{HeaderName, HeaderValue};
use axum::http::StatusCode;
use axum::middleware::Next;
use axum::response::Response;
use axum::Json;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Standard W3C `Server-Timing` response header name.
pub const SERVER_TIMING_HEADER: HeaderName = HeaderName::from_static("server-timing");

/// Warm-tab cache TTL for `/api/v1/patcher/overview` and `/api/v1/patcher/prompts`.
pub const PATCHER_CACHE_TTL: Duration = Duration::from_secs(5);

/// Maximum concurrent cached entries in [`patcher_cache()`] (1 overview + per-agent prompts).
pub const PATCHER_CACHE_MAX_ENTRIES: usize = 64;

/// Cache key for `/api/v1/patcher/overview`.
pub const PATCHER_OVERVIEW_CACHE_KEY: &str = "patcher:overview";

/// Collapsed route label for unmatched 404/401/403 API probes.
const UNMATCHED_API_ROUTE: &str = "/api/v1/unmatched";

static SERVER_START: OnceLock<Instant> = OnceLock::new();
static LIVE_TRACKER: OnceLock<ApiLatencyTracker> = OnceLock::new();
static PATCHER_CACHE: OnceLock<TtlCache<Value>> = OnceLock::new();
static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static CACHE_MISSES: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub(crate) static PATCHER_CACHE_TEST_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());

/// Initialize the process uptime anchor (safe to call at server startup or lazily on demand).
pub fn init_uptime() {
    let _ = SERVER_START.get_or_init(Instant::now);
}

/// Whole seconds elapsed since the server performance clock was anchored.
pub fn uptime_s() -> u64 {
    SERVER_START.get_or_init(Instant::now).elapsed().as_secs()
}

/// Process-wide live API latency tracker shared across all HTTP requests.
pub fn live_tracker() -> &'static ApiLatencyTracker {
    LIVE_TRACKER.get_or_init(ApiLatencyTracker::new)
}

/// Shared 5-second TTL cache for patcher overview and prompt list JSON payloads.
pub fn patcher_cache() -> &'static TtlCache<Value> {
    PATCHER_CACHE.get_or_init(|| TtlCache::new(PATCHER_CACHE_TTL, PATCHER_CACHE_MAX_ENTRIES))
}

/// Canonical cache key for `/api/v1/patcher/prompts?agent=<agent>`.
pub fn patcher_prompts_cache_key(agent: &str) -> String {
    format!("patcher:prompts:{agent}")
}

/// Look up a cached patcher JSON response, updating live cache hit/miss counters.
pub fn get_patcher_cached(key: &str) -> Option<Value> {
    match patcher_cache().get(key) {
        Some(value) => {
            CACHE_HITS.fetch_add(1, Ordering::Relaxed);
            Some(value)
        }
        None => {
            CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
            None
        }
    }
}

/// Store a patcher JSON response in the shared 5-second TTL cache.
pub fn set_patcher_cached(key: impl Into<String>, value: Value) {
    patcher_cache().insert(key.into(), value);
}

/// Clear all cached patcher responses. Must be called after any `POST /api/v1/patcher/action`
/// so subsequent overview/prompt reads immediately reflect mutations.
pub fn invalidate_patcher_cache() {
    patcher_cache().clear();
}

/// Increment the live cache hit counter (for callers using `patcher_cache()` or other caches).
#[allow(dead_code)]
pub fn record_cache_hit() {
    CACHE_HITS.fetch_add(1, Ordering::Relaxed);
}

/// Increment the live cache miss counter (for callers using `patcher_cache()` or other caches).
#[allow(dead_code)]
pub fn record_cache_miss() {
    CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
}

/// Format a standards-compliant W3C `Server-Timing` value: `muster;dur=<ms:.2>`.
pub fn format_server_timing(elapsed_ms: f64) -> String {
    let clamped = if elapsed_ms.is_finite() && elapsed_ms >= 0.0 {
        elapsed_ms
    } else {
        0.0
    };
    format!("muster;dur={clamped:.2}")
}

/// True when `path` targets the versioned REST API (`/api/v1` or `/api/v1/...`).
fn is_api_v1_path(path: &str) -> bool {
    path == "/api/v1" || path.starts_with("/api/v1/")
}

/// Axum middleware that measures real wall-clock latency for every `/api/v1/*` request,
/// appends a standards-compliant `Server-Timing: muster;dur=<ms:.2>` header, and records
/// the normalized route duration into [`live_tracker()`].
pub async fn timing_middleware(req: Request, next: Next) -> Response {
    init_uptime();

    let raw_path = req.uri().path().to_string();
    if !is_api_v1_path(&raw_path) {
        return next.run(req).await;
    }

    let started = Instant::now();
    let mut resp = next.run(req).await;
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;

    if let Ok(header_val) = HeaderValue::from_str(&format_server_timing(elapsed_ms)) {
        resp.headers_mut().append(SERVER_TIMING_HEADER, header_val);
    }

    // Collapse 404/401/403 paths so arbitrary probes cannot consume the tracker's
    // route cardinality budget or leak raw URL inputs.
    let route = if matches!(
        resp.status(),
        StatusCode::NOT_FOUND | StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ) {
        UNMATCHED_API_ROUTE.to_string()
    } else {
        normalize_route(&raw_path)
    };

    live_tracker().record(&route, elapsed_ms);
    resp
}

/// `GET /api/v1/perf/live` — returns live server per-route latency stats, uptime, and cache counters.
pub async fn live_perf_handler() -> Json<Value> {
    Json(json!({
        "routes": live_tracker().snapshot(),
        "uptime_s": uptime_s(),
        "cache_hits": CACHE_HITS.load(Ordering::Relaxed),
        "cache_misses": CACHE_MISSES.load(Ordering::Relaxed),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::get;
    use axum::{middleware, Router};
    use tokio::net::TcpListener;

    #[test]
    fn format_server_timing_matches_w3c_spec() {
        assert_eq!(format_server_timing(0.0), "muster;dur=0.00");
        assert_eq!(format_server_timing(0.426), "muster;dur=0.43");
        assert_eq!(format_server_timing(12.341), "muster;dur=12.34");
        assert_eq!(format_server_timing(-5.0), "muster;dur=0.00");
        assert_eq!(format_server_timing(f64::NAN), "muster;dur=0.00");
        assert_eq!(format_server_timing(f64::INFINITY), "muster;dur=0.00");
    }

    fn parse_muster_server_timing(header: &str) -> f64 {
        let dur = header
            .strip_prefix("muster;dur=")
            .unwrap_or_else(|| panic!("expected `muster;dur=<ms:.2>`, got {header:?}"));
        let (_, frac) = dur
            .split_once('.')
            .unwrap_or_else(|| panic!("expected two decimal places in {header:?}"));
        assert_eq!(
            frac.len(),
            2,
            "expected exactly two decimal places in {header:?}"
        );
        let ms: f64 = dur
            .parse()
            .unwrap_or_else(|e| panic!("invalid duration in {header:?}: {e}"));
        assert!(ms.is_finite() && ms >= 0.0, "unexpected ms: {ms}");
        ms
    }

    #[tokio::test]
    async fn timing_middleware_sets_server_timing_and_records_api_routes() {
        let app = Router::new()
            .route("/api/v1/ping", get(|| async { "pong" }))
            .route(
                "/api/v1/sessions/{id}/context",
                get(|| async { Json(json!({"ok": true})) }),
            )
            .route("/api/v1/perf/live", get(live_perf_handler))
            .route("/assets/app.js", get(|| async { "console.log(1);" }))
            .layer(middleware::from_fn(timing_middleware));

        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::new();

        // 1. Standard /api/v1/* route gets a valid Server-Timing header.
        let r_ping = client
            .get(format!("http://{addr}/api/v1/ping"))
            .send()
            .await
            .unwrap();
        assert_eq!(r_ping.status(), StatusCode::OK);
        let st_ping = r_ping
            .headers()
            .get("server-timing")
            .expect("missing Server-Timing header on /api/v1/ping")
            .to_str()
            .unwrap();
        parse_muster_server_timing(st_ping);

        // 2. Parameterized session route gets Server-Timing and normalized route key.
        let r_sess = client
            .get(format!(
                "http://{addr}/api/v1/sessions/secret-id-99/context"
            ))
            .send()
            .await
            .unwrap();
        assert_eq!(r_sess.status(), StatusCode::OK);
        let st_sess = r_sess
            .headers()
            .get("server-timing")
            .expect("missing Server-Timing header on session route")
            .to_str()
            .unwrap();
        parse_muster_server_timing(st_sess);

        // 3. Static non-API route does NOT receive Server-Timing.
        let r_asset = client
            .get(format!("http://{addr}/assets/app.js"))
            .send()
            .await
            .unwrap();
        assert_eq!(r_asset.status(), StatusCode::OK);
        assert!(
            r_asset.headers().get("server-timing").is_none(),
            "non-API route should not have Server-Timing"
        );

        // 4. Unmatched 404 probe does not leak raw path into tracker.
        let r_404 = client
            .get(format!("http://{addr}/api/v1/unmatched-probe-secret"))
            .send()
            .await
            .unwrap();
        assert_eq!(r_404.status(), StatusCode::NOT_FOUND);
        assert!(r_404.headers().get("server-timing").is_some());

        // 5. /api/v1/perf/live returns the expected JSON shape and excludes raw IDs / 404 probes.
        let r_live = client
            .get(format!("http://{addr}/api/v1/perf/live"))
            .send()
            .await
            .unwrap();
        assert_eq!(r_live.status(), StatusCode::OK);
        let st_live = r_live
            .headers()
            .get("server-timing")
            .expect("missing Server-Timing header on /api/v1/perf/live")
            .to_str()
            .unwrap();
        parse_muster_server_timing(st_live);

        let body: Value = r_live.json().await.unwrap();
        let obj = body.as_object().expect("perf/live response must be object");
        let routes = obj
            .get("routes")
            .and_then(Value::as_array)
            .expect("routes must be an array");
        assert!(
            obj.get("uptime_s").and_then(Value::as_u64).is_some(),
            "uptime_s must be an integer: {body}"
        );
        assert!(
            obj.get("cache_hits").and_then(Value::as_u64).is_some(),
            "cache_hits must be an integer: {body}"
        );
        assert!(
            obj.get("cache_misses").and_then(Value::as_u64).is_some(),
            "cache_misses must be an integer: {body}"
        );

        let route_names: Vec<&str> = routes
            .iter()
            .filter_map(|r| r.get("route").and_then(Value::as_str))
            .collect();
        assert!(
            route_names.contains(&"/api/v1/ping"),
            "expected /api/v1/ping in routes snapshot: {route_names:?}"
        );
        assert!(
            route_names.contains(&"/api/v1/sessions/:id/context"),
            "expected normalized session route in snapshot: {route_names:?}"
        );
        let routes_json = obj["routes"].to_string();
        assert!(
            !routes_json.contains("secret-id-99"),
            "raw session id must not appear in routes snapshot: {routes_json}"
        );
        assert!(
            !routes_json.contains("unmatched-probe-secret"),
            "unmatched 404 probe path must not appear in routes snapshot: {routes_json}"
        );

        server.abort();
    }

    #[tokio::test]
    async fn live_perf_handler_tracks_patcher_cache_hits_misses_and_invalidation() {
        let _guard = PATCHER_CACHE_TEST_LOCK.lock().await;
        let key = patcher_prompts_cache_key("claude_test_unit");
        invalidate_patcher_cache();

        let Json(before) = live_perf_handler().await;
        let hits_before = before["cache_hits"].as_u64().unwrap();
        let misses_before = before["cache_misses"].as_u64().unwrap();

        // Cold read -> miss
        assert!(get_patcher_cached(&key).is_none());

        // Populate -> warm read -> hit
        let sample = json!({"agent": "claude", "blocks": []});
        set_patcher_cached(key.clone(), sample.clone());
        assert_eq!(get_patcher_cached(&key), Some(sample));

        let Json(after_hit) = live_perf_handler().await;
        assert!(after_hit["cache_misses"].as_u64().unwrap() > misses_before);
        assert!(after_hit["cache_hits"].as_u64().unwrap() > hits_before);

        // Invalidate after mutation -> next read misses
        invalidate_patcher_cache();
        assert!(get_patcher_cached(&key).is_none());
    }

    #[tokio::test]
    async fn server_router_guards_perf_live_and_emits_server_timing() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = crate::ServerConfig::new(dir.path().to_path_buf());
        cfg.port = 0;
        cfg.home = dir.path().join("muster-home");
        cfg.claude_home = dir.path().to_path_buf();
        cfg.external_tools = false;
        cfg.warm = false;

        let (addr, token, handle) = crate::start(cfg).await.unwrap();
        let client = reqwest::Client::new();
        let cookie = format!("{}={token}", crate::cookie_name(addr.port()));

        // 1. Unauthenticated request to /api/v1/perf/live is rejected with 401 before timing runs.
        let unauth = client
            .get(format!("http://{addr}/api/v1/perf/live"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);
        assert!(unauth.headers().get("server-timing").is_none());
        assert!(unauth
            .headers()
            .get("access-control-allow-origin")
            .is_none());

        // 2. Hostile Origin is rejected with 403 even with a valid session cookie.
        let hostile = client
            .get(format!("http://{addr}/api/v1/perf/live"))
            .header("Cookie", &cookie)
            .header("Origin", "https://evil.example")
            .send()
            .await
            .unwrap();
        assert_eq!(hostile.status(), StatusCode::FORBIDDEN);
        assert!(hostile.headers().get("server-timing").is_none());
        assert!(hostile
            .headers()
            .get("access-control-allow-origin")
            .is_none());

        // 3. Authenticated /api/v1/bootstrap carries W3C Server-Timing and records into tracker.
        let boot = client
            .get(format!("http://{addr}/api/v1/bootstrap"))
            .header("Cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(boot.status(), StatusCode::OK);
        let st_boot = boot
            .headers()
            .get("server-timing")
            .expect("missing Server-Timing on /api/v1/bootstrap")
            .to_str()
            .unwrap();
        parse_muster_server_timing(st_boot);
        assert_eq!(
            boot.headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );

        // 4. Authenticated /api/v1/perf/live succeeds with Server-Timing, no-store, and route stats.
        let live = client
            .get(format!("http://{addr}/api/v1/perf/live"))
            .header("Cookie", &cookie)
            .send()
            .await
            .unwrap();
        assert_eq!(live.status(), StatusCode::OK);
        let st_live = live
            .headers()
            .get("server-timing")
            .expect("missing Server-Timing on /api/v1/perf/live")
            .to_str()
            .unwrap();
        parse_muster_server_timing(st_live);
        assert_eq!(
            live.headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert!(live.headers().get("access-control-allow-origin").is_none());

        let body: Value = live.json().await.unwrap();
        let routes = body["routes"].as_array().expect("routes array");
        assert!(
            routes
                .iter()
                .any(|r| r["route"].as_str() == Some("/api/v1/bootstrap")),
            "expected /api/v1/bootstrap in live perf snapshot: {body}"
        );

        handle.stop().await;
    }
}
