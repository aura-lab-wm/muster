// The context window as a core sample: what the Context window and the session's expandable context bar both draw.
// Context builds up like sediment. Bedrock: what the agent loads itself (system prompt, system tools). Deposits: what
// is loaded when the session starts (MCP tools and instructions, memory files, custom agents, skills, commands). Then
// every turn lays down its own layer (messages, tool calls, tool results), up to the high-water line where the agent
// compacts. A layer is "measured" (the agent reported it: drawn solid) or an "estimate" (aura derived it: drawn
// hatched, like a geologist's inferred contact). Pure functions over ContextModel + ContextView; no React.
import type { ContextView } from "../api/types";
import type { SessionRow } from "./store";
import { mcpKey, type ContextModel, type Origin, type Origins, type StackRow } from "./contextModel";

export type Prov = "measured" | "estimate";
export type LayerKind = "bedrock" | "deposit" | "start" | "turn" | "older";
/** A fall of the total between two turns: old tool results cleared (trim) or the agent compacted. */
export interface Fall { turn: number; drop: number; kind: "trim" | "compaction" }
export interface Layer {
  id: string;
  label: string;
  tokens: number;
  kind: LayerKind;
  prov: Prov;
  /** Turn layers: the first and last turn the layer covers (equal for one turn). */
  turns?: [number, number];
  /** An "older" layer: the fall that cut it (what is left of the turns below it). */
  fall?: Fall;
}
export interface Core {
  total: number;
  /** The window; 0 when nobody reported it. */
  max: number;
  /** Where the agent compacts; null when nobody knows. */
  threshold: number | null;
  /** Bottom to top: bedrock, deposits (or one unsplit start layer), then the turn layers, oldest first. */
  layers: Layer[];
  falls: Fall[];
  /** Tokens in measured layers (the rest are estimates). */
  measured: number;
  /** The last API call's cache read, never above the total; null when unknown. */
  cache: number | null;
  /** Mean growth of the recent turns, and how many turns that pace leaves before compaction (null: cannot say). */
  pace: number | null;
  turnsLeft: number | null;
}

const BEDROCK = new Set(["system_prompt", "system_tools"]);
const START = new Set(["in_context", "unattributed"]);
/** The origins section that owns a stack row. */
const SECTION: Record<string, string> = {
  system_prompt: "categories", system_tools: "categories", in_context: "categories", unattributed: "categories",
  mcp_tools: "mcp", mcp_instructions: "mcp", memory_files: "memory", skills: "skills", custom_agents: "agents", slash_commands: "commands",
};
/** A layer's error allowed between the agent's per-call totals and its own total before the turn layers are scaled
 *  to that total and marked as estimates. */
const SLACK = 0.1;
/** How many recent turns set the pace. */
const PACE_TURNS = 5;

/** Measured or estimate, from the section's origin (contract C2); without origins, the view's own origin decides. */
export function provOf(origin: Origin | string | undefined, viewOrigin: "agent" | "aura" | string | undefined, est = false): Prov {
  if (est) return "estimate";
  const o = origin ?? (viewOrigin === "agent" ? "agent" : "aura");
  return o === "agent" ? "measured" : "estimate";
}

/** The provenance of one stack row: its section's origin, and the row's own estimate flag. */
export function rowProv(r: Pick<StackRow, "id" | "est">, origins: Origins | undefined, viewOrigin: string | undefined): Prov {
  return provOf(origins?.[SECTION[r.id] ?? "categories"], viewOrigin, !!r.est);
}

interface TurnEnd { turn: number; end: number; low: number; trimmed: boolean }

/** Each turn's total at its end and its lowest point (a turn has a point per API call, or one), turns in order. */
function turnEnds(series: ContextView["series"]): { start: number | null; ends: TurnEnd[] } {
  let start: number | null = null;
  const by = new Map<number, TurnEnd>();
  for (const p of series) {
    if (p.turn <= 0) { start = p.total; continue; }
    const t = by.get(p.turn);
    if (!t) by.set(p.turn, { turn: p.turn, end: p.total, low: p.total, trimmed: p.trimmed });
    else { t.end = p.total; t.low = Math.min(t.low, p.total); t.trimmed ||= p.trimmed; }
  }
  return { start, ends: [...by.values()].sort((a, b) => a.turn - b.turn) };
}

/**
 * The core sample of a view. The layers add up to the total exactly: bedrock and deposits are the agent's (or aura's)
 * categories, the turn layers share what is left (the messages) in proportion to how much each turn grew the total in
 * the series. A fall between turns (a trim, a compaction) folds every older turn into one "older" layer: what is left
 * of them, the boundary marked. With no series the turns are one layer.
 */
