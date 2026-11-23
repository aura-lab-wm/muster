// Pure client-side cache analysis and simulation model for the Cache Manipulation Inspector.
// Mirrors the server's cache analyzer and Anthropic 1.25x write / 0.10x read break-even economics
// so the Cache Lab renders immediately from ContextView and updates at 60fps on slider drags.
import type {
  CacheEventKind,
  CacheInspectorDoc,
  CacheLayerBreakpoint,
  CacheSimDoc,
  CacheSimTurn,
  CacheSummary,
  CacheTimelineEvent,
  ContextPoint,
  ContextVersionMark,
  ContextView,
} from "../../api/types";

/** Anthropic standard prompt-cache pricing multipliers relative to base input token price. */
export const CACHE_WRITE_MULTIPLIER = 1.25;
export const CACHE_READ_MULTIPLIER = 0.10;
/** Standard Anthropic ephemeral prompt-cache TTL (5 minutes). */
export const CACHE_TTL_SECONDS = 300;
/** Default base input token price ($/1M tokens, Claude Sonnet tier) when route pricing is unknown. */
export const DEFAULT_INPUT_PRICE_PER_M = 3.0;

/**
 * Heuristic USD / 1M base input token price by model identifier, mirroring `aura-core` / `aura-server`.
 * Falls back to `DEFAULT_INPUT_PRICE_PER_M` ($3.0/1M) when the model is unknown or omitted.
 */
export function inferInputPricePerM(model?: string | null): number {
  const m = (model ?? "").trim().toLowerCase();
  if (!m) return DEFAULT_INPUT_PRICE_PER_M;
  if (m.includes("opus")) return 15.0;
  if (m.includes("haiku")) return 0.8;
  if (m.includes("sonnet")) return 3.0;
  if (m.includes("gpt-4o-mini")) return 0.15;
  if (m.includes("gpt-4o") || m.includes("gpt-5") || /\bo[13]\b/.test(m) || m.includes("codex")) return 2.5;
  if (m.includes("flash")) return 0.15;
  if (m.includes("gemini")) return 1.25;
  if (m.includes("qwen")) return 0.4;
  return DEFAULT_INPUT_PRICE_PER_M;
}

export type CacheBadgeTone = "ok" | "warn" | "bad" | "accent" | "muted";
export interface CacheBadgeMeta {
  label: string;
  tone: CacheBadgeTone;
}

const EVENT_BADGE_META: Record<CacheEventKind, CacheBadgeMeta> = {
  cache_hit: { label: "Cache hit", tone: "ok" },
  cache_warm: { label: "Cache warm", tone: "muted" },
  prefix_bust: { label: "Prefix bust", tone: "bad" },
  ttl_expired: { label: "TTL expired", tone: "warn" },
  mcp_toggle: { label: "MCP toggle", tone: "accent" },
  prompt_patch: { label: "Prompt patch", tone: "accent" },
  compaction_trim: { label: "Compaction trim", tone: "warn" },
};

/** Display label and semantic tone for every CacheEventKind variant. */
export function eventBadgeMeta(kind: CacheEventKind): CacheBadgeMeta {
  return EVENT_BADGE_META[kind];
}

const PREFIX_ORDER = [
  "system_prompt",
  "system_tools",
  "mcp_tools",
  "mcp_instructions",
  "custom_agents",
  "memory_files",
  "skills",
  "slash_commands",
];

const MUTABLE_LAYER_IDS = new Set([
  "system_prompt",
  "mcp_tools",
  "mcp_instructions",
  "skills",
  "slash_commands",
  "memory_files",
  "custom_agents",
]);

const TURN_LAYER_IDS = new Set([
  "messages",
  "conversation",
  "turns",
  "turn",
  "chat",
  "history",
  "user_messages",
  "assistant_messages",
]);

function isTurnLayerId(id: string): boolean {
  const lower = id.toLowerCase();
  return TURN_LAYER_IDS.has(lower) || lower.startsWith("messages") || lower.startsWith("turn_") || lower.startsWith("turn-");
}

/** Sum of non-turn breakpoint layers, falling back to `total_tokens` of the latest recorded call. */
export function prefixTokensOf(doc: CacheInspectorDoc): number {
  const prefixSum = doc.breakpoints
    .filter((bp) => !isTurnLayerId(bp.id) && bp.tokens > 0)
    .reduce((sum, bp) => sum + bp.tokens, 0);
  if (prefixSum > 0) return prefixSum;
  const latest = doc.events.at(-1);
  return latest ? Math.max(0, latest.total_tokens) : 0;
}

