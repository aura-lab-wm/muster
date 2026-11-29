//! In-memory TTL response cache and rolling per-route API latency tracker.
//!
//! Designed for Muster's hot read endpoints (`/api/v1/patcher/overview`, `/api/v1/patcher/prompts`,
//! `/api/v1/doctor`) so repeated tab switches return in sub-millisecond time while any mutation
//! invalidates affected keys immediately, and API latency is tracked in fixed-memory ring buffers.

#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fmt;
use std::io::{self, Write};
use std::path::Path;
use std::sync::{Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

/// Maximum latency samples retained per normalized route group.
pub const MAX_SAMPLES: usize = 200;

/// Maximum distinct normalized route groups tracked before folding unknown paths into `/other`.
pub const MAX_ROUTES: usize = 128;

const OVERFLOW_ROUTE: &str = "/other";

fn read_lock<T>(rw: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    rw.read().unwrap_or_else(|e| e.into_inner())
}

fn write_lock<T>(rw: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    rw.write().unwrap_or_else(|e| e.into_inner())
}

fn mutex_lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// TtlCache
// ---------------------------------------------------------------------------

struct CacheEntry<V> {
    value: V,
    inserted_at: Instant,
    /// Monotonic tie-breaker so eviction is deterministic even when two inserts share an `Instant`.
    seq: u64,
}

struct CacheState<V> {
    entries: HashMap<String, CacheEntry<V>>,
    next_seq: u64,
}

/// Thread-safe, bounded, in-memory TTL response cache.
///
/// Warm hits take a shared read lock and clone `V` without write-lock contention. Expired entries
/// are evicted lazily on read and eagerly before capacity eviction on insert.
pub struct TtlCache<V> {
    ttl: Duration,
    max_entries: usize,
    state: RwLock<CacheState<V>>,
}

impl<V> fmt::Debug for TtlCache<V> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = read_lock(&self.state).entries.len();
        f.debug_struct("TtlCache")
            .field("ttl", &self.ttl)
            .field("max_entries", &self.max_entries)
            .field("entries", &len)
            .finish()
    }
}

impl<V: Clone> TtlCache<V> {
    /// Create a new cache where each entry lives for `ttl` and at most `max_entries` live entries
    /// are retained simultaneously. Passing `max_entries == 0` creates a no-op cache.
    pub fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            ttl,
            max_entries,
            state: RwLock::new(CacheState {
                entries: HashMap::with_capacity(max_entries.min(64)),
                next_seq: 0,
            }),
        }
    }

    /// Configured time-to-live for cache entries.
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Look up `key`, returning a cloned value if present and not expired.
    pub fn get(&self, key: &str) -> Option<V> {
        self.get_at(key, Instant::now())
    }

    fn get_at(&self, key: &str, now: Instant) -> Option<V> {
        let saw_expired = {
            let guard = read_lock(&self.state);
            match guard.entries.get(key) {
                Some(entry) if !self.is_expired(entry, now) => return Some(entry.value.clone()),
                Some(_) => true,
                None => false,
            }
        };

        if saw_expired {
            let mut guard = write_lock(&self.state);
            // Re-check under the write lock in case another writer refreshed this key in between.
            let still_expired = guard
                .entries
                .get(key)
                .is_some_and(|entry| self.is_expired(entry, now));
            if still_expired {
                guard.entries.remove(key);
            }
        }
        None
    }

    /// Insert or refresh `key` with `value`. When the cache is at capacity for a new key, all
    /// expired entries are purged first; if still full, the oldest entry is evicted.
    pub fn insert(&self, key: impl Into<String>, value: V) {
        self.insert_at(key, value, Instant::now());
    }

    fn insert_at(&self, key: impl Into<String>, value: V, now: Instant) {
        if self.max_entries == 0 || self.ttl.is_zero() {
            return;
        }
        let key = key.into();
        let mut guard = write_lock(&self.state);

        if !guard.entries.contains_key(&key) && guard.entries.len() >= self.max_entries {
            guard.entries.retain(|_, e| !self.is_expired(e, now));
            while guard.entries.len() >= self.max_entries {
                let oldest_key = guard
                    .entries
                    .iter()
                    .min_by_key(|(_, e)| (e.inserted_at, e.seq))
                    .map(|(k, _)| k.clone());
                match oldest_key {
                    Some(k) => {
                        guard.entries.remove(&k);
                    }
                    None => break,
                }
            }
        }

        guard.next_seq = guard.next_seq.wrapping_add(1);
        let seq = guard.next_seq;
        guard.entries.insert(
            key,
            CacheEntry {
                value,
                inserted_at: now,
                seq,
            },
        );
    }

    /// Immediately remove a single cached key if present.
    pub fn invalidate(&self, key: &str) {
        write_lock(&self.state).entries.remove(key);
    }

    /// Immediately remove every cached key starting with `prefix`.
    pub fn invalidate_prefix(&self, prefix: &str) {
        write_lock(&self.state)
            .entries
            .retain(|k, _| !k.starts_with(prefix));
    }

    /// Remove all cached entries.
    pub fn clear(&self) {
        write_lock(&self.state).entries.clear();
    }

    /// Number of currently non-expired entries in the cache.
    pub fn len(&self) -> usize {
        let now = Instant::now();
        read_lock(&self.state)
            .entries
            .values()
            .filter(|e| !self.is_expired(e, now))
            .count()
    }

    /// Whether the cache currently holds no non-expired entries.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[inline]
    fn is_expired(&self, entry: &CacheEntry<V>, now: Instant) -> bool {
        now.saturating_duration_since(entry.inserted_at) >= self.ttl
    }
}

