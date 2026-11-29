// The context window as a core sample: what the Context window and the session's expandable context bar both draw.
// Context builds up like sediment. Bedrock: what the agent loads itself (system prompt, system tools). Deposits: what
// is loaded when the session starts (MCP tools and instructions, memory files, custom agents, skills, commands). Then
// every turn lays down its own layer (messages, tool calls, tool results), up to the high-water line where the agent
// compacts. A layer is "measured" (the agent reported it: drawn solid) or an "estimate" (muster derived it: drawn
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
/** How far a call's total may be from the context drawn for its cache figure to be that context's. */
const CACHE_SLACK = 0.02;

/** Measured or estimate, from the section's origin (contract C2); without origins, the view's own origin decides. */
export function provOf(origin: Origin | string | undefined, viewOrigin: "agent" | "muster" | string | undefined, est = false): Prov {
  if (est) return "estimate";
  const o = origin ?? (viewOrigin === "agent" ? "agent" : "muster");
  return o === "agent" ? "measured" : "estimate";
}

/** The provenance of one stack row: its section's origin, and the row's own estimate flag. */
export function rowProv(r: Pick<StackRow, "id" | "est">, origins: Origins | undefined, viewOrigin: string | undefined): Prov {
  return provOf(origins?.[SECTION[r.id] ?? "categories"], viewOrigin, !!r.est);
}

interface TurnEnd { turn: number; end: number; low: number; trimmed: boolean; fall: Fall | null }

/**
 * Each turn's total at its end, and the falls of the series: between any two consecutive API-call points (a compaction
 * inside a turn is a fall of that turn), never against today's snapshot. `low`: the turn's lowest point at or after its
 * first fall (its end when it has none).
 */
function turnEnds(series: ContextView["series"]): { start: number | null; ends: TurnEnd[]; falls: Fall[] } {
  let start: number | null = null;
  const by = new Map<number, TurnEnd>();
  const falls: Fall[] = [];
  let prev: number | null = null;
  for (const p of series) {
    if (p.turn <= 0) { start = p.total; prev = p.total; continue; }
    let t = by.get(p.turn);
    if (!t) { t = { turn: p.turn, end: p.total, low: p.total, trimmed: false, fall: null }; by.set(p.turn, t); }
    if (prev != null && p.total < prev) {
      const f: Fall = { turn: p.turn, drop: prev - p.total, kind: p.trimmed ? "trim" : "compaction" };
      falls.push(f);
      if (!t.fall) { t.fall = f; t.low = p.total; t.trimmed = p.trimmed; }
    }
    if (t.fall) t.low = Math.min(t.low, p.total);
    t.end = p.total;
    prev = p.total;
  }
  return { start, ends: [...by.values()].sort((a, b) => a.turn - b.turn), falls };
}

/**
 * The pace: the mean growth of the last few COMPLETED turns, from their observed totals (never from the rescaled
 * layers), after the last fall only (a compaction resets what grows). A turn is completed when its last point says so
 * (`end`), or, for a series without that flag, when it is not the running turn. Null with fewer than 2 growths.
 */
export function paceOf(series: ContextView["series"], running: number | null | undefined): number | null {
  const flagged = series.some((p) => p.end !== undefined);
  const ends = new Map<number, number>();
  let start: number | null = null;
  for (const p of series) {
    if (p.turn <= 0) { start = p.total; continue; }
    if (flagged ? p.end === true : p.turn !== running) ends.set(p.turn, p.total);
  }
  const { falls } = turnEnds(series);
  const lastFall = falls.length ? falls[falls.length - 1].turn : 0;
  const pts: [number, number][] = [...(start != null && lastFall === 0 ? [[0, start] as [number, number]] : []), ...[...ends.entries()].sort((a, b) => a[0] - b[0])];
  const growth: number[] = [];
  for (let i = 1; i < pts.length; i++) {
    const [ta, a] = pts[i - 1], [tb, b] = pts[i];
    if (ta < lastFall || tb <= lastFall) continue; // across or before the last fall
    if (b >= a) growth.push(b - a);
  }
  if (growth.length < 2) return null;
  const recent = growth.slice(-PACE_TURNS);
  return recent.reduce((x, y) => x + y, 0) / recent.length;
}