export function coreSample(model: ContextModel, view: ContextView): Core {
  const origins = view.origins as Origins | undefined;
  const total = model.total;
  const base = model.stack.filter((r) => r.group === "base");
  const layers: Layer[] = [];
  for (const r of base) {
    const kind: LayerKind = BEDROCK.has(r.id) ? "bedrock" : START.has(r.id) ? "start" : "deposit";
    layers.push({ id: r.id, label: kind === "start" ? "Loaded at start, not split" : r.label, tokens: r.tokens, kind, prov: rowProv(r, origins, view.origin) });
  }
  // bedrock first, then deposits (the stack's own order within each)
  const rank = { bedrock: 0, start: 1, deposit: 2, turn: 3, older: 3 } as const;
  layers.sort((a, b) => rank[a.kind] - rank[b.kind]);
  const baseTokens = layers.reduce((a, l) => a + l.tokens, 0);
  const M = Math.max(0, total - baseTokens);

  const { start, ends } = turnEnds(model.series);
  const turnProv = provOf(origins?.total, view.origin);
  const falls: Fall[] = [];
  let raw: Layer[] = [];
  let prev = start ?? baseTokens;
  const floor = start ?? baseTokens;
  for (const e of ends) {
    if (e.low < prev) {
      const fall: Fall = { turn: e.turn, drop: prev - e.low, kind: e.trimmed ? "trim" : "compaction" };
      falls.push(fall);
      const first = raw.length ? raw[0].turns![0] : e.turn;
      const left = Math.max(0, e.low - floor);
      raw = first < e.turn && left > 0
        ? [{ id: `older-${e.turn}`, label: first === e.turn - 1 ? `Turn ${first}` : `Turns ${first}–${e.turn - 1}`, tokens: left, kind: "older", prov: turnProv, turns: [first, e.turn - 1], fall }]
        : [];
      raw.push({ id: `turn-${e.turn}`, label: `Turn ${e.turn}`, tokens: Math.max(0, e.end - e.low), kind: "turn", prov: turnProv, turns: [e.turn, e.turn] });
    } else {
      raw.push({ id: `turn-${e.turn}`, label: `Turn ${e.turn}`, tokens: Math.max(0, e.end - prev), kind: "turn", prov: turnProv, turns: [e.turn, e.turn] });
    }
    prev = e.end;
  }
  const sumRaw = raw.reduce((a, l) => a + l.tokens, 0);
  let turnLayers: Layer[];
  if (M <= 0) turnLayers = [];
  else if (sumRaw > 0) {
    const off = Math.abs(sumRaw - M) > M * SLACK;
    turnLayers = raw.map((l) => ({ ...l, tokens: (l.tokens * M) / sumRaw, ...(off ? { prov: "estimate" as Prov } : {}) }));
  } else {
    // no growth in the series (or no series): the turns as one layer, as the messages' own source says
    const n = Math.max(1, model.turn ?? 1, ...(view.turn_tools ?? []).map((t) => t.turn));
    const msgProv = provOf(origins?.messages ?? origins?.total, view.origin);
    turnLayers = [{ id: "turns", label: n > 1 ? `Turns 1–${n}` : "Turn 1", tokens: M, kind: "turn", prov: msgProv, turns: [1, n] }];
  }
  layers.push(...turnLayers);

  const measured = layers.reduce((a, l) => a + (l.prov === "measured" ? l.tokens : 0), 0);
  const last = model.series.length ? model.series[model.series.length - 1] : null;
  const cache = last?.cache_read != null && last.cache_read > 0 ? Math.min(last.cache_read, total) : null;
  const p = pace(turnLayers);
  const threshold = model.threshold;
  return {
    total, max: model.max, threshold, layers, falls, measured, cache, pace: p,
    turnsLeft: forecast(total, threshold, p),
  };
}

/** The mean growth of the last few single-turn layers; null with fewer than 2 of them. */
export function pace(turnLayers: Layer[]): number | null {
  const single = turnLayers.filter((l) => l.kind === "turn" && l.turns && l.turns[0] === l.turns[1]);
  if (single.length < 2) return null;
  const recent = single.slice(-PACE_TURNS);
  return recent.reduce((a, l) => a + l.tokens, 0) / recent.length;
}

/** Turns left before compaction at this pace; null without a threshold or a pace that grows. */
export function forecast(total: number, threshold: number | null, perTurn: number | null): number | null {
  if (threshold == null || perTurn == null || !(perTurn > 0)) return null;
  if (total >= threshold) return 0;
  return Math.floor((threshold - total) / perTurn);
}