// ---------------------------------------------------------------------------
// Route normalization & rolling latency tracker
// ---------------------------------------------------------------------------

/// Normalize an HTTP request path into a low-cardinality route group so session IDs, UUIDs,
/// numeric IDs, and query parameters never cause unbounded tracker memory growth.
///
/// Examples:
/// - `/api/v1/sessions/550e8400-e29b-41d4-a716-446655440000/context/cache`
///   -> `/api/v1/sessions/:id/context/cache`
/// - `/api/v1/patcher/prompts?agent=claude` -> `/api/v1/patcher/prompts`
/// - `/api/v1/doctor?refresh=1` -> `/api/v1/doctor`
pub fn normalize_route(raw_path: &str) -> String {
    let path = raw_path.split(['?', '#']).next().unwrap_or("").trim();
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return "/".to_string();
    }

    let mut out = String::with_capacity(path.len().max(1));
    let mut prev: Option<&str> = None;

    for seg in segments {
        out.push('/');
        if is_placeholder_segment(seg) {
            out.push_str(seg);
        } else if prev == Some("sessions") || is_dynamic_id_segment(seg) {
            out.push_str(":id");
        } else {
            out.push_str(seg);
        }
        prev = Some(seg);
    }
    out
}

fn is_placeholder_segment(seg: &str) -> bool {
    seg == ":id" || (seg.starts_with('{') && seg.ends_with('}') && seg.len() > 2)
}

fn is_dynamic_id_segment(seg: &str) -> bool {
    if is_uuid(seg) || is_compact_uuid(seg) {
        return true;
    }
    // Prefixed UUIDs such as `sess_550e8400-e29b-41d4-a716-446655440000`.
    if let Some((_, tail)) = seg.split_once(['_', '-']) {
        if is_uuid(tail) || is_compact_uuid(tail) {
            return true;
        }
    }
    // Purely numeric IDs (e.g. `/api/v1/items/42`, without matching `v1`).
    if !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    // Long hex digests / tokens (16+ hex chars).
    if seg.len() >= 16 && seg.bytes().all(|b| b.is_ascii_hexdigit()) {
        return true;
    }
    false
}

/// Match canonical 8-4-4-4-12 UUIDs (`xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`).
fn is_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    b.iter().enumerate().all(|(i, &c)| match i {
        8 | 13 | 18 | 23 => c == b'-',
        _ => c.is_ascii_hexdigit(),
    })
}

