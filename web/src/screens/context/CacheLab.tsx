// Live Cache Manipulation & Breakpoint Inspector (CacheLab).
// Renders instant fallback telemetry derived from ContextView, seamlessly upgrades to
// server-authoritative /api/v1/sessions/{id}/context/cache data, maps prefix cache breakpoints,
// inspects per-call cache busts & edit horizons, and runs a live 60fps break-even simulator.
import { memo, useCallback, useEffect, useId, useMemo, useRef, useState, type CSSProperties, type JSX } from "react";
import { api } from "../../api/client";
import type {
  CacheEventKind,
  CacheInspectorDoc,
  CacheLayerBreakpoint,
  CacheSimDoc,
  CacheTimelineEvent,
  ContextView,
} from "../../api/types";
import { pad2, tokens as fmtTok, usd as fmtUsd } from "../../format";
import {
  CACHE_READ_MULTIPLIER,
  CACHE_TTL_SECONDS,
  deriveCacheDocFromView,
  eventBadgeMeta,
  inferInputPricePerM,
  prefixTokensOf,
  simulateCacheLocally,
} from "./cacheModel";
import "../../styles/cachelab.css";

export interface CacheLabProps {
  sessionId: string;
  agent: string;
  model: string | null;
  view: ContextView | null;
  externalSimDelta?: { delta: number; label: string; seq: number } | null;
}

type TimelineFilter = "all" | "disruptions" | "hits";

interface SimPreset {
  id: string;
  label: string;
  shortDelta: string;
  delta: number;
}

const SIM_PRESETS: readonly SimPreset[] = [
  { id: "trim-mcp", label: "Trim MCP", shortDelta: "-20k", delta: -20_000 },
  { id: "patcher-lean", label: "Patcher Lean", shortDelta: "-50k", delta: -50_000 },
  { id: "suppress-prompt", label: "Suppress Prompt", shortDelta: "-10k", delta: -10_000 },
  { id: "add-skill", label: "Add Skill", shortDelta: "+8k", delta: 8_000 },
];

const HORIZON_OPTIONS = [5, 10, 20, 30] as const;
const SIM_MIN_DELTA = -250_000;
const SIM_MAX_DELTA = 50_000;
const SIM_REFERENCE_PREFIX = 120_000;

const LAYER_LABELS: Record<string, string> = {
  system_prompt: "System prompt",
  system_tools: "System tools",
  mcp_tools: "MCP tools",
  mcp_instructions: "MCP instructions",
  custom_agents: "Custom agents",
  memory_files: "CLAUDE.md / memory",
  skills: "Skills",
  slash_commands: "Slash commands",
  messages: "Turns / messages",
};

function clampDelta(n: number): number {
  if (!Number.isFinite(n)) return 0;
  return Math.max(SIM_MIN_DELTA, Math.min(SIM_MAX_DELTA, Math.round(n / 1000) * 1000));
}

function fmtSignedTok(n: number): string {
  if (!Number.isFinite(n) || n === 0) return "0";
  const sign = n > 0 ? "+" : "-";
  const abs = Math.abs(n);
  if (abs >= 1_000_000) return `${sign}${(abs / 1_000_000).toFixed(1)}M`;
  if (abs >= 1_000) return `${sign}${(abs / 1_000).toFixed(1)}k`;
  return `${sign}${Math.round(abs).toLocaleString()}`;
}

function fmtUsdPrecise(n: number): string {
  if (!Number.isFinite(n)) return "–";
  const abs = Math.abs(n);
  if (abs === 0) return "$0.00";
  if (abs < 0.001) return `$${abs.toFixed(4)}`;
  if (abs < 0.01) return `$${abs.toFixed(3)}`;
  return `$${abs.toFixed(2)}`;
}

function fmtSignedUsdCost(costDelta: number): string {
  if (!Number.isFinite(costDelta) || Math.abs(costDelta) < 0.00005) return "$0.00";
  const sign = costDelta > 0 ? "+" : "-";
  return `${sign}${fmtUsdPrecise(Math.abs(costDelta))}`;
}

function fmtTtl(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds <= 0) return "5m TTL";
  if (seconds % 60 === 0) return `${Math.round(seconds / 60)}m TTL`;
  return `${Math.round(seconds)}s TTL`;
}

function fmtOffsetMs(ms: number | null): string | null {
  if (ms == null || !Number.isFinite(ms)) return null;
  // Distinguish unix epoch timestamps from session-relative offsets.
  if (ms > 1_000_000_000_000) {
    const d = new Date(ms);
    return `${pad2(d.getHours())}:${pad2(d.getMinutes())}:${pad2(d.getSeconds())}`;
  }
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(totalSec / 60);
  const s = totalSec % 60;
  return `+${m}m ${pad2(s)}s`;
}

function humanLayerName(id: string): string {
  return LAYER_LABELS[id] ?? id.replaceAll("_", " ").replace(/^./, (c) => c.toUpperCase());
}

function isDisruptionKind(kind: CacheEventKind): boolean {
  return (
    kind === "prefix_bust" ||
    kind === "ttl_expired" ||
    kind === "mcp_toggle" ||
    kind === "prompt_patch" ||
    kind === "compaction_trim"
  );
}

function rootCauseNote(ev: CacheTimelineEvent): string {
  switch (ev.kind) {
    case "prefix_bust":
      return "An upstream prefix byte changed before the cached boundary, forcing the provider to re-write downstream tokens at 1.25× input cost.";
    case "ttl_expired":
      return "The idle gap exceeded the provider's ephemeral cache TTL, evicting the warm prefix so the next call had to re-populate it.";
    case "mcp_toggle":
      return "Enabling or disabling an MCP server modified the tool-definition prefix block, creating a new context version and invalidating downstream cache entries.";
    case "prompt_patch":
      return "A system prompt, skill, or instruction edit shifted the start of the prompt prefix, requiring a one-turn cache re-write before steady-state savings begin.";
    case "compaction_trim":
      return "History compaction trimmed older turns while preserving the static prefix layers where possible.";
    case "cache_warm":
      return "Initial cold call populating the static prefix into ephemeral prompt cache for subsequent turns.";
    case "cache_hit":
      return "Prefix hash matched the warm cache cleanly; cached tokens billed at 0.10× input rate (90% savings).";
  }
}

function emptyDoc(sessionId: string, agent: string, model: string | null): CacheInspectorDoc {
  return {
    session_id: sessionId,
    agent,
    model,
    summary: {
      total_calls: 0,
      avg_hit_ratio: 0,
      latest_hit_ratio: 0,
      total_cache_read: 0,
      total_cache_write: 0,
      bust_count: 0,
      ttl_expiry_count: 0,
      edit_horizon_count: 0,
      estimated_saved_usd: 0,
      estimated_bust_cost_usd: 0,
      ttl_seconds: CACHE_TTL_SECONDS,
    },
    breakpoints: [],
    events: [],
  };
}

const RefreshIcon = ({ spinning }: { spinning: boolean }) => (
  <svg
    className={spinning ? "cl-spin" : undefined}
    width="13"
    height="13"
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    strokeWidth="1.6"
    aria-hidden="true"
  >
    <path d="M13.5 8a5.5 5.5 0 1 1-1.8-4.1M13.5 2.5v3h-3" />
  </svg>
);

function niceUsdCeiling(maxVal: number): number {
  if (!Number.isFinite(maxVal) || maxVal <= 0) return 0.1;
  const rough = maxVal * 1.14;
  const mag = Math.pow(10, Math.floor(Math.log10(rough)));
  const norm = rough / mag;
  const step =
    norm <= 1.2 ? 1.2 : norm <= 1.5 ? 1.5 : norm <= 2 ? 2 : norm <= 2.5 ? 2.5 : norm <= 3 ? 3 : norm <= 4 ? 4 : norm <= 5 ? 5 : norm <= 6 ? 6 : norm <= 8 ? 8 : 10;
  return step * mag;
}