/**
 * The core sample of a view. The layers add up to the total exactly: bedrock and deposits are the agent's (or muster's)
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

  const { start, ends, falls } = turnEnds(model.series);
  // the turns' tokens are the messages: measured only when the total and the messages are the agent's and nothing they
  // are derived from (what sits below them) is an estimate
  const below = layers.every((l) => l.prov === "measured");
  const turnProv: Prov = below && provOf(origins?.total, view.origin) === "measured" && provOf(origins?.messages ?? origins?.total, view.origin) === "measured" ? "measured" : "estimate";
  let raw: Layer[] = [];
  const floor = start ?? baseTokens;
  let prev = floor;
  for (const e of ends) {
    if (e.fall) {
      // what the fall kept of everything before it, the compacting turn included (its part before the fall went into
      // it too): one band, its boundary marked; then what this turn grew after the fall, if anything
      const first = raw.length ? raw[0].turns![0] : e.turn;
      raw = [{ id: `older-${e.turn}`, label: first === e.turn ? `Turn ${first}` : `Turns ${first}–${e.turn}`, tokens: Math.max(0, e.low - floor), kind: "older", prov: turnProv, turns: [first, e.turn], fall: e.fall }];
      if (e.end > e.low) raw.push({ id: `turn-${e.turn}-after`, label: `Turn ${e.turn}, after ${e.fall.kind === "trim" ? "the trim" : "compaction"}`, tokens: e.end - e.low, kind: "turn", prov: turnProv, turns: [e.turn, e.turn] });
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
    turnLayers = [{ id: "turns", label: n > 1 ? `Turns 1–${n}` : "Turn 1", tokens: M, kind: "turn", prov: turnProv, turns: [1, n] }];
  }
  layers.push(...turnLayers);

  const measured = layers.reduce((a, l) => a + (l.prov === "measured" ? l.tokens : 0), 0);
  const last = model.series.length ? model.series[model.series.length - 1] : null;
  // a cache figure belongs to its own measurement: the last call's, shown only when that call is the context drawn here
  // (its total within 2% of it) and the cache fits in it; anything else is another measurement: no figure
  const cache = last ? fitCache(last.cache_read, total, last.total) : null;
  const p = paceOf(model.series, view.running?.turn ?? null);
  const threshold = model.threshold;
  return {
    total, max: model.max, threshold, layers, falls, measured, cache, pace: p,
    turnsLeft: forecast(total, threshold, p),
  };
}

/**
 * THE cache rule, used by every surface (the core column, the panel, the folded bar, the session panel): a cache read is
 * shown only when it fits in the total shown (a cache read is part of the context it was read into) and, when its own
 * call's total is known, fits in that call too and that call is the context shown (within 2%). Anything else is
 * another measurement: no figure, never a clamped one.
 */
export function fitCache(cache: number | null | undefined, total: number, own?: number | null): number | null {
  if (cache == null || !(cache > 0) || cache > total) return null;
  if (own != null && (cache > own || Math.abs(own - total) > Math.max(1, total) * CACHE_SLACK)) return null;
  return cache;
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
  if (c.threshold != null && c.total >= c.threshold) rest.push("at the compaction line");
  else if (c.turnsLeft != null) rest.push(c.turnsLeft === 0 ? "<1 turn left at this pace" : `~${c.turnsLeft} turn${c.turnsLeft === 1 ? "" : "s"} left at this pace`);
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
  total: number;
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
    const key = c.server ?? m?.[1];
    if (!key) continue;
    const name = byKey.get(key) ?? key;
    out.set(name, (out.get(name) ?? 0) + (c.calls > 0 ? c.calls : 0));
  }
  return out;
}

/** A server list can be empty after inspection, or absent because neither source knows the inventory. */
export function mcpInventoryNote(view: ContextView | null, who: string): string | null {
  if (!view) return "Reading context…";
  if (!view.supported) return `Not reported by ${who}`;
  if (!view.latest) return view.live ? "Waiting for the first context snapshot" : "No context snapshot recorded";
  if (view.origins?.mcp === "none") return `Not reported by ${who}`;
  return null;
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
  return { total: servers.length, rows, down, called: servers.filter((s) => (calls.get(s.name) ?? 0) > 0).length, idle: idle.length, idleTokens: idle.reduce((a, r) => a + r.tokens, 0) };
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

/** What nobody (neither the agent nor muster) can tell for this session, each once, in a stable order. */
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

export interface TapeLayer { kind: "start" | "turn" | "older"; turn: number | null; tokens: number; live: boolean; prov: Prov }

/**
 * The collapsed bar's layers, from the reduced log only (no fetch: a streamed chunk must not cost a read): the context
 * at the first usage report (what the session started with), or what the last compaction left, then each turn's
 * growth. These come from the agent's own usage reports: measured. They always add up to `used`: a split that adds up
 * to more (stale after a compaction the log did not see) is one layer; one that adds up to less gives the rest to its
 * last layer. A session whose agent reports no context per call has only the server's total: one estimate layer.
 */
export function tapeLayers(segments: { kind: "base" | "turn" | "older"; turn: number | null; tokens: number; live: boolean }[], used: number): TapeLayer[] {
  if (segments.length === 0) return used > 0 ? [{ kind: "turn", turn: null, tokens: used, live: false, prov: "estimate" }] : [];
  const layers: TapeLayer[] = segments.map((s) => ({ kind: s.kind === "base" ? "start" : s.kind, turn: s.turn, tokens: s.tokens, live: s.live, prov: "measured" }));
  const sum = layers.reduce((a, l) => a + l.tokens, 0);
  if (sum > used) return used > 0 ? [{ kind: "older", turn: null, tokens: used, live: false, prov: "measured" }] : [];
  if (sum < used) layers[layers.length - 1] = { ...layers[layers.length - 1], tokens: layers[layers.length - 1].tokens + (used - sum) };
  return layers;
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
    cache: fitCache(cache, used),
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