function roundUsd(value: number): number {
  const rounded = Math.round(value * 1_000_000) / 1_000_000;
  return Object.is(rounded, -0) ? 0 : rounded;
}

function roundRatio(value: number): number {
  if (!Number.isFinite(value) || value <= 0) return 0;
  if (value >= 1) return 1;
  return Math.round(value * 10_000) / 10_000;
}

function sanitizePrice(inputPricePerM?: number): number {
  return inputPricePerM != null && Number.isFinite(inputPricePerM) && inputPricePerM > 0
    ? inputPricePerM
    : DEFAULT_INPUT_PRICE_PER_M;
}

function normalizeTsMs(raw: number): number | null {
  if (!Number.isFinite(raw)) return null;
  if (raw >= 1_000_000_000 && raw < 10_000_000_000) return Math.round(raw * 1000);
  return Math.round(raw);
}

function formatSeconds(ms: number): string {
  const secs = Math.round(ms / 1000);
  if (secs < 60) return `${secs}s`;
  const mins = Math.floor(secs / 60);
  const rem = secs % 60;
  return rem === 0 ? `${mins}m` : `${mins}m ${rem}s`;
}

function classifyVersionMark(ver: ContextVersionMark): { kind: "mcp_toggle" | "prompt_patch"; shifted: string[] } {
  const text = `${ver.summary} ${ver.applied_via}`.toLowerCase();
  const hasMcp = /\bmcp\b/.test(text);
  const hasPrompt = /\b(prompt|patch|system|instruction|skill|agent|memory)\b/.test(text);
  if (hasMcp && !hasPrompt) {
    return { kind: "mcp_toggle", shifted: ["mcp_tools", "mcp_instructions"] };
  }
  if (hasPrompt && hasMcp) {
    return { kind: "prompt_patch", shifted: ["system_prompt", "mcp_tools"] };
  }
  if (/\bskill/.test(text)) {
    return { kind: "prompt_patch", shifted: ["skills"] };
  }
  return { kind: "prompt_patch", shifted: ["system_prompt"] };
}

function versionBetween(
  versions: readonly ContextVersionMark[],
  prevSeq: number,
  curSeq: number,
): ContextVersionMark | null {
  let match: ContextVersionMark | null = null;
  for (const v of versions) {
    if (v.reason === "start") continue;
    if (v.at_point >= prevSeq && v.at_point < curSeq) {
      if (!match || v.n >= match.n) match = v;
    }
  }
  return match;
}

function isInvalidatingKind(kind: CacheEventKind): boolean {
  return (
    kind === "prefix_bust" ||
    kind === "ttl_expired" ||
    kind === "mcp_toggle" ||
    kind === "prompt_patch" ||
    kind === "compaction_trim"
  );
}

function buildBreakpoints(
  view: ContextView,
  events: readonly CacheTimelineEvent[],
): CacheLayerBreakpoint[] {
  const latest = view.latest;
  if (!latest || !latest.categories.length) return [];

  const used = latest.categories.filter((c) => c.kind === "used" && c.tokens > 0);
  if (!used.length) return [];

  const orderOf = (id: string): number => {
    if (isTurnLayerId(id)) return 1000;
    const idx = PREFIX_ORDER.indexOf(id);
    return idx >= 0 ? idx : 500;
  };

  const sorted = [...used].sort((a, b) => orderOf(a.id) - orderOf(b.id));
  const sumTokens = sorted.reduce((acc, c) => acc + c.tokens, 0);
  const denom = Math.max(sumTokens, latest.total > 0 ? latest.total : 0);

  const source: "measured" | "estimated" =
    view.origins?.categories === "agent" || (!view.origins?.categories && view.origin === "agent")
      ? "measured"
      : "estimated";

  const lastEvent = events.at(-1) ?? null;
  const anyCacheMeasured = view.series.some((p) => p.cache_read != null);
  const shiftedSet = new Set(lastEvent?.shifted_layers ?? []);

  let cascaded = false;
  let runningPrefix = 0;

  return sorted.map((cat): CacheLayerBreakpoint => {
    const share_pct = denom > 0 ? Math.round((cat.tokens / denom) * 1000) / 10 : 0;
    const mutable = MUTABLE_LAYER_IDS.has(cat.id);

    if (isTurnLayerId(cat.id)) {
      return {
        id: cat.id,
        label: cat.name,
        tokens: cat.tokens,
        share_pct,
        mutable: false,
        status: "volatile",
        source,
      };
    }

    let status: CacheLayerBreakpoint["status"];
    if (!lastEvent || !anyCacheMeasured) {
      status = "unmeasured";
    } else if (lastEvent.kind === "mcp_toggle" || lastEvent.kind === "prompt_patch") {
      if (shiftedSet.has(cat.id)) cascaded = true;
      status = cascaded ? "invalidated" : "cached";
    } else if (lastEvent.kind === "ttl_expired" || lastEvent.kind === "prefix_bust") {
      if (lastEvent.cache_read <= 0 || runningPrefix >= lastEvent.cache_read) {
        cascaded = true;
      }
      status = cascaded ? "invalidated" : "cached";
    } else if (lastEvent.kind === "compaction_trim") {
      status = runningPrefix < lastEvent.cache_read || lastEvent.cache_read > 0 ? "cached" : "invalidated";
    } else if (lastEvent.kind === "cache_warm") {
      status = lastEvent.cache_read > 0 && runningPrefix < lastEvent.cache_read ? "cached" : "uncached";
    } else {
      status = lastEvent.cache_read > 0 && runningPrefix < lastEvent.cache_read ? "cached" : "uncached";
    }

    runningPrefix += cat.tokens;
    return {
      id: cat.id,
      label: cat.name,
      tokens: cat.tokens,
      share_pct,
      mutable,
      status,
      source,
    };
  });
}

