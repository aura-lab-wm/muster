// Zero-overhead client-side performance telemetry for Muster.
// Tracks API round-trip + Server-Timing (`muster;dur=...`) latencies, screen transition render durations,
// and slow-frame counts using fixed-capacity circular Float64Arrays (no per-sample allocations).

export const MAX_SAMPLES = 120;
export const SLOW_FRAME_THRESHOLD_MS = 50;

export interface ApiPerfEntry {
  endpoint: string;
  count: number;
  p50_ms: number;
  p95_ms: number;
  last_ms: number;
  server_p50_ms: number | null;
}

export interface TransitionPerfEntry {
  route: string;
  count: number;
  p50_ms: number;
  p95_ms: number;
}

export interface PerfSnapshot {
  api: ApiPerfEntry[];
  transitions: TransitionPerfEntry[];
  slow_frames: number;
}

class RingBuffer {
  private readonly buf: Float64Array;
  private head = 0;
  private size = 0;

  constructor(readonly capacity: number) {
    this.buf = new Float64Array(capacity);
  }

  push(value: number): void {
    this.buf[this.head] = value;
    this.head = (this.head + 1) % this.capacity;
    if (this.size < this.capacity) this.size++;
  }

  get length(): number {
    return this.size;
  }

  sorted(): number[] {
    const out = new Array<number>(this.size);
    for (let i = 0; i < this.size; i++) out[i] = this.buf[i];
    out.sort((a, b) => a - b);
    return out;
  }
}

interface ApiBucket {
  totals: RingBuffer;
  servers: RingBuffer;
  lastMs: number;
}

const UUID_RE = /\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/gi;

const apiBuckets = new Map<string, ApiBucket>();
const transitionBuckets = new Map<string, RingBuffer>();
let slowFrames = 0;
let longTaskObserver: PerformanceObserver | null = null;

function round2(value: number): number {
  return Math.round(value * 100) / 100;
}

function isValidDuration(ms: unknown): ms is number {
  return typeof ms === "number" && Number.isFinite(ms) && ms >= 0;
}

/** Nearest-rank percentile over a pre-sorted non-empty array of numbers. */
function percentile(sorted: readonly number[], p: number): number {
  const n = sorted.length;
  if (n === 0) return 0;
  const idx = Math.min(n - 1, Math.max(0, Math.ceil((p / 100) * n) - 1));
  return round2(sorted[idx]);
}

/** Splits a header string on `sep` while ignoring separators inside double-quoted strings. */
function splitUnquoted(input: string, sep: string): string[] {
  const parts: string[] = [];
  let start = 0;
  let inQuotes = false;
  let escaped = false;
  for (let i = 0; i < input.length; i++) {
    const ch = input[i];
    if (escaped) {
      escaped = false;
      continue;
    }
    if (inQuotes) {
      if (ch === "\\") escaped = true;
      else if (ch === "\"") inQuotes = false;
      continue;
    }
    if (ch === "\"") {
      inQuotes = true;
    } else if (ch === sep) {
      parts.push(input.slice(start, i));
      start = i + 1;
    }
  }
  parts.push(input.slice(start));
  return parts;
}

/**
 * Extracts `muster;dur=<ms>` from an HTTP `Server-Timing` header.
 * Returns the parsed non-negative duration in milliseconds, or `null` if absent or malformed.
 */
export function parseServerTimingDur(header: string | null): number | null {
  if (typeof header !== "string" || header.length === 0) return null;
  for (const entry of splitUnquoted(header, ",")) {
    const params = splitUnquoted(entry, ";");
    const metric = params[0]?.trim().toLowerCase();
    if (metric !== "muster") continue;
    for (let i = 1; i < params.length; i++) {
      const param = params[i];
      const eq = param.indexOf("=");
      if (eq === -1) continue;
      const key = param.slice(0, eq).trim().toLowerCase();
      if (key !== "dur") continue;
      let raw = param.slice(eq + 1).trim();
      if (raw.length >= 2 && raw.startsWith("\"") && raw.endsWith("\"")) {
        raw = raw.slice(1, -1).trim();
      }
      if (raw.length === 0) continue;
      const val = Number(raw);
      if (Number.isFinite(val) && val >= 0) return val;
    }
  }
  return null;
}

/** Strips query/hash parameters and normalizes UUID path segments to `:id`. */
export function normalizeEndpoint(endpoint: string): string {
  const q = endpoint.indexOf("?");
  const h = endpoint.indexOf("#");
  let cut = endpoint.length;
  if (q !== -1 && q < cut) cut = q;
  if (h !== -1 && h < cut) cut = h;
  return endpoint.slice(0, cut).replace(UUID_RE, ":id");
}