// ---- Cumulative Cost & Break-Even Dual-Curve SVG Chart -------------------------------------

interface SimCurvePoint {
  turn: number;
  cumBase: number;
  cumMod: number;
  cumDelta: number;
}

const SimChart = memo(function SimChart({ sim }: { sim: CacheSimDoc }) {
  const [hoverIdx, setHoverIdx] = useState<number | null>(null);
  const uid = useId().replaceAll(":", "");

  const points: SimCurvePoint[] = useMemo(() => {
    let baseAcc = 0;
    let modAcc = 0;
    return sim.turns.map((t) => {
      baseAcc += t.baseline_cost_usd;
      modAcc += t.modified_cost_usd;
      return {
        turn: t.turn,
        cumBase: baseAcc,
        cumMod: modAcc,
        cumDelta: t.cumulative_delta_usd,
      };
    });
  }, [sim.turns]);

  const W = 760;
  const H = 244;
  const padL = 62;
  const padR = 24;
  const padT = 34;
  const padB = 30;
  const plotW = W - padL - padR;
  const plotH = H - padT - padB;

  const maxY = useMemo(() => {
    let hi = 0;
    for (const pt of points) {
      if (pt.cumBase > hi) hi = pt.cumBase;
      if (pt.cumMod > hi) hi = pt.cumMod;
    }
    return niceUsdCeiling(hi);
  }, [points]);

  const n = points.length;
  const xFor = useCallback(
    (idx: number) => (n <= 1 ? padL + plotW / 2 : padL + (idx / (n - 1)) * plotW),
    [n, padL, plotW],
  );
  const yFor = useCallback(
    (val: number) => padT + plotH - Math.min(1, Math.max(0, val / maxY)) * plotH,
    [maxY, padT, plotH],
  );

  const basePath = useMemo(
    () => points.map((p, i) => `${i === 0 ? "M" : "L"}${xFor(i).toFixed(1)},${yFor(p.cumBase).toFixed(1)}`).join(" "),
    [points, xFor, yFor],
  );

  const modPath = useMemo(
    () => points.map((p, i) => `${i === 0 ? "M" : "L"}${xFor(i).toFixed(1)},${yFor(p.cumMod).toFixed(1)}`).join(" "),
    [points, xFor, yFor],
  );

  const diffAreaPath = useMemo(() => {
    if (points.length < 2) return "";
    const forward = points.map((p, i) => `${i === 0 ? "M" : "L"}${xFor(i).toFixed(1)},${yFor(p.cumMod).toFixed(1)}`).join(" ");
    const backward = [...points]
      .reverse()
      .map((p, revI) => {
        const origI = points.length - 1 - revI;
        return `L${xFor(origI).toFixed(1)},${yFor(p.cumBase).toFixed(1)}`;
      })
      .join(" ");
    return `${forward} ${backward} Z`;
  }, [points, xFor, yFor]);

  const isNetSaving = sim.net_savings_over_horizon_usd >= 0;
  const beTurn = sim.break_even_turns;
  const beInHorizon = beTurn != null && beTurn >= 1 && beTurn <= n;
  const beIdx = beInHorizon ? beTurn - 1 : -1;
  const beX = beIdx >= 0 ? xFor(beIdx) : 0;
  const beY = beIdx >= 0 ? yFor(points[beIdx].cumMod) : 0;

  const bePillW = 114;
  const bePillX = Math.max(padL, Math.min(W - padR - bePillW, beX - bePillW / 2));

  const yTicks = [0, 0.25, 0.5, 0.75, 1].map((f) => ({
    val: maxY * f,
    y: padT + plotH * (1 - f),
  }));

  const xTickIndices = useMemo(() => {
    if (n <= 10) return points.map((_, i) => i);
    const step = n <= 20 ? 2 : 5;
    const idxs: number[] = [];
    for (let i = 0; i < n; i++) {
      if (i === 0 || i === n - 1 || (i + 1) % step === 0) idxs.push(i);
    }
    return idxs;
  }, [n, points]);

  const handlePointerMove = useCallback(
    (e: React.MouseEvent<SVGSVGElement>) => {
      if (n === 0) return;
      const rect = e.currentTarget.getBoundingClientRect();
      if (rect.width <= 0) return;
      const svgX = ((e.clientX - rect.left) / rect.width) * W;
      const norm = Math.max(0, Math.min(1, (svgX - padL) / plotW));
      const idx = n <= 1 ? 0 : Math.round(norm * (n - 1));
      setHoverIdx(idx);
    },
    [n, plotW],
  );

  const activePt = hoverIdx != null && points[hoverIdx] ? points[hoverIdx] : points.at(-1) ?? null;
  const gradGoodId = `cl-area-good-${uid}`;
  const gradWarnId = `cl-area-warn-${uid}`;

  // Floating crosshair tooltip geometry (auto-flips left/right and clamps vertically inside plot)
  const hoverPt = hoverIdx != null ? points[hoverIdx] ?? null : null;
  const tipW = 180;
  const tipH = 74;
  const hoverX = hoverIdx != null ? xFor(hoverIdx) : 0;
  const hoverBaseY = hoverPt ? yFor(hoverPt.cumBase) : 0;
  const hoverModY = hoverPt ? yFor(hoverPt.cumMod) : 0;
  const tipX = hoverX + 12 + tipW <= W - padR ? hoverX + 12 : Math.max(padL + 4, hoverX - tipW - 12);
  const tipY = Math.max(
    padT + 2,
    Math.min(padT + plotH - tipH - 2, Math.min(hoverBaseY, hoverModY) - tipH / 2),
  );

  return (
    <div className="cl-chart-box">
      <div className="cl-chart-head">
        <div className="cl-chart-legend" aria-label="Chart legend">
          <span className="cl-chart-legend-item">
            <i className="cl-leg-swatch is-base" aria-hidden="true" />
            Baseline cumulative cost
          </span>
          <span className="cl-chart-legend-item">
            <i className={`cl-leg-swatch ${isNetSaving ? "is-mod-good" : "is-mod-warn"}`} aria-hidden="true" />
            Modified cumulative cost
          </span>
          {beInHorizon && (
            <span className="cl-chart-legend-item">
              <i className="cl-leg-swatch is-be" aria-hidden="true" />
              Break-even turn (T{beTurn})
            </span>
          )}
        </div>
        {activePt && (
          <div className="cl-chart-hover-readout">
            <span>
              T{pad2(activePt.turn)} · Baseline <b>{fmtUsdPrecise(activePt.cumBase)}</b> · Modified{" "}
              <b>{fmtUsdPrecise(activePt.cumMod)}</b> · Net{" "}
              <b className={activePt.cumDelta <= 0 ? "is-good" : "is-warn"}>
                {fmtSignedUsdCost(activePt.cumDelta)}
              </b>
            </span>
          </div>
        )}
      </div>

      <svg
        className="cl-svg"
        viewBox={`0 0 ${W} ${H}`}
        role="img"
        aria-label={`Cumulative prompt cache cost over ${n} turns comparing baseline and modified prefix`}
        onMouseMove={handlePointerMove}
        onMouseLeave={() => setHoverIdx(null)}
      >
        <defs>
          <linearGradient id={gradGoodId} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="var(--accent)" stopOpacity="0.22" />
            <stop offset="100%" stopColor="var(--accent)" stopOpacity="0.04" />
          </linearGradient>
          <linearGradient id={gradWarnId} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor="var(--attn)" stopOpacity="0.22" />
            <stop offset="100%" stopColor="var(--attn)" stopOpacity="0.04" />
          </linearGradient>
        </defs>

        {/* Horizontal gridlines & crisp Y labels */}
        {yTicks.map((tk, idx) => (
          <g key={idx}>
            <line
              className={idx === 0 ? "cl-svg-axis" : "cl-svg-grid"}
              x1={padL}
              y1={tk.y}
              x2={W - padR}
              y2={tk.y}
            />
            <text x={padL - 10} y={tk.y + 3.5} textAnchor="end">
              {fmtUsdPrecise(tk.val)}
            </text>
          </g>
        ))}

        {/* Differential shaded gradient area */}
        {diffAreaPath && (
          <path
            d={diffAreaPath}
            fill={`url(#${isNetSaving ? gradGoodId : gradWarnId})`}
          />
        )}

        {/* Glowing emerald break-even vertical marker + pill callout */}
        {beInHorizon && (
          <g>
            <line className="cl-svg-be-glow" x1={beX} y1={padT - 6} x2={beX} y2={padT + plotH} />
            <line className="cl-svg-be-line" x1={beX} y1={padT - 6} x2={beX} y2={padT + plotH} />
            <rect
              className="cl-svg-be-pill"
              x={bePillX}
              y={5}
              width={bePillW}
              height={20}
              rx={10}
            />
            <circle className="cl-svg-be-pill-dot" cx={bePillX + 11} cy={15} r={3} />
            <text
              className="cl-svg-be-text"
              x={bePillX + 20}
              y={18.5}
              textAnchor="start"
            >
              Break-even · T{beTurn}
            </text>
          </g>
        )}

        {/* Baseline dashed curve */}
        {basePath && <path className="cl-svg-base" d={basePath} />}

        {/* Modified solid curve */}
        {modPath && (
          <path className={isNetSaving ? "cl-svg-mod-good" : "cl-svg-mod-warn"} d={modPath} />
        )}

        {/* Break-even glowing intersection beacon */}
        {beInHorizon && (
          <g>
            <circle className="cl-svg-be-halo" cx={beX} cy={beY} r={8.5} />
            <circle className="cl-svg-be-dot" cx={beX} cy={beY} r={4.2} />
          </g>
        )}

        {/* Hover crosshair, active curve points & floating precision tooltip */}
        {hoverPt && (
          <g pointerEvents="none">
            <line
              className="cl-svg-cursor"
              x1={hoverX}
              y1={padT}
              x2={hoverX}
              y2={padT + plotH}
            />
            <circle className="cl-svg-pt-base" cx={hoverX} cy={hoverBaseY} r={4} />
            <circle
              className={isNetSaving ? "cl-svg-pt-good" : "cl-svg-pt-warn"}
              cx={hoverX}
              cy={hoverModY}
              r={4.5}
            />

            <g transform={`translate(${tipX.toFixed(1)}, ${tipY.toFixed(1)})`}>
              <rect className="cl-svg-tip-shadow" x={1} y={3} width={tipW} height={tipH} rx={7} />
              <rect className="cl-svg-tip-bg" x={0} y={0} width={tipW} height={tipH} rx={7} />
              <text className="cl-svg-tip-title" x={10} y={17}>
                Turn T{pad2(hoverPt.turn)}
              </text>
              <text
                className={hoverPt.cumDelta <= 0 ? "cl-svg-tip-good" : "cl-svg-tip-warn"}
                x={tipW - 10}
                y={17}
                textAnchor="end"
              >
                {fmtSignedUsdCost(hoverPt.cumDelta)}
              </text>
              <line className="cl-svg-tip-rule" x1={10} y1={25} x2={tipW - 10} y2={25} />

              <line className="cl-svg-base" x1={10} y1={41} x2={22} y2={41} />
              <text className="cl-svg-tip-lbl" x={28} y={44.5}>
                Baseline
              </text>
              <text className="cl-svg-tip-val" x={tipW - 10} y={44.5} textAnchor="end">
                {fmtUsdPrecise(hoverPt.cumBase)}
              </text>

              <line
                className={isNetSaving ? "cl-svg-mod-good" : "cl-svg-mod-warn"}
                x1={10}
                y1={59}
                x2={22}
                y2={59}
              />
              <text className="cl-svg-tip-lbl" x={28} y={62.5}>
                Modified
              </text>
              <text className="cl-svg-tip-val" x={tipW - 10} y={62.5} textAnchor="end">
                {fmtUsdPrecise(hoverPt.cumMod)}
              </text>
            </g>
          </g>
        )}

        {/* X-axis Turn ticks */}
        {xTickIndices.map((idx) => (
          <text key={idx} x={xFor(idx)} y={H - 8} textAnchor="middle">
            T{points[idx].turn}
          </text>
        ))}
      </svg>
    </div>
  );
});