/**
 * Pure client-side derivation of `CacheInspectorDoc` directly from a `ContextView`.
 * Used for instant rendering while the backend `/context/cache` request is in flight
 * as well as offline/mock sessions.
 */
export function deriveCacheDocFromView(
  sessionId: string,
  agent: string,
  model: string | null,
  view: ContextView,
  inputPricePerM?: number,
): CacheInspectorDoc {
  const resolvedModel = model ?? view.latest?.model ?? null;
  const pricePerM = sanitizePrice(inputPricePerM ?? inferInputPricePerM(resolvedModel));
  const baseRate = pricePerM / 1_000_000;
  const writeRate = CACHE_WRITE_MULTIPLIER * baseRate;
  const savePerReadRate = (1.0 - CACHE_READ_MULTIPLIER) * baseRate;
  const ttlMs = CACHE_TTL_SECONDS * 1000;

  const series: readonly ContextPoint[] = view.series ?? [];
  const versions: readonly ContextVersionMark[] = view.versions ?? [];

  const events: CacheTimelineEvent[] = [];
  let totalCacheRead = 0;
  let totalCacheWrite = 0;
  let hitRatioSum = 0;
  let bustCount = 0;
  let ttlExpiryCount = 0;
  let editHorizonCount = 0;
  let totalBustCost = 0;

  for (let i = 0; i < series.length; i++) {
    const p = series[i];
    const prev = i > 0 ? series[i - 1] : null;
    const seq = p.n ?? i + 1;
    const prevSeq = prev ? (prev.n ?? i) : 0;
    const total = Math.max(0, Math.round(p.total));
    const hasReportedCache = p.cache_read != null && Number.isFinite(p.cache_read);
    const cacheRead = hasReportedCache ? Math.max(0, Math.min(total, Math.round(p.cache_read!))) : 0;
    const prevHasCache = prev != null && prev.cache_read != null && Number.isFinite(prev.cache_read);
    const prevRead = prevHasCache ? Math.max(0, Math.round(prev!.cache_read!)) : 0;
    const prevTotal = prev ? Math.max(0, Math.round(prev.total)) : 0;
    const hitRatio = total > 0 ? roundRatio(cacheRead / total) : 0;
    const deltaCached = prev ? cacheRead - prevRead : cacheRead;
    const tsMs = normalizeTsMs(p.t);
    const prevTsMs = prev ? normalizeTsMs(prev.t) : null;
    const gapMs = tsMs != null && prevTsMs != null ? Math.max(0, tsMs - prevTsMs) : 0;

    const ver = versionBetween(versions, prevSeq, seq);

    let kind: CacheEventKind;
    let label: string;
    let detail: string;
    let version: number | null = null;
    let shiftedLayers: string[] = [];

    if (ver) {
      const classified = classifyVersionMark(ver);
      kind = classified.kind;
      shiftedLayers = classified.shifted;
      version = ver.n;
      label = kind === "mcp_toggle" ? `MCP edit (v${ver.n})` : `Prompt patch (v${ver.n})`;
      detail = ver.summary || `Context version v${ver.n} applied via ${ver.applied_via}`;
    } else if (p.trimmed || (prev != null && prevTotal > 0 && total < prevTotal * 0.65 && prevTotal - total >= 1000)) {
      kind = "compaction_trim";
      shiftedLayers = ["messages"];
      label = "Compaction trim";
      detail =
        prevTotal > total
          ? `Context trimmed by ${(prevTotal - total).toLocaleString()} tokens (${prevTotal.toLocaleString()} → ${total.toLocaleString()})`
          : "Context trimmed prior to call";
    } else if (
      prev != null &&
      gapMs > ttlMs &&
      hasReportedCache &&
      (cacheRead === 0 || hitRatio < 0.5 || (prevRead > 0 && cacheRead < prevRead * 0.6))
    ) {
      kind = "ttl_expired";
      shiftedLayers = ["system_prompt", "system_tools", "mcp_tools", "messages"];
      label = `TTL expired (${formatSeconds(gapMs)} idle)`;
      detail = `Idle gap of ${formatSeconds(gapMs)} exceeded ${CACHE_TTL_SECONDS}s cache TTL; prefix re-warmed`;
    } else if (i === 0) {
      if (hasReportedCache && hitRatio >= 0.5 && cacheRead > 0) {
        kind = "cache_hit";
        label = "Resumed cache hit";
        detail = `${Math.round(hitRatio * 100)}% of ${total.toLocaleString()} tokens served from warm cache`;
      } else {
        kind = "cache_warm";
        label = "Initial cache warm";
        detail = hasReportedCache
          ? `Cold start populating ${total.toLocaleString()} prefix tokens into cache`
          : "Cache reads not reported by agent";
      }
    } else if (!hasReportedCache) {
      kind = "cache_warm";
      label = "Cache unmeasured";
      detail = "Agent did not report per-call cache_read tokens";
    } else if (
      (prevRead > 0 && cacheRead < prevRead * 0.75) ||
      (prevRead === 0 && prevHasCache && prevTotal > 0 && cacheRead < prevTotal * 0.25)
    ) {
      kind = "prefix_bust";
      shiftedLayers = ["system_prompt", "mcp_tools"];
      label = "Prefix invalidated";
      detail =
        prevRead > 0
          ? `Cache read dropped ${prevRead.toLocaleString()} → ${cacheRead.toLocaleString()} (${Math.round(hitRatio * 100)}% hit)`
          : `Expected warm cache from prior ${prevTotal.toLocaleString()}-token call, but read ${cacheRead.toLocaleString()}`;
    } else {
      kind = "cache_hit";
      label = "Cache hit";
      detail = `${cacheRead.toLocaleString()} of ${total.toLocaleString()} tokens read from cache (${Math.round(hitRatio * 100)}%)`;
    }

    const nonCached = Math.max(0, total - cacheRead);
    const cacheWrite = kind === "cache_hit" ? 0 : nonCached;
    const uncachedInput = kind === "cache_hit" ? nonCached : 0;
    const bustCostUsd =
      isInvalidatingKind(kind) && cacheWrite > 0 ? roundUsd(cacheWrite * writeRate) : null;

    if (kind === "prefix_bust") bustCount += 1;
    if (kind === "ttl_expired") ttlExpiryCount += 1;
    if (kind === "mcp_toggle" || kind === "prompt_patch") editHorizonCount += 1;

    totalCacheRead += cacheRead;
    totalCacheWrite += cacheWrite;
    hitRatioSum += hitRatio;
    if (bustCostUsd != null) totalBustCost += bustCostUsd;

    events.push({
      seq,
      turn: p.turn,
      ts_ms: tsMs,
      kind,
      label,
      detail,
      total_tokens: total,
      cache_read: cacheRead,
      cache_write: cacheWrite,
      uncached_input: uncachedInput,
      hit_ratio: hitRatio,
      delta_cached: deltaCached,
      version,
      shifted_layers: shiftedLayers,
      bust_cost_usd: bustCostUsd,
    });
  }

  const totalCalls = events.length;
  const summary: CacheSummary = {
    total_calls: totalCalls,
    avg_hit_ratio: totalCalls > 0 ? roundRatio(hitRatioSum / totalCalls) : 0,
    latest_hit_ratio: totalCalls > 0 ? events[totalCalls - 1].hit_ratio : 0,
    total_cache_read: totalCacheRead,
    total_cache_write: totalCacheWrite,
    bust_count: bustCount,
    ttl_expiry_count: ttlExpiryCount,
    edit_horizon_count: editHorizonCount,
    estimated_saved_usd: roundUsd(totalCacheRead * savePerReadRate),
    estimated_bust_cost_usd: roundUsd(totalBustCost),
    ttl_seconds: CACHE_TTL_SECONDS,
  };

  return {
    session_id: sessionId,
    agent,
    model: model ?? view.latest?.model ?? null,
    summary,
    breakpoints: buildBreakpoints(view, events),
    events,
  };
}