// ---- the headline -------------------------------------------------------------------------------------------------

const k = (n: number): string => {
  if (n >= 1_000_000) return `${+(n / 1_000_000).toFixed(n % 1_000_000 === 0 ? 0 : 1)}M`;
  if (n >= 10_000) return `${Math.round(n / 1000)}k`;
  if (n >= 1000) return `${+(n / 1000).toFixed(1)}k`;
  return String(Math.round(n));
};

/** The ONE headline: "77k of 1M · compacts at 967k (97%) · ~40 turns left at this pace"; parts nobody can say are left out. */
export function headline(c: Pick<Core, "total" | "max" | "threshold" | "turnsLeft">): { used: string; rest: string[] } {
  const rest: string[] = [];
  rest.push(c.max > 0 ? `of ${k(c.max)}` : "in context");
  if (c.threshold != null && c.max > 0) rest.push(`compacts at ${k(c.threshold)} (${Math.round((c.threshold * 100) / c.max)}%)`);
  if (c.turnsLeft != null) rest.push(c.turnsLeft === 0 ? "at the compaction line" : `~${c.turnsLeft} turn${c.turnsLeft === 1 ? "" : "s"} left at this pace`);
  return { used: k(c.total), rest };
}

// ---- the MCP ledger: what costs tokens vs what was used ------------------------------------------------------------

export interface LedgerRow {
  name: string;
  status: string;
  tools: number;
  /** Its tool definitions' tokens (in context or deferred); 0 = not reported. */
  tokens: number;
  calls: number;
  /** Connected (or configured) but never called this session: a candidate to switch off. */
  idle: boolean;
}
export interface Ledger {
  /** Servers that are up (connected, configured, used, pending), most tokens first, then most tools. */
  rows: LedgerRow[];
  /** Servers that are not up: they load nothing. */
  down: { needsAuth: number; failed: number; disabled: number };
  called: number;
  idle: number;
  /** Tokens of the idle servers' tool definitions. */
  idleTokens: number;
}

const UP = new Set(["connected", "configured", "used", "pending"]);

/** Calls per server this session, from the tool calls (`server`, or the server's key inside an MCP tool's name). */
export function mcpCalls(view: ContextView): Map<string, number> {
  const l = view.latest;
  const out = new Map<string, number>();
  if (!l) return out;
  const byKey = new Map(l.mcp.servers.map((s) => [mcpKey(s.name), s.name]));
  for (const c of l.tool_calls) {
    const m = /^mcp__(.+?)__/.exec(c.name);
    const name = c.server ?? (m ? byKey.get(m[1]) ?? m[1] : null);
    if (name) out.set(name, (out.get(name) ?? 0) + (c.calls > 0 ? c.calls : 0));
  }
  return out;
}

export function mcpLedger(view: ContextView): Ledger {
  const servers = view.latest?.mcp.servers ?? [];
  const calls = mcpCalls(view);
  const down = { needsAuth: 0, failed: 0, disabled: 0 };
  const rows: LedgerRow[] = [];
  for (const s of servers) {
    if (s.status === "needs-auth") { down.needsAuth++; continue; }
    if (s.status === "failed") { down.failed++; continue; }
    if (s.status === "disabled") { down.disabled++; continue; }
    const n = calls.get(s.name) ?? 0;
    const tools = s.tools > 0 ? s.tools : 0, tokens = s.tokens > 0 ? s.tokens : 0;
    rows.push({ name: s.name, status: UP.has(s.status) ? s.status : "configured", tools, tokens, calls: n, idle: n === 0 && s.status !== "used" && s.status !== "pending" });
  }
  rows.sort((a, b) => b.tokens - a.tokens || b.tools - a.tools || b.calls - a.calls || a.name.localeCompare(b.name));
  const idle = rows.filter((r) => r.idle);
  return { rows, down, called: rows.filter((r) => r.calls > 0).length, idle: idle.length, idleTokens: idle.reduce((a, r) => a + r.tokens, 0) };
}

// ---- what nobody reports: ONE line ---------------------------------------------------------------------------------

const MISSING: Record<string, string> = {
  system_prompt: "system prompt", system_tools: "system tools", custom_agents: "custom agents", memory_files: "memory files",
  skills: "skills", slash_commands: "commands", messages_split: "message split", deferred: "on-demand tools",
  autocompact: "compaction limit", mcp_tools: "MCP tool tokens",
};
const NONE: Record<string, string> = {
  total: "context total", window: "window size", compaction: "compaction limit", categories: "breakdown", memory: "memory files",
  mcp: "MCP servers", skills: "skills", agents: "custom agents", commands: "commands", tools: "tool tokens", messages: "message split",
};

