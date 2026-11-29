import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { parseServerTimingDur, recordApiTiming } from "../state/perfMonitor";
import { Button, ErrorLine } from "./ui";

/** Per-case timing summary matching `agent-patcher bench --json`. */
export interface BenchmarkMetric {
  min_ms: number | null;
  p50_ms: number | null;
  p95_ms: number | null;
  mean_ms: number | null;
  max_ms: number | null;
  runs: number;
  ok: boolean;
  error?: string | null;
}

/** Single recorded benchmark run from `history.jsonl` / `/api/v1/perf/benchmarks`. */
export interface BenchmarkRun {
  ts_ms: number;
  iso_time: string;
  git_sha: string;
  label: string;
  python_version?: string;
  platform?: string;
  metrics: Record<string, BenchmarkMetric>;
}

/** Per-case comparison entry computed by backend or derived client-side. */
export interface ComparisonEntry {
  current_ms: number;
  baseline_ms: number;
  delta_ms: number;
  speedup_x: number | null;
  pct_change: number;
  regressed: boolean;
  badge?: string;
}

export interface NormalizedBenchmarks {
  history: BenchmarkRun[];
  baseline: BenchmarkRun | null;
  latest: BenchmarkRun | null;
  previous: BenchmarkRun | null;
  vsBaseline: Record<string, ComparisonEntry>;
  vsPrevious: Record<string, ComparisonEntry>;
  speedupVsBaselineX: number | null;
  hasRegression: boolean;
  totalCount: number;
  historyPath?: string;
}

const CASE_DESCRIPTIONS: Record<string, string> = {
  cli_status: "agent-patcher status",
  cli_prompts_claude_status: "prompts claude status",
  cli_prompts_claude_list: "prompts claude list",
  cli_meter_status: "meter daemon status",
  import_patcher: "cold Python import (patcher)",
  import_workbench: "cold Python import (workbench)",
  footer_line_self_test: "footer statusline self-test",
};

const CASE_ORDER = [
  "cli_status",
  "cli_prompts_claude_status",
  "cli_prompts_claude_list",
  "cli_meter_status",
  "import_patcher",
  "import_workbench",
  "footer_line_self_test",
];

const REGRESSION_PCT_THRESHOLD = 15;
const REGRESSION_DELTA_MS_THRESHOLD = 5;

function numOrNull(v: unknown): number | null {
  if (typeof v !== "number" || !Number.isFinite(v) || v < 0) return null;
  return v;
}

function normalizeMetric(raw: unknown): BenchmarkMetric | null {
  if (!raw || typeof raw !== "object") return null;
  const r = raw as Record<string, unknown>;
  const p50 = numOrNull(r.p50_ms ?? r.median_ms ?? r.latency_ms ?? r.mean_ms);
  const p95 = numOrNull(r.p95_ms ?? r.max_ms ?? p50);
  const min = numOrNull(r.min_ms ?? p50);
  const mean = numOrNull(r.mean_ms ?? p50);
  const max = numOrNull(r.max_ms ?? p95);
  const runs = typeof r.runs === "number" && Number.isFinite(r.runs) ? r.runs : 1;
  const ok = typeof r.ok === "boolean" ? r.ok : p50 !== null;
  const error = typeof r.error === "string" && r.error.trim() ? r.error.trim() : null;
  return { min_ms: min, p50_ms: p50, p95_ms: p95, mean_ms: mean, max_ms: max, runs, ok, error };
}

function normalizeRun(raw: unknown, fallbackIdx = 0): BenchmarkRun | null {
  if (!raw || typeof raw !== "object") return null;
  const r = raw as Record<string, unknown>;
  const metrics: Record<string, BenchmarkMetric> = {};

  const rawMetrics = r.metrics ?? r.results ?? r.cases ?? r.benchmarks;
  if (Array.isArray(rawMetrics)) {
    for (const item of rawMetrics) {
      if (!item || typeof item !== "object") continue;
      const obj = item as Record<string, unknown>;
      const name = typeof obj.name === "string" ? obj.name : typeof obj.id === "string" ? obj.id : null;
      if (!name) continue;
      const m = normalizeMetric(obj);
      if (m) metrics[name] = m;
    }
  } else if (rawMetrics && typeof rawMetrics === "object") {
    for (const [k, v] of Object.entries(rawMetrics as Record<string, unknown>)) {
      const m = normalizeMetric(v);
      if (m) metrics[k] = m;
    }
  }

  // Support flat run objects with direct p50_ms / p95_ms
  if (Object.keys(metrics).length === 0 && (r.p50_ms !== undefined || r.latency_ms !== undefined)) {
    const m = normalizeMetric(r);
    if (m) metrics.suite = m;
  }

  const isoRaw = typeof r.iso_time === "string"
    ? r.iso_time
    : typeof r.timestamp === "string"
      ? r.timestamp
      : typeof r.recorded_at === "string"
        ? r.recorded_at
        : "";
  let ts = typeof r.ts_ms === "number" && Number.isFinite(r.ts_ms) ? r.ts_ms : 0;
  if (!ts && isoRaw) {
    const parsed = Date.parse(isoRaw);
    if (Number.isFinite(parsed)) ts = parsed;
  }
  if (!ts) ts = Date.now() - fallbackIdx * 1000;
  const iso_time = isoRaw || new Date(ts).toISOString();

  return {
    ts_ms: ts,
    iso_time,
    git_sha: typeof r.git_sha === "string" && r.git_sha.trim() ? r.git_sha.trim() : "unknown",
    label: typeof r.label === "string" ? r.label.trim() : "",
    python_version: typeof r.python_version === "string" ? r.python_version : undefined,
    platform: typeof r.platform === "string" ? r.platform : undefined,
    metrics,
  };
}