// ---- Main Flagship Component: CacheLab -----------------------------------------------------

export function CacheLab({
  sessionId,
  agent,
  model,
  view,
  externalSimDelta,
}: CacheLabProps): JSX.Element {
  const [serverDoc, setServerDoc] = useState<CacheInspectorDoc | null>(null);
  const [loading, setLoading] = useState(false);
  const [syncError, setSyncError] = useState<string | null>(null);
  const [refreshSeq, setRefreshSeq] = useState(0);
  const [syncedPricePerM, setSyncedPricePerM] = useState<number | null>(null);

  // 1. Instant fallback derived from ContextView + seamless upgrade from server telemetry
  const derivedPricePerM = syncedPricePerM ?? inferInputPricePerM(model ?? view?.latest?.model);
  const derivedDoc = useMemo<CacheInspectorDoc>(
    () =>
      view
        ? deriveCacheDocFromView(sessionId, agent, model, view, derivedPricePerM)
        : emptyDoc(sessionId, agent, model),
    [sessionId, agent, model, view, derivedPricePerM],
  );

  const viewSeriesLen = view?.series?.length ?? 0;
  const viewRev = view?.rev;
  const liveChangeRef = useRef<{ sessionId: string; len: number; rev: number | undefined }>({
    sessionId,
    len: viewSeriesLen,
    rev: viewRev,
  });

  useEffect(() => {
    setServerDoc(null);
    setSyncError(null);
    setSyncedPricePerM(null);
  }, [sessionId]);

  // Debounced refresh whenever the live session's ContextView advances (series length or rev).
  useEffect(() => {
    const prev = liveChangeRef.current;
    if (prev.sessionId !== sessionId) {
      liveChangeRef.current = { sessionId, len: viewSeriesLen, rev: viewRev };
      return;
    }
    if (prev.len === viewSeriesLen && prev.rev === viewRev) return;
    liveChangeRef.current = { sessionId, len: viewSeriesLen, rev: viewRev };
    const timer = window.setTimeout(() => {
      setRefreshSeq((n) => n + 1);
    }, 250);
    return () => window.clearTimeout(timer);
  }, [sessionId, viewSeriesLen, viewRev]);

  useEffect(() => {
    let alive = true;
    setLoading(true);
    setSyncError(null);
    api
      .contextCache(sessionId)
      .then((res) => {
        if (!alive) return;
        setServerDoc(res);
        setLoading(false);
      })
      .catch((err: unknown) => {
        if (!alive) return;
        setLoading(false);
        const msg = err instanceof Error ? err.message : "Live cache endpoint unavailable";
        setSyncError(msg);
      });
    return () => {
      alive = false;
    };
  }, [sessionId, refreshSeq]);

  const serverBehind = Boolean(view && serverDoc && view.series.length > serverDoc.events.length);
  const usingServer = serverDoc != null && serverDoc.session_id === sessionId && !serverBehind;
  const doc = usingServer ? serverDoc : derivedDoc;
  const summary = doc.summary;
  const resolvedModel = doc.model ?? model;

  // 2. Prefix Breakpoint interactive state
  const [hoveredLayerId, setHoveredLayerId] = useState<string | null>(null);
  const [selectedLayerId, setSelectedLayerId] = useState<string | null>(null);
  const activeLayerId = hoveredLayerId ?? selectedLayerId;

  const selectedLayer: CacheLayerBreakpoint | null = useMemo(
    () => doc.breakpoints.find((b) => b.id === selectedLayerId) ?? null,
    [doc.breakpoints, selectedLayerId],
  );

  const prefixTokens = useMemo(() => prefixTokensOf(doc), [doc]);
  const mutableTokens = useMemo(
    () => doc.breakpoints.filter((b) => b.mutable).reduce((acc, b) => acc + b.tokens, 0),
    [doc.breakpoints],
  );

  // 3. Timeline filter + selection state
  const [filter, setFilter] = useState<TimelineFilter>("all");
  const [selectedSeq, setSelectedSeq] = useState<number | null>(null);

  const disruptionCount = useMemo(
    () => doc.events.filter((e) => isDisruptionKind(e.kind)).length,
    [doc.events],
  );
  const hitCount = useMemo(
    () => doc.events.filter((e) => e.kind === "cache_hit").length,
    [doc.events],
  );

  const filteredEvents = useMemo(() => {
    if (filter === "disruptions") return doc.events.filter((e) => isDisruptionKind(e.kind));
    if (filter === "hits") return doc.events.filter((e) => e.kind === "cache_hit");
    return doc.events;
  }, [doc.events, filter]);

  // Pick a sensible default event (latest disruption if present, else latest event)
  const defaultEventSeq = useMemo(() => {
    if (!filteredEvents.length) return null;
    for (let i = filteredEvents.length - 1; i >= 0; i--) {
      if (isDisruptionKind(filteredEvents[i].kind)) return filteredEvents[i].seq;
    }
    return filteredEvents[filteredEvents.length - 1].seq;
  }, [filteredEvents]);

  const activeEventIdx = useMemo(() => {
    if (!filteredEvents.length) return -1;
    const targetSeq = selectedSeq ?? defaultEventSeq;
    const found = filteredEvents.findIndex((e) => e.seq === targetSeq);
    return found >= 0 ? found : filteredEvents.length - 1;
  }, [filteredEvents, selectedSeq, defaultEventSeq]);

  const activeEvent: CacheTimelineEvent | null =
    activeEventIdx >= 0 ? filteredEvents[activeEventIdx] : null;

  // 4. Interactive Cache Manipulation Simulator state
  const [simDelta, setSimDelta] = useState<number>(-20_000);
  const [simLabel, setSimLabel] = useState<string>("Trim MCP (-20k)");
  const [turnsAhead, setTurnsAhead] = useState<number>(10);
  const simSectionRef = useRef<HTMLElement>(null);
  const lastExtSeqRef = useRef<number | null>(null);

  useEffect(() => {
    if (!externalSimDelta) return;
    if (lastExtSeqRef.current === externalSimDelta.seq) return;
    lastExtSeqRef.current = externalSimDelta.seq;
    setSimDelta(clampDelta(externalSimDelta.delta));
    setSimLabel(externalSimDelta.label || "Prompt patch simulation");
    simSectionRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }, [externalSimDelta]);

  const simUsingReferencePrefix = prefixTokens <= 0;
  const simBasePrefix = simUsingReferencePrefix ? SIM_REFERENCE_PREFIX : prefixTokens;
  const effectivePricePerM = syncedPricePerM ?? inferInputPricePerM(resolvedModel);

  const [serverSim, setServerSim] = useState<{
    sessionId: string;
    prefixTokens: number;
    delta: number;
    turnsAhead: number;
    label: string;
    doc: CacheSimDoc;
  } | null>(null);
  const simReqSeqRef = useRef(0);

  useEffect(() => {
    setServerSim(null);
  }, [sessionId]);

  // Debounced sync with backend /context/cache/simulate for authoritative model/gateway pricing.
  useEffect(() => {
    if (simUsingReferencePrefix) {
      setServerSim(null);
      return;
    }
    const seq = ++simReqSeqRef.current;
    const timer = window.setTimeout(() => {
      api
        .simulateCache(sessionId, {
          delta_prefix_tokens: simDelta,
          turns_ahead: turnsAhead,
          label: simLabel,
        })
        .then((res) => {
          if (seq !== simReqSeqRef.current) return;
          if (res.current_prefix_tokens > 0) {
            setServerSim({
              sessionId,
              prefixTokens,
              delta: simDelta,
              turnsAhead,
              label: simLabel,
              doc: res,
            });
            if (
              typeof res.input_price_per_m === "number" &&
              Number.isFinite(res.input_price_per_m) &&
              res.input_price_per_m > 0
            ) {
              setSyncedPricePerM(Math.round(res.input_price_per_m * 1000) / 1000);
            } else {
              const baseTurn = res.turns[0];
              if (res.current_prefix_tokens >= 1000 && baseTurn && baseTurn.baseline_cost_usd >= 0.0001) {
                const inferred =
                  (baseTurn.baseline_cost_usd * 1_000_000) /
                  (res.current_prefix_tokens * CACHE_READ_MULTIPLIER);
                if (Number.isFinite(inferred) && inferred > 0) {
                  setSyncedPricePerM(Math.round(inferred * 1000) / 1000);
                }
              }
            }
          }
        })
        .catch(() => {
          // Graceful fallback to instant local model when offline/mocked.
        });
    }, 180);
    return () => {
      window.clearTimeout(timer);
      simReqSeqRef.current += 1;
    };
  }, [sessionId, simDelta, turnsAhead, simLabel, simUsingReferencePrefix, prefixTokens]);

  const localSimDoc = useMemo<CacheSimDoc>(
    () => simulateCacheLocally(simBasePrefix, simDelta, turnsAhead, effectivePricePerM, simLabel),
    [simBasePrefix, simDelta, turnsAhead, effectivePricePerM, simLabel],
  );

  const useServerSim =
    !simUsingReferencePrefix &&
    serverSim != null &&
    serverSim.sessionId === sessionId &&
    serverSim.prefixTokens === prefixTokens &&
    serverSim.delta === simDelta &&
    serverSim.turnsAhead === turnsAhead &&
    serverSim.label === simLabel;

  const simDoc = useServerSim ? serverSim.doc : localSimDoc;

  const handleSelectPreset = useCallback((preset: SimPreset) => {
    setSimDelta(preset.delta);
    setSimLabel(`${preset.label} (${preset.shortDelta})`);
  }, []);

  const handleSimulateLayerTrim = useCallback((layer: CacheLayerBreakpoint) => {
    if (layer.tokens <= 0) return;
    const clamped = clampDelta(-layer.tokens);
    setSimDelta(clamped === 0 ? -1000 : clamped);
    setSimLabel(`Trim ${layer.label} (-${fmtTok(layer.tokens)})`);
    simSectionRef.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  }, []);

  // KPI derived values
  const avgHitPct = Math.round(summary.avg_hit_ratio * 100);
  const latestHitPct = Math.round(summary.latest_hit_ratio * 100);
  const litSegments = Math.round((avgHitPct / 100) * 16);
  const segClass = avgHitPct >= 70 ? "is-on" : avgHitPct >= 40 ? "is-mid" : "is-low";

  const totalRW = summary.total_cache_read + summary.total_cache_write;
  const readSharePct = totalRW > 0 ? (summary.total_cache_read / totalRW) * 100 : 0;
  const writeSharePct = totalRW > 0 ? 100 - readSharePct : 0;
  const reuseRatio =
    summary.total_cache_write > 0
      ? `${(summary.total_cache_read / summary.total_cache_write).toFixed(1)}× read-to-write ratio`
      : summary.total_cache_read > 0
        ? "100% warm cache reads"
        : "Awaiting cache activity";

  const totalDisruptions = summary.bust_count + summary.ttl_expiry_count + summary.edit_horizon_count;
  const netSavedUsd = summary.estimated_saved_usd - summary.estimated_bust_cost_usd;

  // Break-even callout copy
  const breakEvenHeadline = useMemo(() => {
    if (simDoc.delta_prefix_tokens === 0) return "No prefix change";
    if (simDoc.delta_prefix_tokens > 0) return "No break-even (prefix grew)";
    if (simDoc.break_even_turns == null) return "Does not break even";
    if (simDoc.break_even_turns === 1) return "Immediate savings (Turn 1)";
    return `Breaks even on Turn ${simDoc.break_even_turns}`;
  }, [simDoc]);

  const breakEvenSub = useMemo(() => {
    const netCostDelta = -simDoc.net_savings_over_horizon_usd;
    const netText = `Net ${fmtSignedUsdCost(netCostDelta)} over ${turnsAhead} turns`;
    if (simDoc.break_even_turns != null && simDoc.break_even_turns > turnsAhead) {
      return `${netText} · Needs ${simDoc.break_even_turns} turns to break even`;
    }
    return netText;
  }, [simDoc, turnsAhead]);

  return (
    <div className="cl-root" data-testid="cache-lab">
      {/* ---- Header Strip ---- */}
      <div className="cl-topbar">
        <div className="cl-topbar-left">
          <h2 className="cl-title">Live Cache Manipulation &amp; Breakpoint Inspector</h2>
          <span className={`cl-pill${usingServer ? " is-live" : ""}`}>
            <i className={`cl-dot${usingServer ? " is-live" : ""}`} aria-hidden="true" />
            {usingServer ? "Live telemetry" : "Derived from view"}
          </span>
          <span className="cl-pill is-cache">{fmtTtl(summary.ttl_seconds)}</span>
          {resolvedModel && <span className="cl-pill">{resolvedModel}</span>}
        </div>
        <div className="cl-topbar-right">
          {syncError && !usingServer && (
            <span className="cl-sync-note is-err" title={syncError}>
              Fallback active
            </span>
          )}
          <button
            type="button"
            className="cl-btn"
            disabled={loading}
            onClick={() => setRefreshSeq((n) => n + 1)}
          >
            <RefreshIcon spinning={loading} />
            {loading ? "Refreshing…" : "Refresh"}
          </button>
        </div>
      </div>

      {/* ---- 1. Cache Telemetry KPI Strip (4 sleek cards) ---- */}
      <div className="cl-kpis" role="region" aria-label="Cache telemetry KPIs">
        <article className={`cl-kpi ${avgHitPct >= 65 ? "is-good" : avgHitPct > 0 ? "is-cache" : ""}`}>
          <div className="cl-kpi-head">
            <span className="cl-kpi-label">Cache Hit Ratio</span>
            <span className="cl-kpi-tag">
              {summary.total_calls > 0 ? `Latest ${latestHitPct}%` : "Standby"}
            </span>
          </div>
          <div className="cl-kpi-val">
            {summary.total_calls > 0 ? `${avgHitPct}%` : "–"}
          </div>
          <div className="cl-segbar" aria-hidden="true">
            {Array.from({ length: 16 }, (_, i) => (
              <span
                key={i}
                className={`cl-segbar-cell${summary.total_calls > 0 && i < litSegments ? ` ${segClass}` : ""}`}
              />
            ))}
          </div>
          <div className="cl-kpi-sub">
            Across <b>{summary.total_calls}</b> recorded API {summary.total_calls === 1 ? "call" : "calls"}
          </div>
        </article>

        <article className="cl-kpi is-cache">
          <div className="cl-kpi-head">
            <span className="cl-kpi-label">Cached vs Written</span>
            <span className="cl-kpi-tag">{totalRW > 0 ? `${Math.round(readSharePct)}% read` : "0 tok"}</span>
          </div>
          <div className="cl-kpi-val is-compact">
            <span className="cl-val-cache">{fmtTok(summary.total_cache_read)} read</span>
            <span className="cl-val-sep">·</span>
            <span>{fmtTok(summary.total_cache_write)} write</span>
          </div>
          <div className="cl-dualbar" aria-hidden="true">
            {readSharePct > 0 && <span className="cl-dualbar-read" style={{ width: `${readSharePct}%` }} />}
            {writeSharePct > 0 && <span className="cl-dualbar-write" style={{ width: `${writeSharePct}%` }} />}
          </div>
          <div className="cl-kpi-sub">{reuseRatio}</div>
        </article>

        <article className={`cl-kpi ${totalDisruptions > 0 ? "is-warn" : "is-good"}`}>
          <div className="cl-kpi-head">
            <span className="cl-kpi-label">Cache Busts &amp; Horizons</span>
            <span className="cl-kpi-tag">
              {totalDisruptions > 0 ? `${summary.bust_count} bust${summary.bust_count === 1 ? "" : "s"}` : "Clean"}
            </span>
          </div>
          <div className="cl-kpi-val">{totalDisruptions}</div>
          <div className="cl-kpi-sub">
            <b>{summary.bust_count}</b> busts · <b>{summary.ttl_expiry_count}</b> TTL ·{" "}
            <b>{summary.edit_horizon_count}</b> edit horizons
          </div>
        </article>

        <article className={`cl-kpi ${netSavedUsd >= 0 ? "is-good" : "is-warn"}`}>
          <div className="cl-kpi-head">
            <span className="cl-kpi-label">Cache Economics</span>
            <span className="cl-kpi-tag">1.25× W / 0.10× R</span>
          </div>
          <div className="cl-kpi-val is-compact">
            <span className="cl-val-good">Saved {fmtUsd(summary.estimated_saved_usd, true)}</span>
            <span className="cl-val-sep">·</span>
            <span className={summary.estimated_bust_cost_usd > 0 ? "cl-val-warn" : undefined}>
              Bust {fmtUsd(summary.estimated_bust_cost_usd, true)}
            </span>
          </div>
          <div className="cl-kpi-sub">
            Net cache benefit{" "}
            <b>
              {netSavedUsd >= 0 ? "+" : "-"}
              {fmtUsdPrecise(Math.abs(netSavedUsd))}
            </b>
          </div>
        </article>
      </div>

      {/* ---- 2. Prefix Breakpoint Strata Map ---- */}
      <section className="cl-card" aria-label="Prefix Breakpoint Strata Map">
        <header className="cl-card-hd">
          <div className="cl-card-hd-left">
            <h3 className="cl-card-title">Prefix Breakpoint Strata Map</h3>
            <span className="cl-pill">{doc.breakpoints.length} layers</span>
          </div>
          <div className="cl-card-hd-right">
            <span>Prefix {fmtTok(prefixTokens)}</span>
            <span>·</span>
            <span>Mutable {fmtTok(mutableTokens)}</span>
          </div>
        </header>

        <div className="cl-strata-body">
          {doc.breakpoints.length > 0 ? (
            <>
              <div className="cl-strata-bar" role="list" aria-label="Prefix layer proportions">
                {doc.breakpoints.map((bp, idx) => {
                  const isActive = activeLayerId === bp.id;
                  const isDim = activeLayerId != null && !isActive;
                  const statusClass =
                    bp.status === "invalidated"
                      ? " is-invalidated"
                      : bp.status === "volatile"
                        ? " is-volatile"
                        : "";
                  const estClass = bp.source === "estimated" ? " is-estimated" : "";
                  return (
                    <button
                      key={bp.id}
                      type="button"
                      role="listitem"
                      className={`cl-strata-seg cl-layer-${idx % 7}${estClass}${statusClass}${isActive ? " is-active" : ""}${isDim ? " is-dim" : ""}`}
                      style={{ flexGrow: Math.max(bp.tokens, 1), flexBasis: 0 }}
                      title={`${bp.label}: ${bp.tokens.toLocaleString()} tokens (${bp.share_pct.toFixed(1)}%) · ${bp.status}${bp.mutable ? " · mutable" : ""}`}
                      onMouseEnter={() => setHoveredLayerId(bp.id)}
                      onMouseLeave={() => setHoveredLayerId(null)}
                      onClick={() => setSelectedLayerId((cur) => (cur === bp.id ? null : bp.id))}
                    >
                      {bp.share_pct >= 11 && (
                        <span className="cl-strata-seg-label">
                          {bp.label} · {fmtTok(bp.tokens)}
                        </span>
                      )}
                    </button>
                  );
                })}
              </div>

              <div className="cl-strata-legend">
                {doc.breakpoints.map((bp, idx) => {
                  const isActive = activeLayerId === bp.id;
                  const isDim = activeLayerId != null && !isActive;
                  const statusClass =
                    bp.status === "cached"
                      ? "is-cached"
                      : bp.status === "invalidated"
                        ? "is-invalidated"
                        : bp.status === "volatile"
                          ? "is-volatile"
                          : "";
                  const statusLabel =
                    bp.status === "cached"
                      ? "Cached"
                      : bp.status === "invalidated"
                        ? "Invalidated"
                        : bp.status === "volatile"
                          ? "Volatile"
                          : bp.status === "uncached"
                            ? "Uncached"
                            : "Unmeasured";
                  return (
                    <button
                      key={bp.id}
                      type="button"
                      className={`cl-layer-chip${statusClass ? ` ${statusClass}` : ""}${isActive ? " is-active" : ""}${isDim ? " is-dim" : ""}`}
                      aria-pressed={selectedLayerId === bp.id}
                      onMouseEnter={() => setHoveredLayerId(bp.id)}
                      onMouseLeave={() => setHoveredLayerId(null)}
                      onClick={() => setSelectedLayerId((cur) => (cur === bp.id ? null : bp.id))}
                    >
                      <div className="cl-layer-chip-top">
                        <span className="cl-layer-chip-name">
                          <i
                            className={`cl-sw cl-layer-${idx % 7}${bp.source === "estimated" ? " is-estimated" : ""}`}
                            aria-hidden="true"
                          />
                          {bp.label}
                        </span>
                        <span className="cl-layer-chip-pct">{bp.share_pct.toFixed(1)}%</span>
                      </div>
                      <div className="cl-layer-chip-nums">
                        <span>
                          {bp.source === "estimated" ? "≈" : ""}
                          {fmtTok(bp.tokens)} tok
                        </span>
                        <div className="cl-layer-chip-tags">
                          <span className={`cl-status-tag ${statusClass}`}>
                            <i className="cl-status-dot" aria-hidden="true" />
                            {statusLabel}
                          </span>
                          {bp.mutable && (
                            <span className="cl-status-tag is-mutable">
                              <i className="cl-status-dot" aria-hidden="true" />
                              Mutable
                            </span>
                          )}
                        </div>
                      </div>
                    </button>
                  );
                })}
              </div>

              {selectedLayer && (
                <div className="cl-strata-banner">
                  <span className="cl-strata-banner-copy">
                    <i
                      className={`cl-sw cl-layer-${Math.max(0, doc.breakpoints.findIndex((b) => b.id === selectedLayer.id)) % 7}${selectedLayer.source === "estimated" ? " is-estimated" : ""}`}
                      aria-hidden="true"
                    />
                    <span>
                      <b>{selectedLayer.label}</b> · {selectedLayer.tokens.toLocaleString()} tok (
                      {selectedLayer.share_pct.toFixed(1)}%) ·{" "}
                      {selectedLayer.source === "measured" ? "Measured by agent" : "Estimated by Partita"} ·{" "}
                      {selectedLayer.mutable
                        ? "Manipulable by Partita / agent-patcher (editing shifts downstream prefix cache)."
                        : "Fixed or per-turn layer."}
                    </span>
                  </span>
                  {selectedLayer.mutable && selectedLayer.tokens > 0 && (
                    <button
                      type="button"
                      className="cl-btn is-primary"
                      onClick={() => handleSimulateLayerTrim(selectedLayer)}
                    >
                      Simulate trimming -{fmtTok(selectedLayer.tokens)}
                    </button>
                  )}
                </div>
              )}
            </>
          ) : (
            <p className="cl-empty">
              Prefix breakpoint layers populate after the first context snapshot is reported.
            </p>
          )}
        </div>
      </section>

      {/* ---- 3. Live Cache Manipulation Timeline (2-Column) ---- */}
      <div className="cl-timeline-grid">
        <section className="cl-card" aria-label="Live Cache Manipulation Timeline">
          <header className="cl-card-hd">
            <div className="cl-card-hd-left">
              <h3 className="cl-card-title">Live Cache Manipulation Timeline</h3>
              <span className="cl-pill">{filteredEvents.length} calls</span>
            </div>
            <div className="cl-filter-group" role="group" aria-label="Filter cache timeline events">
              <button
                type="button"
                className="cl-filter-btn"
                aria-pressed={filter === "all"}
                onClick={() => setFilter("all")}
              >
                All ({doc.events.length})
              </button>
              <button
                type="button"
                className="cl-filter-btn"
                aria-pressed={filter === "disruptions"}
                onClick={() => setFilter("disruptions")}
              >
                Busts &amp; Edits ({disruptionCount})
              </button>
              <button
                type="button"
                className="cl-filter-btn"
                aria-pressed={filter === "hits"}
                onClick={() => setFilter("hits")}
              >
                Hits ({hitCount})
              </button>
            </div>
          </header>

          {filteredEvents.length > 0 ? (
            <>
              <div className="cl-ev-head" aria-hidden="true">
                <span>Turn</span>
                <span>Event</span>
                <span>Detail</span>
                <span className="cl-r">Δ Cached</span>
                <span className="cl-r">Hit %</span>
                <span className="cl-r cl-col-ver">Ver</span>
              </div>
              <div className="cl-ev-scroll" role="list">
                {filteredEvents.map((ev) => {
                  const meta = eventBadgeMeta(ev.kind);
                  const isBust = isDisruptionKind(ev.kind);
                  const isSel = activeEvent?.seq === ev.seq;
                  const deltaCls =
                    ev.delta_cached > 0
                      ? "is-pos"
                      : ev.delta_cached < -25_000
                        ? "is-severe"
                        : ev.delta_cached < 0
                          ? "is-neg"
                          : "";
                  const hitPct = Math.round(ev.hit_ratio * 100);
                  const hitCls = hitPct >= 70 ? "is-high" : hitPct >= 40 ? "is-mid" : "is-low";
                  return (
                    <button
                      key={`${ev.seq}-${ev.turn}`}
                      type="button"
                      role="listitem"
                      className={`cl-ev-row${isBust ? " is-bust" : ""}`}
                      aria-pressed={isSel}
                      onClick={() => setSelectedSeq(ev.seq)}
                    >
                      <span className="cl-turn-tag">T{pad2(ev.turn)}</span>
                      <span className={`cl-ev-badge tone-${meta.tone}`}>{meta.label}</span>
                      <span className="cl-ev-copy">
                        <span className="cl-ev-label">{ev.label}</span>
                        <span className="cl-ev-sub">{ev.detail}</span>
                      </span>
                      <span className={`cl-ev-delta ${deltaCls}`}>{fmtSignedTok(ev.delta_cached)}</span>
                      <span className={`cl-ev-hit ${hitCls}`}>{hitPct}%</span>
                      <span className="cl-col-ver">
                        {ev.version != null && <span className="cl-ver-pill">v{ev.version}</span>}
                      </span>
                    </button>
                  );
                })}
              </div>
            </>
          ) : (
            <p className="cl-empty">
              {doc.events.length === 0
                ? "No API cache calls recorded yet for this session."
                : "No events match the active timeline filter."}
            </p>
          )}
        </section>

        {/* Sticky Event Detail Inspector Bezel */}
        <aside className="ci-bezel" aria-label="Cache event detail inspector">
          <div className="ci-bezel-top">
            <span
              className={`ci-bezel-tag${activeEvent && isDisruptionKind(activeEvent.kind) ? " attn" : ""}`}
            >
              {activeEvent
                ? `T${pad2(activeEvent.turn)} · ${eventBadgeMeta(activeEvent.kind).label}`
                : "EVENT INSPECTOR"}
            </span>
            {filteredEvents.length > 0 && activeEventIdx >= 0 && (
              <div className="ci-bezel-nav">
                <small>
                  {activeEventIdx + 1} / {filteredEvents.length}
                </small>
                <button
                  type="button"
                  aria-label="Previous cache event"
                  disabled={activeEventIdx <= 0}
                  onClick={() => setSelectedSeq(filteredEvents[activeEventIdx - 1].seq)}
                >
                  ‹
                </button>
                <button
                  type="button"
                  aria-label="Next cache event"
                  disabled={activeEventIdx >= filteredEvents.length - 1}
                  onClick={() => setSelectedSeq(filteredEvents[activeEventIdx + 1].seq)}
                >
                  ›
                </button>
              </div>
            )}
          </div>

          {activeEvent ? (
            <>
              <div className="ci-bezel-body">
                <div className="ci-bezel-head">
                  <h3>{activeEvent.label}</h3>
                  <p>
                    Turn {activeEvent.turn}
                    {fmtOffsetMs(activeEvent.ts_ms) ? ` · ${fmtOffsetMs(activeEvent.ts_ms)}` : ""}
                    {activeEvent.version != null ? ` · Context v${activeEvent.version}` : ""}
                  </p>
                </div>

                {/* Before -> After Cache Impact Breakdown */}
                {(() => {
                  const beforeCached = Math.max(0, activeEvent.cache_read - activeEvent.delta_cached);
                  const afterCached = activeEvent.cache_read;
                  const denom = Math.max(
                    1,
                    activeEvent.cache_read + activeEvent.cache_write + activeEvent.uncached_input,
                  );
                  const readPct = (activeEvent.cache_read / denom) * 100;
                  const writePct = (activeEvent.cache_write / denom) * 100;
                  const uncachedPct = (activeEvent.uncached_input / denom) * 100;
                  const isBust = isDisruptionKind(activeEvent.kind);
                  const deltaTone =
                    activeEvent.delta_cached > 0
                      ? "is-pos"
                      : activeEvent.delta_cached < -25_000
                        ? "is-severe"
                        : activeEvent.delta_cached < 0
                          ? "is-neg"
                          : "";
                  return (
                    <dl className={`ci-bridge${isBust ? " is-reported" : ""}`}>
                      <div className="ci-bridge-col">
                        <dt className="ci-bridge-lbl">Before cached</dt>
                        <dd className="ci-bridge-val">{fmtTok(beforeCached)}</dd>
                        <small className="ci-bridge-src">Prior call read</small>
                      </div>
                      <div className="ci-bridge-arrow" aria-hidden="true">
                        <span>→</span>
                      </div>
                      <div className="ci-bridge-col after">
                        <dt className="ci-bridge-lbl">After cached</dt>
                        <dd className="ci-bridge-val">{fmtTok(afterCached)}</dd>
                        <small className="ci-bridge-src">
                          {Math.round(activeEvent.hit_ratio * 100)}% hit ratio
                        </small>
                      </div>
                      <div className="ci-bridge-net">
                        <div className="ci-bridge-net-row">
                          <span>Signed cache delta</span>
                          <span className={`cl-delta-pill ${deltaTone}`}>
                            {fmtSignedTok(activeEvent.delta_cached)} tok
                          </span>
                        </div>
                        <div className="cl-comp-bar" aria-label="Token cache composition">
                          {readPct > 0 && <span className="cl-comp-read" style={{ width: `${readPct}%` }} />}
                          {writePct > 0 && <span className="cl-comp-write" style={{ width: `${writePct}%` }} />}
                          {uncachedPct > 0 && (
                            <span className="cl-comp-uncached" style={{ width: `${uncachedPct}%` }} />
                          )}
                        </div>
                        <div className="cl-comp-legend">
                          <span>
                            <i className="cl-comp-pip is-read" aria-hidden="true" />
                            Read {fmtTok(activeEvent.cache_read)}
                          </span>
                          <span>
                            <i className="cl-comp-pip is-write" aria-hidden="true" />
                            Write {fmtTok(activeEvent.cache_write)}
                          </span>
                          <span>
                            <i className="cl-comp-pip is-uncached" aria-hidden="true" />
                            Uncached {fmtTok(activeEvent.uncached_input)}
                          </span>
                        </div>
                      </div>
                    </dl>
                  );
                })()}

                <dl className="ci-metrics">
                  <div className="ci-mcell accent">
                    <dt>Cached read</dt>
                    <dd>{activeEvent.cache_read.toLocaleString()}</dd>
                  </div>
                  <div className={`ci-mcell${activeEvent.cache_write > 0 ? " attn" : ""}`}>
                    <dt>Re-written</dt>
                    <dd>{activeEvent.cache_write.toLocaleString()}</dd>
                  </div>
                  <div className="ci-mcell">
                    <dt>Uncached</dt>
                    <dd>{activeEvent.uncached_input.toLocaleString()}</dd>
                  </div>
                </dl>

                <dl className="ci-metrics">
                  <div className="ci-mcell">
                    <dt>Total context</dt>
                    <dd>{activeEvent.total_tokens.toLocaleString()}</dd>
                  </div>
                  <div className="ci-mcell">
                    <dt>Hit ratio</dt>
                    <dd>{Math.round(activeEvent.hit_ratio * 100)}%</dd>
                  </div>
                  <div className={`ci-mcell${activeEvent.bust_cost_usd ? " attn" : ""}`}>
                    <dt>Est. bust cost</dt>
                    <dd>
                      {activeEvent.bust_cost_usd != null && activeEvent.bust_cost_usd > 0
                        ? fmtUsdPrecise(activeEvent.bust_cost_usd)
                        : "$0.00"}
                    </dd>
                  </div>
                </dl>

                <div>
                  <div className="ci-sec-label">
                    <h3>Shifted prefix layers</h3>
                    <span>{activeEvent.shifted_layers.length}</span>
                  </div>
                  {activeEvent.shifted_layers.length > 0 ? (
                    <div className="cl-shifted-list">
                      {activeEvent.shifted_layers.map((layer) => (
                        <span key={layer} className="cl-shifted-chip">
                          {humanLayerName(layer)}
                        </span>
                      ))}
                    </div>
                  ) : (
                    <p className="ci-sub">No prefix layers shifted on this call.</p>
                  )}
                </div>

                <div>
                  <div className="ci-sec-label">
                    <h3>Root-cause breakdown</h3>
                  </div>
                  <p className="cl-reason-box">
                    <strong>{activeEvent.detail}</strong>
                    <br />
                    {rootCauseNote(activeEvent)}
                  </p>
                </div>
              </div>

              <div className="ci-bezel-foot">
                <span className="ci-bezel-seq">Call seq #{activeEvent.seq}</span>
                {activeEvent.version != null ? (
                  <span className="cl-ver-pill">v{activeEvent.version}</span>
                ) : (
                  <span className="ci-bezel-seq">{agent}</span>
                )}
              </div>
            </>
          ) : (
            <div className="ci-bezel-body">
              <p className="ci-empty">Select any call in the timeline to inspect its cache impact.</p>
            </div>
          )}
        </aside>
      </div>

      {/* ---- 4. Interactive Cache Manipulation Simulator ---- */}
      <section
        ref={simSectionRef}
        data-cache-sim=""
        className="cl-card is-accent-top"
        aria-label="Cache Manipulation Simulator"
      >
        <header className="cl-card-hd">
          <div className="cl-card-hd-left">
            <h3 className="cl-card-title">Cache Manipulation Simulator</h3>
            <span className="cl-pill is-horizon">{simDoc.label}</span>
          </div>
          <div className="cl-card-hd-right">
            <span>
              {simUsingReferencePrefix
                ? `Reference prefix ${fmtTok(simBasePrefix)}`
                : `Live prefix ${fmtTok(simBasePrefix)}`}
            </span>
            <span>→</span>
            <span>New {fmtTok(simDoc.new_prefix_tokens)}</span>
          </div>
        </header>

        <div className="cl-sim-body">
          <div className="cl-sim-controls">
            <div className="cl-sim-presets" role="group" aria-label="Simulation presets">
              {SIM_PRESETS.map((preset) => {
                const isSelected = simDelta === preset.delta;
                return (
                  <button
                    key={preset.id}
                    type="button"
                    className={`cl-preset-chip${preset.delta > 0 ? " is-add" : ""}`}
                    aria-pressed={isSelected}
                    onClick={() => handleSelectPreset(preset)}
                  >
                    <span>{preset.label}</span>
                    <code>{preset.shortDelta}</code>
                  </button>
                );
              })}
            </div>

            <div className="cl-sim-horizon-wrap">
              <span className="cl-sim-horizon-label">Turns ahead</span>
              <div className="cl-filter-group" role="group" aria-label="Simulation horizon turns">
                {HORIZON_OPTIONS.map((t) => (
                  <button
                    key={t}
                    type="button"
                    className="cl-filter-btn"
                    aria-pressed={turnsAhead === t}
                    onClick={() => setTurnsAhead(t)}
                  >
                    {t} turns
                  </button>
                ))}
              </div>
            </div>
          </div>

          {/* Smooth Tactile Range Slider */}
          {(() => {
            const rangeSpan = SIM_MAX_DELTA - SIM_MIN_DELTA;
            const rangePct = ((simDelta - SIM_MIN_DELTA) / rangeSpan) * 100;
            const zeroPct = ((0 - SIM_MIN_DELTA) / rangeSpan) * 100;
            const sliderStyle = {
              "--cl-p": `${rangePct.toFixed(2)}%`,
              "--cl-z": `${zeroPct.toFixed(2)}%`,
            } as CSSProperties;
            const tickPct = (v: number) => `${(((v - SIM_MIN_DELTA) / rangeSpan) * 100).toFixed(2)}%`;
            return (
              <div className="cl-slider-panel">
                <div className="cl-slider-top">
                  <span
                    className={`cl-slider-readout ${
                      simDelta < 0 ? "is-save" : simDelta > 0 ? "is-cost" : "is-zero"
                    }`}
                  >
                    {fmtSignedTok(simDelta)} tokens
                  </span>
                  <span className="cl-slider-meta">
                    Prefix <b>{fmtTok(simDoc.current_prefix_tokens)}</b> →{" "}
                    <b>{fmtTok(simDoc.new_prefix_tokens)}</b>
                    {simDelta !== 0 ? " · triggers 1-turn cache re-write" : " · cache stays warm"}
                  </span>
                </div>
                <div className="cl-range-wrap">
                  <i className="cl-range-zero" style={{ left: `${zeroPct.toFixed(2)}%` }} aria-hidden="true" />
                  <input
                    type="range"
                    className={`cl-range${simDelta > 0 ? " is-cost" : ""}`}
                    style={sliderStyle}
                    aria-label="Prefix token delta"
                    min={SIM_MIN_DELTA}
                    max={SIM_MAX_DELTA}
                    step={1000}
                    value={simDelta}
                    onChange={(e) => {
                      const next = Number(e.target.value);
                      setSimDelta(next);
                      setSimLabel(
                        next === 0
                          ? "No prefix change"
                          : next < 0
                            ? `Custom trim (${fmtSignedTok(next)})`
                            : `Custom growth (${fmtSignedTok(next)})`,
                      );
                    }}
                  />
                </div>
                <div className="cl-slider-ticks" aria-hidden="true">
                  <span className="cl-slider-tick is-start">-250k</span>
                  <span className="cl-slider-tick" style={{ left: tickPct(-150_000) }}>-150k</span>
                  <span className="cl-slider-tick" style={{ left: tickPct(-50_000) }}>-50k</span>
                  <span className="cl-slider-tick is-zero" style={{ left: tickPct(0) }}>0</span>
                  <span className="cl-slider-tick is-end">+50k</span>
                </div>
              </div>
            );
          })()}

          {/* 3 Crisp Simulator Callout Stats */}
          <div className="cl-sim-stats">
            <div className={`cl-sim-stat${simDoc.one_turn_bust_cost_usd > 0 ? " is-warn" : ""}`}>
              <span className="cl-sim-stat-lbl">Turn 1 Bust Cost</span>
              <span className="cl-sim-stat-val">
                {simDoc.one_turn_bust_cost_usd > 0
                  ? `+${fmtUsdPrecise(simDoc.one_turn_bust_cost_usd)}`
                  : fmtUsdPrecise(simDoc.one_turn_bust_cost_usd)}
              </span>
              <span className="cl-sim-stat-sub">
                {simDoc.delta_prefix_tokens !== 0
                  ? `1.25× write for ${fmtTok(simDoc.new_prefix_tokens)} tok vs warm read`
                  : "Zero write penalty when prefix is unchanged"}
              </span>
            </div>

            <div
              className={`cl-sim-stat${
                simDoc.per_turn_steady_savings_usd > 0
                  ? " is-good"
                  : simDoc.per_turn_steady_savings_usd < 0
                    ? " is-warn"
                    : ""
              }`}
            >
              <span className="cl-sim-stat-lbl">Steady Savings / Turn</span>
              <span className="cl-sim-stat-val">
                {simDoc.per_turn_steady_savings_usd > 0
                  ? `+${fmtUsdPrecise(simDoc.per_turn_steady_savings_usd)}`
                  : simDoc.per_turn_steady_savings_usd < 0
                    ? `-${fmtUsdPrecise(Math.abs(simDoc.per_turn_steady_savings_usd))}`
                    : "$0.00"}
              </span>
              <span className="cl-sim-stat-sub">
                {simDoc.per_turn_steady_savings_usd >= 0
                  ? "Saved on every warm turn (T2 onward)"
                  : "Extra recurring cache-read cost per turn"}
              </span>
            </div>

            <div
              className={`cl-sim-stat${
                simDoc.net_savings_over_horizon_usd > 0
                  ? " is-good"
                  : simDoc.break_even_turns != null
                    ? " is-horizon"
                    : simDoc.delta_prefix_tokens > 0
                      ? " is-warn"
                      : ""
              }`}
            >
              <span className="cl-sim-stat-lbl">Break-Even Turn</span>
              <span className="cl-sim-stat-val">{breakEvenHeadline}</span>
              <span className="cl-sim-stat-sub">{breakEvenSub}</span>
            </div>
          </div>

          {/* Live 60fps Dual-Curve SVG Cumulative Cost & Break-Even Chart */}
          <SimChart sim={simDoc} />
        </div>
      </section>
    </div>
  );
}