/** What nobody (neither the agent nor aura) can tell for this session, each once, in a stable order. */
export function notVisible(view: ContextView, model: ContextModel | null): string[] {
  const out: string[] = [];
  const add = (s: string) => { if (!out.includes(s)) out.push(s); };
  for (const id of view.not_reported ?? []) add(MISSING[id] ?? id.replace(/_/g, " "));
  const o = view.origins ?? {};
  for (const [sec, label] of Object.entries(NONE)) if (o[sec] === "none") add(label);
  if (model) {
    if (!(model.max > 0)) add("window size");
    if (model.series.length === 0) add("per-turn growth");
    else if (model.series.every((p) => p.cache_read == null)) add("cache reads");
  }
  return out;
}

// ---- the strip of live sessions ------------------------------------------------------------------------------------

export interface StripItem { id: string; agent: string; label: string; live: boolean; current: boolean; used: number | null; size: number | null; pct: number | null }

const ENDED = new Set(["done", "exited", "error"]);

/** Every live session, and the current one even when it has ended; oldest first so a tile never moves when another
 *  is opened (the order is the sessions' start, not which one is current). */
export function stripSessions(sessions: SessionRow[], current: string): StripItem[] {
  return sessions
    .filter((s) => !ENDED.has(s.status) || s.id === current)
    .slice()
    .sort((a, b) => (a.started_at < b.started_at ? -1 : a.started_at > b.started_at ? 1 : a.id.localeCompare(b.id)))
    .map((s) => {
      const used = s.context?.used ?? null, size = s.context?.size ?? null;
      return { id: s.id, agent: s.agent, label: s.label, live: !ENDED.has(s.status), current: s.id === current, used, size, pct: used != null && size ? Math.min(100, (used * 100) / size) : null };
    });
}

// ---- the session bar's tape (collapsed): the core sideways, from the session's own events -------------------------

export interface TapeLayer { kind: "start" | "turn"; turn: number | null; tokens: number; live: boolean; prov: Prov }

/**
 * The collapsed bar's layers, from the reduced log only (no fetch: a streamed chunk must not cost a read): the context
 * at the first usage report (what the session started with), then each turn's growth. These come from the agent's own
 * usage reports: measured. A session whose agent reports no context per call has only the server's total: one
 * estimate layer.
 */
export function tapeLayers(segments: { kind: "base" | "turn"; turn: number | null; tokens: number; live: boolean }[], used: number): TapeLayer[] {
  if (segments.length > 0) return segments.map((s) => ({ kind: s.kind === "base" ? "start" : "turn", turn: s.turn, tokens: s.tokens, live: s.live, prov: "measured" }));
  return used > 0 ? [{ kind: "turn", turn: null, tokens: used, live: false, prov: "estimate" }] : [];
}

/** Where this agent compacts, as a share of the window: the view's threshold, else the log's; null = nobody knows (then
 *  the bar shows no compaction mark, label or "to compaction" figure). */
export function compactShare(threshold: number | null | undefined, max: number | null | undefined, logShare: number | null | undefined): number | null {
  if (threshold != null && threshold > 0 && max != null && max > 0 && threshold <= max) return threshold / max;
  return logShare != null && logShare > 0 && logShare <= 1 ? logShare : null;
}

/** The collapsed bar's figures. The cache read is part of the context: one above it is dropped, never shown. Without
 *  a known compaction point there is no "to compaction" figure and no label (never a guess dressed as fact). */
export function barFigures(used: number, size: number, cache: number | null, compactAt: number | null): { pct: number; cache: number | null; toCompaction: number | null; label: string | null } {
  const pct = size > 0 ? Math.min(100, (used * 100) / size) : 0;
  return {
    pct,
    cache: cache != null && cache > 0 && cache <= used ? cache : null,
    toCompaction: compactAt != null && size > 0 ? Math.max(0, Math.round(size * compactAt - used)) : null,
    label: compactAt != null ? `compacts at ${Math.round(compactAt * 100)}%` : null,
  };
}

/** Where this session compacts, as a share of its window: the session summary's `compact_at` (the agent's report or
 *  its documented rule: the very value the context view uses), else the agent's own report in the events (an older
 *  server); null = nobody knows. The folded bar and the session panel both read this. */
export function sessionCompactShare(ctx: { used?: number; size: number; compact_at?: number | null; compact_origin?: string | null } | null | undefined, logShare: number | null | undefined): number | null {
  return compactShare(ctx?.compact_at ?? null, ctx?.size ?? null, logShare);
}