function compareMetricMaps(
  current: BenchmarkRun | null,
  reference: BenchmarkRun | null,
): Record<string, ComparisonEntry> {
  if (!current || !reference) return {};
  const out: Record<string, ComparisonEntry> = {};
  for (const [name, cur] of Object.entries(current.metrics)) {
    const base = reference.metrics[name];
    if (!base) continue;
    const curMs = cur.p50_ms ?? cur.mean_ms;
    const baseMs = base.p50_ms ?? base.mean_ms;
    if (curMs == null || baseMs == null || baseMs <= 0) continue;
    const delta = curMs - baseMs;
    const pct = (delta / baseMs) * 100;
    const speedup = curMs > 0 ? baseMs / curMs : null;
    const regressed = pct > REGRESSION_PCT_THRESHOLD && delta > REGRESSION_DELTA_MS_THRESHOLD;
    out[name] = {
      current_ms: Math.round(curMs * 100) / 100,
      baseline_ms: Math.round(baseMs * 100) / 100,
      delta_ms: Math.round(delta * 100) / 100,
      speedup_x: speedup !== null && Number.isFinite(speedup) ? Math.round(speedup * 100) / 100 : null,
      pct_change: Math.round(pct * 100) / 100,
      regressed,
    };
  }
  return out;
}

function normalizeComparisonMap(raw: unknown): Record<string, ComparisonEntry> | null {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null;
  const out: Record<string, ComparisonEntry> = {};
  for (const [name, val] of Object.entries(raw as Record<string, unknown>)) {
    if (!val || typeof val !== "object") continue;
    const e = val as Record<string, unknown>;
    const cur = numOrNull(e.current_ms);
    const base = numOrNull(e.baseline_ms);
    if (cur === null || base === null) continue;
    const delta = typeof e.delta_ms === "number" && Number.isFinite(e.delta_ms) ? e.delta_ms : cur - base;
    const pct = typeof e.pct_change === "number" && Number.isFinite(e.pct_change)
      ? e.pct_change
      : base > 0 ? (delta / base) * 100 : 0;
    const speedup = typeof e.speedup_x === "number" && Number.isFinite(e.speedup_x) && e.speedup_x > 0
      ? e.speedup_x
      : cur > 0 ? base / cur : null;
    const regressed = typeof e.regressed === "boolean"
      ? e.regressed
      : pct > REGRESSION_PCT_THRESHOLD && delta > REGRESSION_DELTA_MS_THRESHOLD;
    out[name] = {
      current_ms: cur,
      baseline_ms: base,
      delta_ms: delta,
      speedup_x: speedup,
      pct_change: pct,
      regressed,
      badge: typeof e.badge === "string" ? e.badge : undefined,
    };
  }
  return Object.keys(out).length > 0 ? out : null;
}

function geometricMeanSpeedup(comp: Record<string, ComparisonEntry>): number | null {
  const ratios = Object.values(comp)
    .map((c) => c.speedup_x)
    .filter((x): x is number => typeof x === "number" && Number.isFinite(x) && x > 0);
  if (ratios.length === 0) return null;
  const gmean = Math.exp(ratios.reduce((sum, r) => sum + Math.log(r), 0) / ratios.length);
  return Math.round(gmean * 100) / 100;
}

export function normalizeBenchmarksPayload(payload: unknown): NormalizedBenchmarks {
  const empty: NormalizedBenchmarks = {
    history: [],
    baseline: null,
    latest: null,
    previous: null,
    vsBaseline: {},
    vsPrevious: {},
    speedupVsBaselineX: null,
    hasRegression: false,
    totalCount: 0,
  };
  if (!payload) return empty;

  let rawHistory: unknown[] = [];
  let obj: Record<string, unknown> = {};
  if (Array.isArray(payload)) {
    rawHistory = payload;
  } else if (typeof payload === "object") {
    obj = payload as Record<string, unknown>;
    if (Array.isArray(obj.history)) rawHistory = obj.history;
    else if (Array.isArray(obj.runs)) rawHistory = obj.runs;
    else if (Array.isArray(obj.items)) rawHistory = obj.items;
  }

  const history = rawHistory
    .map((item, i) => normalizeRun(item, rawHistory.length - i))
    .filter((x): x is BenchmarkRun => x !== null);

  const runDirect = normalizeRun(obj.run ?? obj.latest);
  if (runDirect && (history.length === 0 || history[history.length - 1].ts_ms !== runDirect.ts_ms)) {
    history.push(runDirect);
  }

  const baseline = normalizeRun(obj.baseline) ?? (history[0] ?? null);
  const latest = runDirect ?? (history.length > 0 ? history[history.length - 1] : null);
  const previous = normalizeRun(obj.previous) ?? (history.length >= 2 ? history[history.length - 2] : null);

  const sameAsBaseline = Boolean(
    latest && baseline && latest.ts_ms === baseline.ts_ms && history.length <= 1,
  );

  const vsBaseline = sameAsBaseline
    ? {}
    : (normalizeComparisonMap(obj.vs_baseline) ?? compareMetricMaps(latest, baseline));
  const vsPrevious = normalizeComparisonMap(obj.vs_previous) ?? compareMetricMaps(latest, previous);

  const serverSpeedup = typeof obj.speedup_vs_baseline_x === "number" && Number.isFinite(obj.speedup_vs_baseline_x)
    ? obj.speedup_vs_baseline_x
    : null;
  const speedupVsBaselineX = sameAsBaseline
    ? null
    : (serverSpeedup ?? geometricMeanSpeedup(vsBaseline));

  const hasRegression = typeof obj.has_regression === "boolean"
    ? obj.has_regression
    : Object.values(vsBaseline).some((c) => c.regressed) || Object.values(vsPrevious).some((c) => c.regressed);

  const totalCount = typeof obj.history_count === "number" && Number.isFinite(obj.history_count)
    ? obj.history_count
    : typeof obj.count === "number" && Number.isFinite(obj.count)
      ? obj.count
      : typeof obj.total === "number" && Number.isFinite(obj.total)
        ? obj.total
        : history.length;

  return {
    history,
    baseline,
    latest,
    previous,
    vsBaseline,
    vsPrevious,
    speedupVsBaselineX,
    hasRegression,
    totalCount,
    historyPath: typeof obj.history_path === "string" ? obj.history_path : undefined,
  };
}