/// Match 32-character hyphenless hex UUIDs.
fn is_compact_uuid(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Aggregated latency summary for a normalized route group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RouteLatencyStats {
    pub route: String,
    pub count: u64,
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub min_ms: f64,
    pub max_ms: f64,
    pub last_ms: f64,
}

#[derive(Debug, Default)]
struct RouteRing {
    total_count: u64,
    samples: VecDeque<f64>,
}

impl RouteRing {
    fn push(&mut self, duration_ms: f64) {
        let clamped = if duration_ms.is_finite() && duration_ms >= 0.0 {
            duration_ms
        } else {
            0.0
        };
        self.total_count = self.total_count.saturating_add(1);
        if self.samples.len() >= MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(clamped);
    }

    fn stats(&self, route: &str) -> Option<RouteLatencyStats> {
        let last_ms = *self.samples.back()?;
        let mut sorted: Vec<f64> = self.samples.iter().copied().collect();
        sorted.sort_by(f64::total_cmp);

        let min_ms = sorted[0];
        let max_ms = sorted[sorted.len() - 1];
        let p50_ms = nearest_rank_percentile(&sorted, 0.50);
        let p95_ms = nearest_rank_percentile(&sorted, 0.95);

        Some(RouteLatencyStats {
            route: route.to_string(),
            count: self.total_count,
            p50_ms,
            p95_ms,
            min_ms,
            max_ms,
            last_ms,
        })
    }
}

/// Compute the nearest-rank percentile on a non-empty, already-sorted ascending slice.
fn nearest_rank_percentile(sorted: &[f64], p: f64) -> f64 {
    debug_assert!(!sorted.is_empty());
    let n = sorted.len();
    let rank = ((p * n as f64).ceil() as usize).saturating_sub(1);
    sorted[rank.min(n - 1)]
}

/// Thread-safe rolling API latency tracker with bounded per-route ring buffers.
#[derive(Debug, Default)]
pub struct ApiLatencyTracker {
    routes: Mutex<BTreeMap<String, RouteRing>>,
}

impl ApiLatencyTracker {
    /// Create a new empty latency tracker.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a request latency in milliseconds for `route` (normalized automatically).
    pub fn record(&self, route: &str, duration_ms: f64) {
        let normalized = normalize_route(route);
        let mut guard = mutex_lock(&self.routes);
        let key = if guard.contains_key(&normalized) || guard.len() < MAX_ROUTES {
            normalized
        } else {
            OVERFLOW_ROUTE.to_string()
        };
        guard.entry(key).or_default().push(duration_ms);
    }

    /// Convenience helper to record a `std::time::Duration` for `route`.
    pub fn record_duration(&self, route: &str, duration: Duration) {
        self.record(route, duration.as_secs_f64() * 1000.0);
    }

    /// Return a deterministic, route-sorted snapshot of latency stats across all tracked routes.
    pub fn snapshot(&self) -> Vec<RouteLatencyStats> {
        let guard = mutex_lock(&self.routes);
        guard
            .iter()
            .filter_map(|(route, ring)| ring.stats(route))
            .collect()
    }

    /// Clear all recorded latency samples.
    pub fn clear(&self) {
        mutex_lock(&self.routes).clear();
    }

    /// Append a JSON latency log entry as a single line to `path` (`0o600` on Unix).
    pub fn append_jsonl(path: &Path, entry: &Value) -> io::Result<()> {
        append_jsonl(path, entry)
    }
}

/// Append one JSON line to `path` for persistent over-time Muster latency logs.
///
/// On Unix, missing parent directories are created with mode `0o700`, the file is created with
/// mode `0o600` (and narrowed to `0o600` if it already exists with wider bits), and symlinks or
/// non-regular files at the final path component are refused (`O_NOFOLLOW | O_NONBLOCK`).
/// On Windows, reparse points at the final component are refused and default user-profile ACLs
/// apply.
pub fn append_jsonl(path: &Path, entry: &Value) -> io::Result<()> {
    if let Some(dir) = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty() && !d.exists())
    {
        muster_core::fsx::create_private_dir_all(dir)?;
    }

    let mut opts = muster_core::fsx::private_open_options();
    opts.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut opts, libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(&mut opts, 0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT

    let mut file = opts.open(path)?;
    let meta = file.metadata()?;
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "latency log path is a reparse point",
        ));
    }
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "latency log path is not a regular file",
        ));
    }

    muster_core::fsx::ensure_private_file(&file)?;

    let mut line =
        serde_json::to_string(entry).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    line.push('\n');
    file.write_all(line.as_bytes())
}