/** Records one API request's client round-trip latency and optional server-reported duration. */
export function recordApiTiming(endpoint: string, totalMs: number, serverMs?: number | null): void {
  if (!isValidDuration(totalMs)) return;
  const key = normalizeEndpoint(endpoint);
  let bucket = apiBuckets.get(key);
  if (!bucket) {
    bucket = {
      totals: new RingBuffer(MAX_SAMPLES),
      servers: new RingBuffer(MAX_SAMPLES),
      lastMs: totalMs,
    };
    apiBuckets.set(key, bucket);
  }
  bucket.totals.push(totalMs);
  bucket.lastMs = totalMs;
  if (isValidDuration(serverMs)) {
    bucket.servers.push(serverMs);
  }
}

/** Records screen switch render latency from `from` to `to`. */
export function recordTransitionTiming(from: string, to: string, durationMs: number): void {
  if (!isValidDuration(durationMs)) return;
  const route = `${normalizeEndpoint(from)}->${normalizeEndpoint(to)}`;
  let bucket = transitionBuckets.get(route);
  if (!bucket) {
    bucket = new RingBuffer(MAX_SAMPLES);
    transitionBuckets.set(route, bucket);
  }
  bucket.push(durationMs);
}

/**
 * Records a slow frame. With no argument, increments unconditionally; with a duration in ms,
 * increments only when `durationMs >= SLOW_FRAME_THRESHOLD_MS` (50ms).
 */
export function recordSlowFrame(durationMs?: number): void {
  if (durationMs === undefined) {
    slowFrames++;
    return;
  }
  if (isValidDuration(durationMs) && durationMs >= SLOW_FRAME_THRESHOLD_MS) {
    slowFrames++;
  }
}

/**
 * Attaches a zero-overhead `PerformanceObserver` for `"longtask"` entries when supported by the
 * host browser. Safe to call in Node/SSR (no-ops) and idempotent; returns a stop callback.
 */
export function startSlowFrameMonitor(): () => void {
  if (longTaskObserver) return stopSlowFrameMonitor;
  if (typeof PerformanceObserver === "undefined") return stopSlowFrameMonitor;
  try {
    const supported = PerformanceObserver.supportedEntryTypes;
    if (Array.isArray(supported) && !supported.includes("longtask")) {
      return stopSlowFrameMonitor;
    }
    const observer = new PerformanceObserver((list) => {
      for (const entry of list.getEntries()) {
        recordSlowFrame(entry.duration);
      }
    });
    observer.observe({ type: "longtask", buffered: false });
    longTaskObserver = observer;
  } catch {
    // Unsupported browser or test environment; remain silent with zero overhead.
  }
  return stopSlowFrameMonitor;
}

/** Disconnects the active longtask observer, if any. */
export function stopSlowFrameMonitor(): void {
  if (!longTaskObserver) return;
  try {
    longTaskObserver.disconnect();
  } catch {
    /* ignore disconnect errors */
  }
  longTaskObserver = null;
}

/** Returns a deterministic snapshot of all recorded API, transition, and slow-frame telemetry. */
export function getPerfSnapshot(): PerfSnapshot {
  const api: ApiPerfEntry[] = [];
  for (const [endpoint, bucket] of apiBuckets) {
    const totals = bucket.totals.sorted();
    const serverP50 = bucket.servers.length > 0 ? percentile(bucket.servers.sorted(), 50) : null;
    api.push({
      endpoint,
      count: bucket.totals.length,
      p50_ms: percentile(totals, 50),
      p95_ms: percentile(totals, 95),
      last_ms: round2(bucket.lastMs),
      server_p50_ms: serverP50,
    });
  }
  api.sort((a, b) => a.endpoint.localeCompare(b.endpoint));

  const transitions: TransitionPerfEntry[] = [];
  for (const [route, bucket] of transitionBuckets) {
    const durations = bucket.sorted();
    transitions.push({
      route,
      count: bucket.length,
      p50_ms: percentile(durations, 50),
      p95_ms: percentile(durations, 95),
    });
  }
  transitions.sort((a, b) => a.route.localeCompare(b.route));

  return {
    api,
    transitions,
    slow_frames: slowFrames,
  };
}

/** Resets all collected telemetry and disconnects any slow-frame observer (for tests). */
export function resetPerfMonitor(): void {
  apiBuckets.clear();
  transitionBuckets.clear();
  slowFrames = 0;
  stopSlowFrameMonitor();
}