function formatMs(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) return "–";
  if (ms >= 1000) return `${(ms / 1000).toFixed(2)} s`;
  if (ms >= 100) return `${ms.toFixed(0)} ms`;
  return `${ms.toFixed(1)} ms`;
}

function formatShortTime(iso: string, tsMs: number): string {
  const d = new Date(iso || tsMs);
  if (Number.isNaN(d.getTime())) return "–";
  return d.toLocaleString("en-US", {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  });
}

function formatCompactAxisTime(iso: string, tsMs: number, idx: number): string {
  const d = new Date(iso || tsMs);
  if (Number.isNaN(d.getTime())) return `#${idx + 1}`;
  return d.toLocaleString("en-US", { month: "short", day: "numeric" });
}

function runAggregateStat(
  run: BenchmarkRun,
  stat: "p50_ms" | "p95_ms",
  selectedCase: string | null,
): number | null {
  if (selectedCase) {
    const m = run.metrics[selectedCase];
    if (!m) return null;
    return stat === "p50_ms" ? (m.p50_ms ?? m.mean_ms) : (m.p95_ms ?? m.max_ms ?? m.p50_ms);
  }
  const vals: number[] = [];
  for (const m of Object.values(run.metrics)) {
    const v = stat === "p50_ms" ? (m.p50_ms ?? m.mean_ms) : (m.p95_ms ?? m.max_ms ?? m.p50_ms);
    if (v != null && Number.isFinite(v)) vals.push(v);
  }
  if (vals.length === 0) return null;
  return Math.round(vals.reduce((a, b) => a + b, 0) * 100) / 100;
}

function orderedCaseNames(latest: BenchmarkRun | null, baseline: BenchmarkRun | null, history: BenchmarkRun[]): string[] {
  const seen = new Set<string>();
  const add = (r: BenchmarkRun | null) => {
    if (!r) return;
    for (const k of Object.keys(r.metrics)) seen.add(k);
  };
  add(latest);
  add(baseline);
  for (const r of history) add(r);

  const ordered: string[] = [];
  for (const key of CASE_ORDER) {
    if (seen.has(key)) {
      ordered.push(key);
      seen.delete(key);
    }
  }
  for (const rest of [...seen].sort()) ordered.push(rest);
  return ordered;
}

function caseSpeedupPill(comp: ComparisonEntry | null, ok: boolean): {
  tone: "fast" | "regress" | "flat" | "fail";
  text: string;
} {
  if (!ok) return { tone: "fail", text: "Failed" };
  if (!comp) return { tone: "flat", text: "Baseline" };
  if (comp.regressed || comp.pct_change > REGRESSION_PCT_THRESHOLD) {
    const pctStr = Math.abs(comp.pct_change) >= 100
      ? `+${Math.round(comp.pct_change)}%`
      : `+${comp.pct_change.toFixed(1)}%`;
    return { tone: "regress", text: `${pctStr} slower` };
  }
  if (comp.speedup_x !== null && comp.speedup_x >= 1.15) {
    return { tone: "fast", text: `${comp.speedup_x.toFixed(1)}x faster` };
  }
  if (comp.pct_change <= -5) {
    return { tone: "fast", text: `${Math.round(comp.pct_change)}% faster` };
  }
  if (comp.pct_change >= 5) {
    return { tone: "regress", text: `+${Math.round(comp.pct_change)}% slower` };
  }
  return { tone: "flat", text: "~0%" };
}

/** Build a smooth Catmull-Rom-like SVG path through points while clamping Y within bounds. */
function buildSmoothLinePath(pts: { x: number; y: number }[], minY: number, maxY: number): string {
  if (pts.length === 0) return "";
  if (pts.length === 1) return `M ${pts[0].x.toFixed(1)} ${pts[0].y.toFixed(1)}`;
  const clampY = (y: number) => Math.max(minY, Math.min(maxY, y));
  let d = `M ${pts[0].x.toFixed(1)} ${pts[0].y.toFixed(1)}`;
  for (let i = 0; i < pts.length - 1; i++) {
    const p0 = pts[Math.max(0, i - 1)];
    const p1 = pts[i];
    const p2 = pts[i + 1];
    const p3 = pts[Math.min(pts.length - 1, i + 2)];
    const cp1x = p1.x + (p2.x - p0.x) / 6;
    const cp1y = clampY(p1.y + (p2.y - p0.y) / 6);
    const cp2x = p2.x - (p3.x - p1.x) / 6;
    const cp2y = clampY(p2.y - (p3.y - p1.y) / 6);
    d += ` C ${cp1x.toFixed(1)} ${cp1y.toFixed(1)}, ${cp2x.toFixed(1)} ${cp2y.toFixed(1)}, ${p2.x.toFixed(1)} ${p2.y.toFixed(1)}`;
  }
  return d;
}

interface ChartPoint {
  index: number;
  run: BenchmarkRun;
  p50: number;
  p95: number | null;
  x: number;
  y: number;
  y95: number | null;
  regressed: boolean;
  speedupX: number | null;
}