// ---------------------------------------------------------------------------
// Unit tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn types_are_thread_safe() {
        assert_send_sync::<TtlCache<Value>>();
        assert_send_sync::<ApiLatencyTracker>();
    }

    #[test]
    fn ttl_cache_hit_miss_and_expiry() {
        let cache: TtlCache<String> = TtlCache::new(Duration::from_secs(5), 8);
        let t0 = Instant::now();
        assert!(cache.is_empty());
        assert_eq!(cache.get_at("overview", t0), None);

        cache.insert_at("overview", "ok".to_string(), t0);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get_at("overview", t0).as_deref(), Some("ok"));

        // Advance past TTL deterministically and confirm clean expiration.
        let t_expired = t0 + Duration::from_secs(6);
        assert_eq!(cache.get_at("overview", t_expired), None);
        assert_eq!(read_lock(&cache.state).entries.len(), 0);
    }

    #[test]
    fn ttl_cache_zero_ttl_or_zero_capacity_never_stores() {
        let zero_cap: TtlCache<u32> = TtlCache::new(Duration::from_secs(30), 0);
        zero_cap.insert("a", 1);
        assert_eq!(zero_cap.get("a"), None);
        assert!(zero_cap.is_empty());

        let zero_ttl: TtlCache<u32> = TtlCache::new(Duration::ZERO, 8);
        zero_ttl.insert("a", 1);
        assert_eq!(zero_ttl.get("a"), None);
        assert!(zero_ttl.is_empty());
    }

    #[test]
    fn ttl_cache_evicts_oldest_when_full_and_preserves_updates() {
        let cache: TtlCache<u32> = TtlCache::new(Duration::from_secs(60), 3);
        cache.insert("k1", 1);
        cache.insert("k2", 2);
        cache.insert("k3", 3);
        assert_eq!(cache.len(), 3);

        // Updating an existing key should not evict another live key.
        cache.insert("k1", 10);
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.get("k1"), Some(10));
        assert_eq!(cache.get("k2"), Some(2));
        assert_eq!(cache.get("k3"), Some(3));

        // Now k2 is the oldest (k1 was refreshed after k3), so inserting k4 evicts k2.
        cache.insert("k4", 4);
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.get("k2"), None);
        assert_eq!(cache.get("k1"), Some(10));
        assert_eq!(cache.get("k3"), Some(3));
        assert_eq!(cache.get("k4"), Some(4));
    }

    #[test]
    fn ttl_cache_evicts_expired_before_live_entries() {
        let cache: TtlCache<u32> = TtlCache::new(Duration::from_secs(10), 2);
        let t0 = Instant::now();
        cache.insert_at("stale", 1, t0);
        cache.insert_at("fresh", 2, t0 + Duration::from_secs(6));

        // At t0 + 12s, "stale" is 12s old (expired), while "fresh" is 6s old (still live).
        let t_check = t0 + Duration::from_secs(12);
        cache.insert_at("newest", 3, t_check);
        assert_eq!(cache.get_at("stale", t_check), None);
        assert_eq!(cache.get_at("fresh", t_check), Some(2));
        assert_eq!(cache.get_at("newest", t_check), Some(3));
    }

    #[test]
    fn ttl_cache_invalidate_prefix_and_clear() {
        let cache: TtlCache<&'static str> = TtlCache::new(Duration::from_secs(60), 16);
        cache.insert("patcher:overview", "ov");
        cache.insert("patcher:prompts:claude", "pc");
        cache.insert("patcher:prompts:codex", "px");
        cache.insert("doctor:default", "doc");

        cache.invalidate("doctor:default");
        assert_eq!(cache.get("doctor:default"), None);
        assert_eq!(cache.len(), 3);

        cache.invalidate_prefix("patcher:prompts:");
        assert_eq!(cache.get("patcher:prompts:claude"), None);
        assert_eq!(cache.get("patcher:prompts:codex"), None);
        assert_eq!(cache.get("patcher:overview"), Some("ov"));

        cache.clear();
        assert!(cache.is_empty());
        assert_eq!(cache.get("patcher:overview"), None);
    }

    #[test]
    fn ttl_cache_concurrent_reads_and_writes() {
        let cache = Arc::new(TtlCache::new(Duration::from_secs(30), 32));
        for i in 0..16 {
            cache.insert(format!("key:{i}"), i);
        }
        std::thread::scope(|s| {
            for t in 0..8 {
                let c = Arc::clone(&cache);
                s.spawn(move || {
                    for iter in 0..200 {
                        let k = format!("key:{}", (t + iter) % 16);
                        if iter % 10 == 0 {
                            c.insert(&k, iter);
                        } else {
                            let _ = c.get(&k);
                        }
                    }
                });
            }
        });
        assert!(cache.len() <= 32);
    }

    #[test]
    fn route_normalization_strips_uuids_session_ids_and_queries() {
        assert_eq!(
            normalize_route("/api/v1/sessions/550e8400-e29b-41d4-a716-446655440000/context/cache"),
            "/api/v1/sessions/:id/context/cache"
        );
        assert_eq!(
            normalize_route("/api/v1/sessions/550e8400e29b41d4a716446655440000/events"),
            "/api/v1/sessions/:id/events"
        );
        assert_eq!(
            normalize_route("/api/v1/sessions/custom-session-abc/context/cache?turn=4"),
            "/api/v1/sessions/:id/context/cache"
        );
        assert_eq!(
            normalize_route("/api/v1/sessions/{id}/context/cache"),
            "/api/v1/sessions/{id}/context/cache"
        );
        assert_eq!(
            normalize_route("/api/v1/sessions/:id/context/cache"),
            "/api/v1/sessions/:id/context/cache"
        );
        assert_eq!(
            normalize_route("/api/v1/patcher/overview"),
            "/api/v1/patcher/overview"
        );
        assert_eq!(
            normalize_route("/api/v1/patcher/prompts?agent=claude"),
            "/api/v1/patcher/prompts"
        );
        assert_eq!(
            normalize_route("/api/v1/doctor?refresh=true"),
            "/api/v1/doctor"
        );
        assert_eq!(
            normalize_route("/api/v1/runs/550e8400-e29b-41d4-a716-446655440000/logs"),
            "/api/v1/runs/:id/logs"
        );
        assert_eq!(
            normalize_route("/api/v1/runs/run_550e8400-e29b-41d4-a716-446655440000"),
            "/api/v1/runs/:id"
        );
        assert_eq!(normalize_route("/api/v1/items/42991"), "/api/v1/items/:id");
        assert_eq!(
            normalize_route("/api/v1/blobs/0123456789abcdef0123456789abcdef"),
            "/api/v1/blobs/:id"
        );
        assert_eq!(normalize_route("/"), "/");
        assert_eq!(normalize_route(""), "/");
    }

    #[test]
    fn latency_tracker_percentile_math_and_ring_buffer_bound() {
        let tracker = ApiLatencyTracker::new();
        // Record 1.0..=100.0 in scrambled order so sorting is exercised.
        for i in (1..=100).rev() {
            tracker.record("/api/v1/doctor", i as f64);
        }
        let snap = tracker.snapshot();
        assert_eq!(snap.len(), 1);
        let s = &snap[0];
        assert_eq!(s.route, "/api/v1/doctor");
        assert_eq!(s.count, 100);
        assert_eq!(s.min_ms, 1.0);
        assert_eq!(s.max_ms, 100.0);
        assert_eq!(s.p50_ms, 50.0);
        assert_eq!(s.p95_ms, 95.0);
        assert_eq!(s.last_ms, 1.0);

        // Push 250 more fast warm samples (0.5ms) so all 100 initial samples rotate out of the
        // MAX_SAMPLES=200 ring buffer.
        for _ in 0..250 {
            tracker.record("/api/v1/doctor", 0.5);
        }
        let snap = tracker.snapshot();
        let s = &snap[0];
        assert_eq!(s.count, 350);
        assert_eq!(s.min_ms, 0.5);
        assert_eq!(s.max_ms, 0.5);
        assert_eq!(s.p50_ms, 0.5);
        assert_eq!(s.p95_ms, 0.5);
        assert_eq!(s.last_ms, 0.5);

        // Verify ring buffer memory never exceeds MAX_SAMPLES.
        let guard = mutex_lock(&tracker.routes);
        assert_eq!(guard["/api/v1/doctor"].samples.len(), MAX_SAMPLES);
    }

    #[test]
    fn latency_tracker_normalizes_and_bounds_cardinality() {
        let tracker = ApiLatencyTracker::new();
        tracker.record(
            "/api/v1/sessions/11111111-1111-1111-1111-111111111111/context/cache",
            12.5,
        );
        tracker.record(
            "/api/v1/sessions/22222222-2222-2222-2222-222222222222/context/cache",
            0.4,
        );
        tracker.record_duration("/api/v1/patcher/overview", Duration::from_micros(350));
        // Non-finite and negative values are sanitized to 0.0 without panicking.
        tracker.record("/api/v1/patcher/overview", f64::NAN);
        tracker.record("/api/v1/patcher/overview", -5.0);

        let snap = tracker.snapshot();
        assert_eq!(snap.len(), 2);
        assert_eq!(snap[0].route, "/api/v1/patcher/overview");
        assert_eq!(snap[0].count, 3);
        assert_eq!(snap[0].min_ms, 0.0);
        assert!((snap[0].max_ms - 0.35).abs() < 1e-6);

        assert_eq!(snap[1].route, "/api/v1/sessions/:id/context/cache");
        assert_eq!(snap[1].count, 2);
        assert_eq!(snap[1].min_ms, 0.4);
        assert_eq!(snap[1].max_ms, 12.5);
        assert_eq!(snap[1].last_ms, 0.4);

        // Cardinality cap: flooding distinct unnormalized paths never exceeds MAX_ROUTES + 1.
        let flood = ApiLatencyTracker::new();
        for i in 0..(MAX_ROUTES + 50) {
            flood.record(&format!("/api/v1/route-{i}"), 1.0);
        }
        let snap = flood.snapshot();
        assert_eq!(snap.len(), MAX_ROUTES + 1);
        let overflow = snap.iter().find(|r| r.route == OVERFLOW_ROUTE).unwrap();
        assert_eq!(overflow.count, 50);
    }

    #[test]
    fn append_jsonl_persists_entries_and_sets_private_mode() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = dir.path().join("nested").join("latency.jsonl");

        let e1 = json!({"route": "/api/v1/patcher/overview", "ms": 0.42, "cache": "hit"});
        let e2 = json!({"route": "/api/v1/doctor", "ms": 14.8, "note": "line1\nline2"});
        ApiLatencyTracker::append_jsonl(&log_path, &e1).unwrap();
        append_jsonl(&log_path, &e2).unwrap();

        let text = std::fs::read_to_string(&log_path).unwrap();
        let rows: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(rows, vec![e1, e2]);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            assert_eq!(muster_core::fsx::mode_bits(&log_path), Some(0o600));
            assert_eq!(
                muster_core::fsx::mode_bits(&dir.path().join("nested")),
                Some(0o700)
            );

            // Existing file with wider bits is tightened back to 0o600 on append.
            std::fs::set_permissions(&log_path, std::fs::Permissions::from_mode(0o644)).unwrap();
            append_jsonl(&log_path, &json!({"route": "/api/v1/doctor", "ms": 0.3})).unwrap();
            assert_eq!(muster_core::fsx::mode_bits(&log_path), Some(0o600));

            // Symlinks at the log path must be refused, not followed.
            let target = dir.path().join("victim.txt");
            std::fs::write(&target, "untouched").unwrap();
            let link = dir.path().join("link.jsonl");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert!(append_jsonl(&link, &json!({"evil": true})).is_err());
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
        }
    }
}