/**
 * Instant client-side mirror of the Anthropic 1.25x cache write / 0.10x cache read break-even simulation.
 *
 * Baseline: keeps the existing `currentPrefixTokens` warm at 0.10x read cost on every turn `1..turnsAhead`.
 * Modified: when `deltaPrefixTokens !== 0`, Turn 1 pays a full cache write (1.25x) for `newPrefixTokens`,
 * and Turns `2..turnsAhead` read `newPrefixTokens` at 0.10x.
 */
export function simulateCacheLocally(
  currentPrefixTokens: number,
  deltaPrefixTokens: number,
  turnsAhead = 10,
  inputPricePerM = DEFAULT_INPUT_PRICE_PER_M,
  label?: string,
): CacheSimDoc {
  const current = Math.max(0, Math.round(currentPrefixTokens));
  const rawNew = Math.round(current + deltaPrefixTokens);
  const newPrefix = Math.max(0, rawNew);
  const delta = newPrefix - current;
  const horizon = Math.max(1, Math.min(50, Math.round(turnsAhead)));
  const pricePerM = sanitizePrice(inputPricePerM);

  const baseRate = pricePerM / 1_000_000;
  const readRate = baseRate * CACHE_READ_MULTIPLIER;
  const writeRate = baseRate * CACHE_WRITE_MULTIPLIER;

  const baselinePerTurnRaw = current * readRate;
  const modifiedSteadyPerTurnRaw = newPrefix * readRate;
  const perTurnSteadySavingsRaw = baselinePerTurnRaw - modifiedSteadyPerTurnRaw;

  const isChanged = delta !== 0;
  const turn1ModifiedRaw = isChanged ? newPrefix * writeRate : modifiedSteadyPerTurnRaw;
  const turn1NetDeltaRaw = isChanged ? turn1ModifiedRaw - baselinePerTurnRaw : 0;
  const oneTurnBustCostRaw = isChanged ? Math.max(0, turn1NetDeltaRaw) : 0;

  let breakEvenTurns: number | null = null;
  if (delta < 0) {
    // Integer-scaled break-even matches crates/aura-core/src/cache_analysis.rs exactly.
    const writeUnits = newPrefix * 125;
    const baseReadUnits = current * 10;
    const turn1NetUnits = writeUnits - baseReadUnits;
    const savingsUnits = (current - newPrefix) * 10;
    if (turn1NetUnits <= 0) {
      breakEvenTurns = 1;
    } else {
      const extraTurns = Math.ceil(turn1NetUnits / savingsUnits);
      breakEvenTurns = 1 + extraTurns;
    }
  }

  const turns: CacheSimTurn[] = [];
  let cumulativeDeltaRaw = 0;

  for (let turn = 1; turn <= horizon; turn++) {
    const isBustTurn = isChanged && turn === 1;
    const modCostRaw = isBustTurn ? turn1ModifiedRaw : modifiedSteadyPerTurnRaw;
    cumulativeDeltaRaw += modCostRaw - baselinePerTurnRaw;

    turns.push({
      turn,
      baseline_cost_usd: roundUsd(baselinePerTurnRaw),
      modified_cost_usd: roundUsd(modCostRaw),
      cumulative_delta_usd: roundUsd(cumulativeDeltaRaw),
      cache_read: isBustTurn ? 0 : newPrefix,
      cache_write: isBustTurn ? newPrefix : 0,
    });
  }

  const resolvedLabel =
    label && label.trim().length > 0
      ? label
      : delta < 0
        ? `Trim ${Math.abs(delta).toLocaleString()} prefix tokens`
        : delta > 0
          ? `Add ${delta.toLocaleString()} prefix tokens`
          : "No prefix change";

  return {
    label: resolvedLabel,
    current_prefix_tokens: current,
    new_prefix_tokens: newPrefix,
    delta_prefix_tokens: delta,
    one_turn_bust_cost_usd: roundUsd(oneTurnBustCostRaw),
    per_turn_steady_savings_usd: roundUsd(perTurnSteadySavingsRaw),
    break_even_turns: breakEvenTurns,
    net_savings_over_horizon_usd: roundUsd(-cumulativeDeltaRaw),
    turns,
  };
}