function LatencyTrendChart({
  history,
  baseline,
  selectedCase,
}: {
  history: BenchmarkRun[];
  baseline: BenchmarkRun | null;
  selectedCase: string | null;
}) {
  const [hoveredIdx, setHoveredIdx] = useState<number | null>(null);

  const W = 720;
  const H = 224;
  const PAD = { top: 20, right: 20, bottom: 32, left: 58 };
  const plotW = W - PAD.left - PAD.right;
  const plotH = H - PAD.top - PAD.bottom;

  const series = useMemo(() => {
    const raw: { index: number; run: BenchmarkRun; p50: number; p95: number | null }[] = [];
    history.forEach((run, index) => {
      const p50 = runAggregateStat(run, "p50_ms", selectedCase);
      if (p50 == null) return;
      const p95 = runAggregateStat(run, "p95_ms", selectedCase);
      raw.push({ index, run, p50, p95 });
    });
    return raw;
  }, [history, selectedCase]);

  const baselineVal = useMemo(
    () => (baseline ? runAggregateStat(baseline, "p50_ms", selectedCase) : null),
    [baseline, selectedCase],
  );

  const { points, maxVal, ticks, baselineY, linePath, areaPath, p95Path } = useMemo(() => {
    if (series.length === 0) {
      return {
        points: [] as ChartPoint[],
        maxVal: 100,
        ticks: [0, 50, 100],
        baselineY: null as number | null,
        linePath: "",
        areaPath: "",
        p95Path: "",
      };
    }

    const candidates = series.flatMap((s) => (s.p95 != null ? [s.p50, s.p95] : [s.p50]));
    if (baselineVal != null) candidates.push(baselineVal);
    const rawMax = Math.max(...candidates, 1);
    const niceStep = (() => {
      const rough = rawMax / 4;
      const pow = Math.pow(10, Math.floor(Math.log10(rough || 1)));
      const norm = rough / pow;
      const mult = norm <= 1 ? 1 : norm <= 2 ? 2 : norm <= 5 ? 5 : 10;
      return mult * pow;
    })();
    const maxV = Math.max(niceStep * 4, Math.ceil(rawMax / niceStep) * niceStep);
    const tickList = [0, 1, 2, 3, 4].map((i) => Math.round((maxV / 4) * i * 10) / 10);

    const xOf = (i: number) =>
      series.length === 1 ? PAD.left + plotW / 2 : PAD.left + (i / (series.length - 1)) * plotW;
    const yOf = (val: number) => PAD.top + plotH - (Math.max(0, val) / maxV) * plotH;

    const pts: ChartPoint[] = series.map((s, i) => {
      const speedupX = baselineVal && baselineVal > 0 && s.p50 > 0 ? baselineVal / s.p50 : null;
      const pctChange = baselineVal && baselineVal > 0 ? ((s.p50 - baselineVal) / baselineVal) * 100 : 0;
      const deltaMs = baselineVal != null ? s.p50 - baselineVal : 0;
      const regressed = pctChange > REGRESSION_PCT_THRESHOLD && deltaMs > REGRESSION_DELTA_MS_THRESHOLD;
      return {
        index: s.index,
        run: s.run,
        p50: s.p50,
        p95: s.p95,
        x: xOf(i),
        y: yOf(s.p50),
        y95: s.p95 != null ? yOf(s.p95) : null,
        regressed,
        speedupX,
      };
    });

    const lPath = buildSmoothLinePath(pts, PAD.top, PAD.top + plotH);
    const aPath = pts.length > 1
      ? `${lPath} L ${pts[pts.length - 1].x.toFixed(1)} ${(PAD.top + plotH).toFixed(1)} L ${pts[0].x.toFixed(1)} ${(PAD.top + plotH).toFixed(1)} Z`
      : "";
    const p95Pts = pts.filter((p) => p.y95 != null).map((p) => ({ x: p.x, y: p.y95 as number }));
    const p95L = p95Pts.length > 1 ? buildSmoothLinePath(p95Pts, PAD.top, PAD.top + plotH) : "";

    return {
      points: pts,
      maxVal: maxV,
      ticks: tickList,
      baselineY: baselineVal != null ? yOf(baselineVal) : null,
      linePath: lPath,
      areaPath: aPath,
      p95Path: p95L,
    };
  }, [series, baselineVal, plotH, plotW]);

  const activePoint = hoveredIdx !== null
    ? (points[hoveredIdx] ?? points[points.length - 1] ?? null)
    : (points[points.length - 1] ?? null);

  if (points.length === 0) {
    return (
      <div className="pf-chart-empty">
        No p50 timing samples available for this benchmark selection.
      </div>
    );
  }

  const labelIndices = new Set<number>([0, points.length - 1]);
  if (points.length >= 5) labelIndices.add(Math.floor(points.length / 2));
  if (points.length >= 9) {
    labelIndices.add(Math.floor(points.length / 4));
    labelIndices.add(Math.floor((points.length * 3) / 4));
  }

  return (
    <div className="pf-chart-wrap" onMouseLeave={() => setHoveredIdx(null)}>
      <div className="pf-chart-inspector" aria-live="polite">
        {activePoint && (
          <>
            <span className="pf-insp-tag">
              {hoveredIdx !== null ? `Run #${activePoint.index + 1}` : `Latest · Run #${activePoint.index + 1}`}
            </span>
            <span className="pf-insp-val">
              p50 <b>{formatMs(activePoint.p50)}</b>
            </span>
            {activePoint.p95 != null && (
              <span className="pf-insp-val">
                p95 <b>{formatMs(activePoint.p95)}</b>
              </span>
            )}
            {activePoint.speedupX != null && activePoint.index > 0 && (
              <span className={`pf-insp-delta${activePoint.regressed ? " regress" : activePoint.speedupX >= 1.05 ? " fast" : ""}`}>
                {activePoint.regressed
                  ? `${((activePoint.p50 / (baselineVal ?? activePoint.p50) - 1) * 100).toFixed(1)}% slower`
                  : activePoint.speedupX >= 1.15
                    ? `${activePoint.speedupX.toFixed(1)}x faster`
                    : `${(((1 / activePoint.speedupX) - 1) * 100).toFixed(0)}% vs base`}
              </span>
            )}
            <span className="pf-insp-meta">
              {activePoint.run.label ? `${activePoint.run.label} · ` : ""}
              <code>{activePoint.run.git_sha}</code>
              {" · "}
              {formatShortTime(activePoint.run.iso_time, activePoint.run.ts_ms)}
            </span>
          </>
        )}
      </div>

      <svg
        className="pf-svg"
        viewBox={`0 0 ${W} ${H}`}
        role="img"
        aria-label={`Historical p50 latency trend across ${points.length} recorded benchmark runs`}
      >
        <defs>
          <linearGradient id="pf-area-grad" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" style={{ stopColor: "var(--accent)", stopOpacity: 0.24 }} />
            <stop offset="100%" style={{ stopColor: "var(--accent)", stopOpacity: 0.01 }} />
          </linearGradient>
        </defs>

        {/* Horizontal gridlines & Y-axis labels */}
        {ticks.map((t) => {
          const y = PAD.top + plotH - (t / maxVal) * plotH;
          return (
            <g key={t}>
              <line
                x1={PAD.left}
                x2={W - PAD.right}
                y1={y}
                y2={y}
                className={t === 0 ? "pf-axis-base" : "pf-gridline"}
              />
              <text x={PAD.left - 10} y={y + 3.5} textAnchor="end" className="pf-axis-lbl">
                {t >= 1000 ? `${(t / 1000).toFixed(1)}s` : `${Math.round(t)}ms`}
              </text>
            </g>
          );
        })}

        {/* Baseline reference rule */}
        {baselineY !== null && points.length > 1 && (
          <g className="pf-baseline-ref">
            <line
              x1={PAD.left}
              x2={W - PAD.right}
              y1={baselineY}
              y2={baselineY}
              className="pf-baseline-line"
            />
            <text
              x={W - PAD.right}
              y={Math.max(PAD.top + 10, baselineY - 5)}
              textAnchor="end"
              className="pf-baseline-lbl"
            >
              baseline {formatMs(baselineVal)}
            </text>
          </g>
        )}

        {/* Area fill under p50 */}
        {areaPath && <path d={areaPath} fill="url(#pf-area-grad)" />}

        {/* Subtle p95 secondary envelope */}
        {p95Path && <path d={p95Path} className="pf-line-p95" />}

        {/* Main p50 trend line */}
        {linePath && <path d={linePath} className="pf-line-p50" />}

        {/* Active vertical crosshair */}
        {activePoint && (
          <line
            x1={activePoint.x}
            x2={activePoint.x}
            y1={PAD.top}
            y2={PAD.top + plotH}
            className="pf-crosshair"
          />
        )}

        {/* X-axis tick labels */}
        {points.map((p, i) => {
          if (!labelIndices.has(i)) return null;
          const anchor = i === 0 ? "start" : i === points.length - 1 ? "end" : "middle";
          return (
            <text
              key={`xl-${p.index}`}
              x={p.x}
              y={H - 8}
              textAnchor={anchor}
              className="pf-axis-lbl"
            >
              {p.run.label ? p.run.label.slice(0, 12) : formatCompactAxisTime(p.run.iso_time, p.run.ts_ms, p.index)}
            </text>
          );
        })}

        {/* Hoverable & keyboard-focusable points */}
        {points.map((p, i) => {
          const isActive = activePoint?.index === p.index;
          return (
            <g
              key={`pt-${p.index}-${p.run.ts_ms}`}
              className={`pf-pt${isActive ? " active" : ""}${p.regressed ? " regress" : ""}`}
              tabIndex={0}
              role="button"
              aria-label={`Run ${p.index + 1}${p.run.label ? ` (${p.run.label})` : ""}: p50 ${formatMs(p.p50)}${p.p95 != null ? `, p95 ${formatMs(p.p95)}` : ""}`}
              onMouseEnter={() => setHoveredIdx(i)}
              onFocus={() => setHoveredIdx(i)}
              onBlur={() => setHoveredIdx(null)}
            >
              <circle cx={p.x} cy={p.y} r={14} className="pf-pt-hit" />
              <circle cx={p.x} cy={p.y} r={isActive ? 5.5 : 3.5} className="pf-pt-dot" />
            </g>
          );
        })}
      </svg>
    </div>
  );
}

export function PerfPanel() {
  const [data, setData] = useState<NormalizedBenchmarks | null>(null);
  const [loading, setLoading] = useState(true);
  const [running, setRunning] = useState(false);
  const [offlineNote, setOfflineNote] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [selectedCase, setSelectedCase] = useState<string | null>(null);
  const abortRef = useRef<AbortController | null>(null);
  const mountedRef = useRef(true);

  const loadBenchmarks = useCallback(async (silent = false) => {
    abortRef.current?.abort();
    const ctrl = new AbortController();
    abortRef.current = ctrl;
    if (!silent) setLoading(true);
    setError(null);
    const t0 = typeof performance !== "undefined" ? performance.now() : Date.now();
    try {
      const res = await fetch("api/v1/perf/benchmarks?limit=30", {
        method: "GET",
        headers: { Accept: "application/json" },
        credentials: "same-origin",
        signal: ctrl.signal,
      });
      recordApiTiming(
        "/perf/benchmarks",
        (typeof performance !== "undefined" ? performance.now() : Date.now()) - t0,
        parseServerTimingDur(res.headers?.get?.("Server-Timing") ?? null),
      );
      if (res.status === 404 || res.status === 501) {
        setData(null);
        setOfflineNote("The performance benchmark endpoint (/api/v1/perf/benchmarks) is not active on this server yet.");
        return;
      }
      if (!res.ok) {
        let msg = res.statusText || `HTTP ${res.status}`;
        try {
          const j = (await res.json()) as { error?: string; message?: string };
          msg = j.error ?? j.message ?? msg;
        } catch {
          /* keep statusText */
        }
        setError(`Could not load benchmark history: ${msg}`);
        return;
      }
      const json: unknown = await res.json();
      setOfflineNote(null);
      setData(normalizeBenchmarksPayload(json));
    } catch (e) {
      if ((e as Error)?.name === "AbortError") return;
      setData(null);
      setOfflineNote("Server unreachable or offline. Start Muster to collect and inspect benchmark runs.");
    } finally {
      if (!ctrl.signal.aborted) setLoading(false);
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    loadBenchmarks();
    return () => {
      mountedRef.current = false;
      abortRef.current?.abort();
    };
  }, [loadBenchmarks]);

  const runBenchmark = useCallback(async () => {
    if (running) return;
    setRunning(true);
    setError(null);
    try {
      const res = await fetch("api/v1/perf/benchmarks/run", {
        method: "POST",
        headers: {
          Accept: "application/json",
          "Content-Type": "application/json",
          "X-Muster": "1",
        },
        credentials: "same-origin",
        body: JSON.stringify({}),
      });
      if (res.status === 404 || res.status === 501) {
        setOfflineNote("Benchmark execution endpoint (/api/v1/perf/benchmarks/run) is not available on this server.");
        return;
      }
      if (!res.ok) {
        let msg = res.statusText || `HTTP ${res.status}`;
        try {
          const j = (await res.json()) as { error?: string; message?: string };
          msg = j.error ?? j.message ?? msg;
        } catch {
          /* keep statusText */
        }
        setError(`Benchmark run failed: ${msg}`);
        return;
      }
      try {
        const json: unknown = await res.json();
        const immediate = normalizeBenchmarksPayload(json);
        if (immediate.latest) {
          setOfflineNote(null);
          setData((prev) => {
            if (immediate.history.length > 1 || !prev) return immediate;
            const merged = [...prev.history, immediate.latest!].slice(-30);
            return normalizeBenchmarksPayload({
              history: merged,
              baseline: prev.baseline ?? immediate.baseline ?? merged[0],
              latest: immediate.latest,
              vs_baseline: immediate.vsBaseline,
              speedup_vs_baseline_x: immediate.speedupVsBaselineX,
              has_regression: immediate.hasRegression,
              history_count: Math.max(prev.totalCount + 1, immediate.totalCount),
            });
          });
        }
      } catch {
        /* 202 or empty body; reload below */
      }
      if (mountedRef.current) await loadBenchmarks(true);
    } catch (e) {
      if (mountedRef.current) setError(`Could not run benchmark: ${(e as Error)?.message || "network error"}`);
    } finally {
      if (mountedRef.current) setRunning(false);
    }
  }, [running, loadBenchmarks]);

  const caseNames = useMemo(
    () => (data ? orderedCaseNames(data.latest, data.baseline, data.history) : []),
    [data],
  );

  // Clear selected case if it no longer exists in loaded history
  useEffect(() => {
    if (selectedCase && !caseNames.includes(selectedCase)) setSelectedCase(null);
  }, [caseNames, selectedCase]);

  const latest = data?.latest ?? null;
  const baseline = data?.baseline ?? null;
  const currentP50 = latest ? runAggregateStat(latest, "p50_ms", selectedCase) : null;
  const currentP95 = latest ? runAggregateStat(latest, "p95_ms", selectedCase) : null;
  const baselineP50 = baseline ? runAggregateStat(baseline, "p50_ms", selectedCase) : null;

  const displayedSpeedupX = useMemo(() => {
    if (selectedCase) {
      if (currentP50 != null && baselineP50 != null && currentP50 > 0 && baselineP50 > 0 && (data?.history.length ?? 0) > 1) {
        return Math.round((baselineP50 / currentP50) * 100) / 100;
      }
      return null;
    }
    return data?.speedupVsBaselineX ?? null;
  }, [selectedCase, currentP50, baselineP50, data]);

  const speedupTone: "ok" | "warn" | "neutral" = useMemo(() => {
    if (data?.hasRegression) return "warn";
    if (displayedSpeedupX != null && displayedSpeedupX < 0.87) return "warn";
    if (displayedSpeedupX != null && displayedSpeedupX >= 1.05) return "ok";
    return "neutral";
  }, [data, displayedSpeedupX]);

  const okCasesCount = latest
    ? Object.values(latest.metrics).filter((m) => m.ok).length
    : 0;
  const totalCasesCount = latest ? Object.keys(latest.metrics).length : 0;

  const hasRuns = Boolean(data && data.history.length > 0 && latest);

  const maxCaseLatency = useMemo(() => {
    if (!latest) return 1;
    let m = 1;
    for (const name of caseNames) {
      const cur = latest.metrics[name]?.p50_ms ?? 0;
      const base = baseline?.metrics[name]?.p50_ms ?? 0;
      if (cur > m) m = cur;
      if (base > m) m = base;
    }
    return m;
  }, [latest, baseline, caseNames]);

  const bannerTone: "ok" | "warn" | "idle" = !hasRuns
    ? "idle"
    : data?.hasRegression
      ? "warn"
      : "ok";

  return (
    <div className="pf-lab">
      {error && <ErrorLine error={error} />}

      {/* Top Performance Lab Control Banner */}
      <section className={`dr-banner pf-banner ${bannerTone}`} aria-label="Performance Lab summary">
        <div className="dr-banner-lead">
          <span className={`dr-banner-icon ${bannerTone === "idle" ? "ok" : bannerTone}`} aria-hidden="true">
            <svg width="20" height="20" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.65">
              <path d="M2.2 11.5a5.8 5.8 0 1 1 11.6 0" strokeLinecap="round" />
              <path d="M8 10.5 11.3 6.2" strokeLinecap="round" />
              <circle cx="8" cy="10.5" r="1.25" fill="currentColor" stroke="none" />
            </svg>
          </span>
          <div className="dr-banner-text">
            <h2>
              {!hasRuns
                ? "Performance Lab ready"
                : data?.hasRegression
                  ? "Latency regression detected"
                  : displayedSpeedupX != null && displayedSpeedupX >= 1.15
                    ? `${displayedSpeedupX.toFixed(1)}x faster than baseline`
                    : "Latency within baseline envelope"}
            </h2>
            <p>
              {!hasRuns
                ? (offlineNote ?? "Measure wall-clock p50 & p95 latency across Muster and agent-patcher commands over time.")
                : (
                  <>
                    Latest run <code className="dr-addr">{latest?.git_sha}</code>
                    {latest?.label ? ` · ${latest.label}` : ""}
                    {latest?.platform ? ` · ${latest.platform}` : ""}
                    {latest ? ` · ${formatShortTime(latest.iso_time, latest.ts_ms)}` : ""}
                  </>
                )}
            </p>
          </div>
        </div>
        <div className="dr-banner-right">
          <Button
            variant="quiet"
            size="sm"
            onClick={() => loadBenchmarks()}
            disabled={loading || running}
            aria-label="Refresh benchmark history"
          >
            <svg className={loading && !running ? "dr-spin" : undefined} width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.65" aria-hidden="true">
              <path d="M13.5 8a5.5 5.5 0 1 1-1.4-3.7M13.5 2.5v2.7h-2.7" strokeLinecap="round" strokeLinejoin="round" />
            </svg>
            Refresh
          </Button>
          <Button
            variant="fill"
            size="sm"
            className="pf-run-btn"
            onClick={runBenchmark}
            disabled={running}
            aria-busy={running || undefined}
          >
            {running ? (
              <svg className="dr-spin" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
                <circle cx="8" cy="8" r="5.5" strokeOpacity="0.28" />
                <path d="M13.5 8A5.5 5.5 0 0 0 8 2.5" strokeLinecap="round" />
              </svg>
            ) : (
              <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
                <path d="M5 3.4 12.6 8 5 12.6V3.4Z" strokeLinejoin="round" fill="currentColor" fillOpacity="0.2" />
              </svg>
            )}
            {running ? "Running benchmark…" : "Run benchmark"}
          </Button>
        </div>
      </section>

      {/* Initial loading skeleton */}
      {loading && !data && !offlineNote && (
        <div className="pf-skeleton" role="status" aria-busy="true" aria-label="Loading performance benchmarks">
          <div className="pf-kpi-grid">
            {[0, 1, 2, 3].map((i) => (
              <div key={i} className="pf-kpi pf-kpi-skel">
                <span className="skel" style={{ width: "48%", height: 11 }} />
                <span className="skel" style={{ width: "62%", height: 28 }} />
                <span className="skel" style={{ width: "78%", height: 11 }} />
              </div>
            ))}
          </div>
          <div className="dr-sec pf-skel-card">
            <span className="skel" style={{ width: "32%", height: 14 }} />
            <span className="skel" style={{ width: "100%", height: 180 }} />
          </div>
        </div>
      )}

      {/* Empty / 404 / Offline state */}
      {!loading && !hasRuns && (
        <section className="dr-sec pf-empty" aria-label="No benchmark runs">
          <div className="pf-empty-inner">
            <div className="pf-empty-icon" aria-hidden="true">
              <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.6">
                <path d="M3 17 9 11l4 4 8-8" strokeLinecap="round" strokeLinejoin="round" />
                <path d="M16 7h5v5" strokeLinecap="round" strokeLinejoin="round" />
              </svg>
            </div>
            <h3>{offlineNote ? "Performance history unavailable" : "No benchmark runs recorded yet"}</h3>
            <p>
              {offlineNote
                ? offlineNote
                : "Run your first benchmark pass to capture a baseline across agent-patcher CLI startup, prompt status, meter queries, and Python cold imports."}
            </p>
            <div className="pf-empty-actions">
              <Button variant="fill" onClick={runBenchmark} disabled={running} aria-busy={running || undefined}>
                {running ? "Running benchmark…" : "Run benchmark"}
              </Button>
              <code className="dr-addr">agent-patcher bench --quick</code>
            </div>
          </div>
        </section>
      )}

      {/* Populated Performance Lab Dashboard */}
      {hasRuns && data && latest && (
        <>
          {/* 4 Sculpted KPI Cards */}
          <section className="pf-kpi-grid" aria-label="Performance summary metrics">
            <article className="pf-kpi">
              <div className="pf-kpi-top">
                <span className="lbl">Current p50 Latency</span>
                <span className="pf-kpi-tag">{selectedCase ? selectedCase : "Suite total"}</span>
              </div>
              <div className="pf-kpi-val">{formatMs(currentP50)}</div>
              <div className="pf-kpi-sub">
                {baselineP50 != null && data.history.length > 1
                  ? `Baseline ${formatMs(baselineP50)}`
                  : `${totalCasesCount} benchmark ${totalCasesCount === 1 ? "case" : "cases"} measured`}
              </div>
            </article>

            <article className="pf-kpi">
              <div className="pf-kpi-top">
                <span className="lbl">Current p95 Latency</span>
                <span className="pf-kpi-tag">Tail</span>
              </div>
              <div className="pf-kpi-val">{formatMs(currentP95)}</div>
              <div className="pf-kpi-sub">
                {currentP50 != null && currentP95 != null && currentP50 > 0
                  ? `${(currentP95 / currentP50).toFixed(2)}x p95/p50 spread`
                  : "95th percentile wall-clock"}
              </div>
            </article>

            <article className={`pf-kpi${speedupTone === "ok" ? " active" : speedupTone === "warn" ? " warn" : ""}`}>
              <div className="pf-kpi-top">
                <span className="lbl">Speedup vs Baseline</span>
                <span className="pf-kpi-tag">{selectedCase ? "Case" : "Geomean"}</span>
              </div>
              <div className="pf-kpi-val">
                {displayedSpeedupX != null
                  ? displayedSpeedupX >= 1
                    ? `${displayedSpeedupX.toFixed(1)}x`
                    : `${displayedSpeedupX.toFixed(2)}x`
                  : "1.0x"}
              </div>
              <div className="pf-kpi-sub">
                {displayedSpeedupX == null
                  ? "First recorded baseline"
                  : speedupTone === "warn"
                    ? "Regression alert (>15% slower)"
                    : displayedSpeedupX >= 1.05
                      ? `Faster vs ${baseline?.label || baseline?.git_sha || "baseline"}`
                      : "Steady vs initial baseline"}
              </div>
            </article>

            <article className="pf-kpi">
              <div className="pf-kpi-top">
                <span className="lbl">Recorded Runs</span>
                <span className="pf-kpi-tag">{okCasesCount}/{totalCasesCount} ok</span>
              </div>
              <div className="pf-kpi-val">{data.totalCount}</div>
              <div className="pf-kpi-sub">
                {data.history.length < data.totalCount
                  ? `Showing latest ${data.history.length} in trend`
                  : `Tracked since ${formatCompactAxisTime(baseline?.iso_time ?? "", baseline?.ts_ms ?? 0, 0)}`}
              </div>
            </article>
          </section>

          {/* Historical Latency Trend (p50) Chart */}
          <section className="dr-sec pf-chart-sec" aria-label="Historical Latency Trend">
            <div className="lbl dr-head pf-sec-head">
              <span>
                Historical Latency Trend <span className="pf-head-dim">(p50)</span>
              </span>
              <div className="pf-legend" aria-hidden="true">
                <span className="pf-leg-item"><i className="pf-leg-dot p50" />p50</span>
                <span className="pf-leg-item"><i className="pf-leg-dot p95" />p95</span>
                {data.history.length > 1 && <span className="pf-leg-item"><i className="pf-leg-dash" />Baseline</span>}
              </div>
            </div>

            {caseNames.length > 1 && (
              <div className="pf-case-chips" role="group" aria-label="Filter latency chart by benchmark case">
                <button
                  type="button"
                  className={`pf-chip${selectedCase === null ? " on" : ""}`}
                  aria-pressed={selectedCase === null}
                  onClick={() => setSelectedCase(null)}
                >
                  All cases
                </button>
                {caseNames.map((name) => (
                  <button
                    key={name}
                    type="button"
                    className={`pf-chip${selectedCase === name ? " on" : ""}`}
                    aria-pressed={selectedCase === name}
                    onClick={() => setSelectedCase(selectedCase === name ? null : name)}
                  >
                    {name}
                  </button>
                ))}
              </div>
            )}

            <LatencyTrendChart
              history={data.history}
              baseline={baseline}
              selectedCase={selectedCase}
            />
          </section>

          {/* Speedup Comparison vs Baseline Breakdown Table */}
          <section className="dr-sec pf-table-sec" aria-label="Speedup Comparison vs Baseline">
            <div className="lbl dr-head pf-sec-head">
              <span>Speedup Comparison vs Baseline</span>
              <span className="r">
                {baseline && data.history.length > 1
                  ? `Baseline ${baseline.label || baseline.git_sha} → Current ${latest.label || latest.git_sha}`
                  : `${caseNames.length} ${caseNames.length === 1 ? "case" : "cases"}`}
              </span>
            </div>

            <div className="pf-table-wrap">
              <table className="pf-tbl">
                <thead>
                  <tr>
                    <th scope="col">Benchmark case</th>
                    <th scope="col" className="pf-col-bar">Baseline vs Current</th>
                    <th scope="col" className="r">Baseline p50</th>
                    <th scope="col" className="r">Current p50</th>
                    <th scope="col" className="r">Current p95</th>
                    <th scope="col" className="r">vs Baseline</th>
                  </tr>
                </thead>
                <tbody>
                  {caseNames.map((name) => {
                    const cur = latest.metrics[name];
                    const base = baseline?.metrics[name];
                    const comp = data.vsBaseline[name] ?? null;
                    const ok = cur?.ok ?? false;
                    const pill = caseSpeedupPill(data.history.length > 1 ? comp : null, ok);
                    const curMs = cur?.p50_ms ?? cur?.mean_ms ?? null;
                    const baseMs = base?.p50_ms ?? base?.mean_ms ?? null;
                    const baseScale = baseMs != null ? Math.max(0.02, Math.min(1, baseMs / maxCaseLatency)) : 0;
                    const curScale = curMs != null ? Math.max(0.02, Math.min(1, curMs / maxCaseLatency)) : 0;
                    const isFocused = selectedCase === name;

                    return (
                      <tr
                        key={name}
                        className={`pf-row${isFocused ? " focused" : ""}${pill.tone === "regress" ? " regress" : ""}`}
                        onClick={() => setSelectedCase(isFocused ? null : name)}
                      >
                        <td>
                          <div className="pf-case-cell">
                            <span className={`pf-case-dot ${ok ? "ok" : "fail"}`} aria-hidden="true" />
                            <div className="pf-case-info">
                              <code className="pf-case-key">{name}</code>
                              {CASE_DESCRIPTIONS[name] && (
                                <span className="pf-case-desc">{CASE_DESCRIPTIONS[name]}</span>
                              )}
                              {!ok && cur?.error && <span className="pf-case-err">{cur.error}</span>}
                            </div>
                          </div>
                        </td>
                        <td className="pf-col-bar">
                          <div className="pf-bars" aria-hidden="true">
                            {baseMs != null && data.history.length > 1 && (
                              <div className="pf-bar-track">
                                <span
                                  className="pf-bar-fill base"
                                  style={{ transform: `scaleX(${baseScale})` }}
                                />
                              </div>
                            )}
                            <div className="pf-bar-track">
                              <span
                                className={`pf-bar-fill cur ${pill.tone}`}
                                style={{ transform: `scaleX(${curScale})` }}
                              />
                            </div>
                          </div>
                        </td>
                        <td className="r pf-num pf-dim">
                          {data.history.length > 1 ? formatMs(baseMs) : "–"}
                        </td>
                        <td className="r pf-num pf-strong">{formatMs(curMs)}</td>
                        <td className="r pf-num pf-dim">{formatMs(cur?.p95_ms)}</td>
                        <td className="r">
                          <span className={`pf-pill ${pill.tone}`}>
                            {pill.tone === "regress" && (
                              <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
                                <path d="M8 2.4 14 13H2L8 2.4Z" strokeLinejoin="round" />
                                <path d="M8 6.4v2.8" strokeLinecap="round" />
                                <circle cx="8" cy="11.1" r=".65" fill="currentColor" stroke="none" />
                              </svg>
                            )}
                            {pill.tone === "fast" && (
                              <svg width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.9" aria-hidden="true">
                                <path d="M8 12.5V3.5M4.5 7 8 3.5 11.5 7" strokeLinecap="round" strokeLinejoin="round" />
                              </svg>
                            )}
                            {pill.text}
                          </span>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </section>
        </>
      )}
    </div>
  );
}
