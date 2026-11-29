// Event -> state reducers. Pure functions: no clock, no I/O. The transcript, the timed trace table,
// per-turn usage (the context tape), pending permissions (the needs-you inbox), the plan and the
// changes all derive from the normalized event stream.
import type { MusterEvent, PermOption, PlanEntry, ToolKind, ToolStatus } from "../api/types";
import { buildDiffView, type DiffView } from "./diff";
import { cloneLive, familyOf, newLive, perCallDriver, report, reportIsPerCall, streamText, streamTool, view, type Family, type Kind, type LiveCount, type LiveView } from "./tokest";

export interface TraceRow {
  /** Row number within its turn, 1-based. */
  n: number;
  id: string;
  kind: "thought" | ToolKind;
  title: string;
  target: string;
  /** Sequence of the original event, for events that share a millisecond. */
  seq?: number;
  tool?: string | null;
  /** The transcript closed this step at turn end without a completion from the agent. */
  inferredEnd?: boolean;
  startMs: number;
  endMs: number | null;
  status: ToolStatus;
  output: string;
  diff: DiffView | null;
}

export type Item =
  | { k: "user"; turn: number; text: string; steer: boolean; queued?: boolean; t?: number; seq?: number }
  | { k: "agent"; turn: number; text: string; done: boolean; startT?: number; lastT?: number; seq?: number }
  | { k: "trace"; turn: number; rows: TraceRow[] }
  | { k: "diff"; turn: number; rowId: string; diff: DiffView }
  | { k: "note"; turn: number; level: string; text: string; t?: number; seq?: number }
  /** muster changed the agent's context: version `n` is in force from here (a horizon in the transcript). */
  | { k: "version"; turn: number; n: number; summary: string; via: string; from: number | null; t?: number; seq?: number };

export interface TurnUsage {
  input: number;
  output: number;
  thought: number;
  cacheRead: number;
  cacheWrite: number;
}

export interface Turn {
  n: number;
  prompt: string;
  startT: number;
  endT: number | null;
  durationMs: number | null;
  stopReason: string | null;
  usage: TurnUsage;
  /** context_used after the turn's last usage event. */
  contextEnd: number | null;
  costUsd: number | null;
  firstChunkT: number | null;
  /** When the turn's output last grew (ms into the session): the writing speed ends here, not at the turn's end. */
  lastGrowT: number | null;
  /** The live count when it last changed (every chunk and report, not the chart's sparser samples). */
  lastOut: number;
  /** Output over the turn for the speed spark: the live count (estimate until the agent reports), at most every SAMPLE_MS. */
  samples: { t: number; out: number }[];
  files: Record<string, { added: number; removed: number }>;
  /** The live count while the model writes (contract C4, ./tokest): real reports plus what streamed since. */
  live: LiveCount;
  /** What streamed last in this turn (cleared by a tool call): the working line's thinking/writing state. */
  streaming: Kind | null;
}

export interface PendingPermission {
  id: string;
  tool: string;
  title: string;
  options: PermOption[];
  t: number;
}

export interface SessionState {
  id: string;
  agent: string | null;
  build: string | null;
  route: string | null;
  modelReported: string | null;
  items: Item[];
  turns: Turn[];
  /** Index (turn number) of the turn in flight, or null between turns. */
  open: number | null;
  plan: PlanEntry[];
  pending: PendingPermission[];
  decided: { id: string; option: PermOption; by: "policy" | "user" }[];
  context: { used: number; size: number | null } | null;
  /** context_used at the very first usage event: system prompt and tools. */
  baseTokens: number | null;
  cacheRead: number | null;
  /** The turn whose call gave `cacheRead` (a row with no per-call figure in a later turn is another call). */
  cacheTurn: number | null;
  /** Where the agent compacts, as a share of its window, from its own context report; null: it has not said. */
  compactAt: number | null;
  rateLimits: Record<string, { usedPct: number; resetsAt: number | null }>;
  compactions: { before: number | null; after: number | null; turn: number; t: number; seq?: number }[];
  counts: Record<string, number>;
  exitCode: number | null | undefined;
  /** The stored transcript hit its size cap: what follows the last event was not kept. */
  truncated: boolean;
  lastT: number;
  /** When the last model call that reported cache read or write usage happened (ms into the session); null if none did. */
  cacheT: number | null;
  /** The lifetime of the cache entries, from the 5-minute / 1-hour split of the last call that wrote to the cache
   *  (Claude reports it; Claude Code chooses the TTL itself); null: no write reported its split. */
  cacheTtlMs: number | null;
  lastSeq: number;
  /** The tokenizer family of the session's model (the live estimate's bytes per token). */
  family: Family;
  /** The agent reports usage per API call (the Claude stream driver), not as turn snapshots. */
  perCall: boolean;
  /** Where the latest agent init came: the transcript position right after it and its turn. A context version applied
   *  through a restart is confirmed there, and its commit (so its event) can trail that turn. */
  initAt: { item: number; turn: number } | null;
  /** Reasoning effort reported by the agent driver in session_started capabilities (e.g. Codex/ACP reasoning_effort). */
  reasoningEffort: string | null;
}

/** Anthropic's two cache lifetimes (the 5-minute / 1-hour split of `cache_creation`). */
export const CACHE_TTL_5M_MS = 5 * 60_000;
export const CACHE_TTL_1H_MS = 60 * 60_000;

export function initSession(id: string): SessionState {
  return {
    id, agent: null, build: null, route: null, modelReported: null,
    items: [], turns: [], open: null, plan: [], pending: [], decided: [],
    context: null, baseTokens: null, cacheRead: null, cacheTurn: null, compactAt: null, rateLimits: {}, compactions: [],
    counts: {}, exitCode: undefined, truncated: false, lastT: 0, cacheT: null, cacheTtlMs: null, lastSeq: 0,
    family: "default", perCall: false, initAt: null, reasoningEffort: null,
  };
}

const emptyUsage = (): TurnUsage => ({ input: 0, output: 0, thought: 0, cacheRead: 0, cacheWrite: 0 });

function cloneTurn(t: Turn): Turn {
  return { ...t, usage: { ...t.usage }, samples: t.samples.slice(), files: { ...t.files }, live: cloneLive(t.live) };
}

function ownTurn(s: SessionState, idx: number, cloned: Set<object>): Turn {
  let t = s.turns[idx];
  if (!cloned.has(t)) {
    t = cloneTurn(t);
    s.turns[idx] = t;
    cloned.add(t);
  }
  return t;
}

function ownAgent(s: SessionState, idx: number, cloned: Set<object>): Extract<Item, { k: "agent" }> {
  let it = s.items[idx] as Extract<Item, { k: "agent" }>;
  if (!cloned.has(it)) {
    it = { ...it };
    s.items[idx] = it;
    cloned.add(it);
  }
  return it;
}

function ownTrace(s: SessionState, idx: number, cloned: Set<object>): Extract<Item, { k: "trace" }> {
  let it = s.items[idx] as Extract<Item, { k: "trace" }>;
  if (!cloned.has(it)) {
    it = { ...it, rows: it.rows.slice() };
    s.items[idx] = it;
    cloned.add(it);
  }
  return it;
}

function ownRow(trace: Extract<Item, { k: "trace" }>, rowIdx: number, cloned: Set<object>): TraceRow {
  let r = trace.rows[rowIdx];
  if (!cloned.has(r)) {
    r = { ...r };
    trace.rows[rowIdx] = r;
    cloned.add(r);
  }
  return r;
}

function openTurn(s: SessionState, t: number, prompt: string, cloned: Set<object>): void {
  const turn: Turn = {
    n: s.turns.length + 1, prompt, startT: t, endT: null, durationMs: null, stopReason: null,
    usage: emptyUsage(), contextEnd: null, costUsd: null, firstChunkT: null, lastGrowT: null, lastOut: 0, samples: [], files: {},
    live: newLive(), streaming: null,
  };
  cloned.add(turn);
  s.turns.push(turn);
  s.open = s.turns.length;
}

function turnOf(s: SessionState, t: number, cloned: Set<object>): Turn {
  if (s.open === null) openTurn(s, t, "", cloned);
  return ownTurn(s, (s.open as number) - 1, cloned);
}

/** The turn a usage event belongs to: the open one, else the last one (usage can trail `turn_end`). */
function usageTurn(s: SessionState, t: number, cloned: Set<object>): Turn {
  if (s.open !== null) return ownTurn(s, s.open - 1, cloned);
  if (s.turns.length) return ownTurn(s, s.turns.length - 1, cloned);
  return turnOf(s, t, cloned);
}

function traceFor(s: SessionState, turn: number, cloned: Set<object>): TraceRow[] {
  const lastIdx = s.items.length - 1;
  const last = s.items[lastIdx];
  if (last && last.k === "trace" && last.turn === turn) return ownTrace(s, lastIdx, cloned).rows;
  const rows: TraceRow[] = [];
  const item: Item = { k: "trace", turn, rows };
  cloned.add(item);
  s.items.push(item);
  return rows;
}

/**
 * Whether the scan back through the items has left `turn`: a user prompt of an earlier turn opens everything after it.
 * Not any item with a smaller turn number: a recording issue or a restart's version marker can carry an older turn
 * and still sit among this turn's items.
 */
const beforeTurn = (it: Item, turn: number): boolean => it.k === "user" && it.turn < turn;

function rowCountIn(s: SessionState, turn: number): number {
  let n = 0;
  for (let i = s.items.length - 1; i >= 0; i--) {
    const it = s.items[i];
    if (beforeTurn(it, turn)) break;
    if (it.k === "trace" && it.turn === turn) n += it.rows.length;
  }
  return n;
}

function findRow(s: SessionState, id: string, cloned: Set<object>): TraceRow | null {
  for (let i = s.items.length - 1; i >= 0; i--) {
    const it = s.items[i];
    if (it.k === "trace") {
      for (let j = 0; j < it.rows.length; j++) {
        if (it.rows[j].id === id) {
          const trace = ownTrace(s, i, cloned);
          return ownRow(trace, j, cloned);
        }
      }
    }
  }
  return null;
}

function openThought(s: SessionState, cloned: Set<object>): TraceRow | null {
  for (let i = s.items.length - 1; i >= 0; i--) {
    const it = s.items[i];
    if (it.k === "trace") {
      const lastIdx = it.rows.length - 1;
      const r = it.rows[lastIdx];
      if (r && r.kind === "thought" && r.endMs === null) {
        const trace = ownTrace(s, i, cloned);
        return ownRow(trace, lastIdx, cloned);
      }
    }
    if (it.k === "agent" || it.k === "user") return null;
  }
  return null;
}

/** The spark keeps a point at most this often (event time), and at most SAMPLE_CAP points per turn. */
const SAMPLE_MS = 200;
const SAMPLE_CAP = 400;

/** Record the turn's live output for the speed spark; a real report is always kept. */
function sample(s: SessionState, turn: Turn, t: number, force: boolean): void {
  const out = view(turn.live, s.family).out;
  const last = turn.samples[turn.samples.length - 1];
  // the count last changed (grew, or the real report replaced the estimate), compared with the live count
  if (out !== turn.lastOut) { turn.lastOut = out; turn.lastGrowT = t; }
  // a point is replaced, not edited: the previous state's samples array holds the same object
  if (last && last.t === t) { turn.samples[turn.samples.length - 1] = { t, out }; return; }
  if (last && !force && t - last.t < SAMPLE_MS) return;
  turn.samples.push({ t, out });
  // a long turn keeps its shape at half the resolution instead of growing without bound
  if (turn.samples.length > SAMPLE_CAP) turn.samples = turn.samples.filter((_, i, a) => i % 2 === 0 || i === a.length - 1);
}

/** Something the model wrote streamed (its text, or a tool input's size): count it toward the turn's live estimate. */
function streamed(s: SessionState, turn: Turn, kind: Kind, what: string | number, t: number): void {
  if (turn.firstChunkT === null) turn.firstChunkT = t;
  if (typeof what === "number") streamTool(turn.live, what);
  else streamText(turn.live, kind, what);
  turn.streaming = kind;
  sample(s, turn, t, false);
}

function inc(c: Record<string, number>, k: string): void {
  c[k] = (c[k] ?? 0) + 1;
}

/** Shallow shell copy: historical items, trace rows and turns keep their identity and are cloned on write only when touched. */
function cloneState(prev: SessionState): SessionState {
  return {
    ...prev,
    items: prev.items.slice(),
    turns: prev.turns.slice(),
    pending: prev.pending.slice(),
    decided: prev.decided.slice(),
    compactions: prev.compactions.slice(),
    rateLimits: { ...prev.rateLimits },
    counts: { ...prev.counts },
  };
}

/** Reduce one event into a new state; `prev` is left untouched. */
export function reduceEvent(prev: SessionState, ev: MusterEvent, seq?: number): SessionState {
  return applyEvent(cloneState(prev), ev, seq, new Set<object>());
}

/** Mutating core with copy-on-write on items/turns, used directly when replaying a batch or whole log. */
export function applyEvent(s: SessionState, ev: MusterEvent, seq?: number, cloned: Set<object> = new Set<object>()): SessionState {
  if (seq !== undefined) s.lastSeq = Math.max(s.lastSeq, seq);
  // The marker a full transcript file ends with: it has no clock and is not an agent event.
  if ((ev.type as string) === "log_truncated") {
    s.truncated = true;
    return s;
  }
  if (typeof ev.t === "number") s.lastT = Math.max(s.lastT, ev.t);
  inc(s.counts, ev.type === "user_prompt" ? "user_prompt" : ev.type);

  switch (ev.type) {
    case "session_started": {
      s.agent = ev.agent; s.build = ev.build; s.route = ev.route; s.modelReported = ev.model_reported;
      s.family = familyOf(ev.model_reported, ev.agent);
      s.perCall = perCallDriver(ev.agent, ev.capabilities);
      s.initAt = { item: s.items.length, turn: s.open ?? s.turns.length };
      const caps = ev.capabilities as Record<string, unknown> | null | undefined;
      const re = caps && typeof caps.reasoning_effort === "string" ? caps.reasoning_effort : null;
      if (re) s.reasoningEffort = re;
      break;
    }

    case "user_prompt": {
      if (s.open === null) openTurn(s, ev.t, ev.text, cloned);
      else if (!ev.steer && s.open === 1 && !s.items.length && s.turns[0].firstChunkT == null) {
        // A baseline usage report can precede the first prompt by minutes.
        const t0 = ownTurn(s, 0, cloned);
        t0.startT = ev.t;
        t0.prompt = ev.text;
      }
      s.items.push({ k: "user", turn: s.open as number, text: ev.text, steer: !!ev.steer, ...(ev.queued ? { queued: true } : {}), t: ev.t, seq });
      break;
    }

    case "chunk": {
      const turn = turnOf(s, ev.t, cloned);
      streamed(s, turn, ev.role === "thought" ? "thought" : "text", ev.text, ev.t);
      if (ev.role === "thought") {
        let row = openThought(s, cloned);
        if (!row) {
          const nextN = rowCountIn(s, turn.n) + 1;
          const rows = traceFor(s, turn.n, cloned);
          row = { n: nextN, id: `thought-${turn.n}-${nextN}`, seq, kind: "thought", title: "", target: "", startMs: ev.t, endMs: null, status: "running", output: "", diff: null };
          cloned.add(row);
          rows.push(row);
        }
        row.title += ev.text;
        row.target = row.title;
      } else {
        const lastIdx = s.items.length - 1;
        const last = s.items[lastIdx];
        if (last && last.k === "agent" && !last.done && last.turn === turn.n) {
          const agent = ownAgent(s, lastIdx, cloned);
          agent.text += ev.text;
          agent.lastT = ev.t;
        } else {
          const item: Item = { k: "agent", turn: turn.n, text: ev.text, done: false, startT: ev.t, lastT: ev.t, seq };
          cloned.add(item);
          s.items.push(item);
        }
      }
      break;
    }

    case "message_end": {
      if (ev.role === "thought") {
        const row = openThought(s, cloned);
        if (row) { row.endMs = ev.t; row.status = "ok"; }
      } else {
        for (let i = s.items.length - 1; i >= 0; i--) {
          const it = s.items[i];
          if (it.k === "agent") {
            const agent = ownAgent(s, i, cloned);
            if (!agent.done) agent.lastT = ev.t;
            agent.done = true;
            break;
          }
          if (it.k === "user") break;
        }
      }
      // the message is over: until something else streams the agent is busy with what it does not stream
      if (s.turns.length > 0 && s.open === s.turns[s.turns.length - 1].n) {
        ownTurn(s, s.turns.length - 1, cloned).streaming = null;
      }
      break;
    }

    case "tool_input": {
      // a tool call's input streaming (a file being written): counted, the call itself follows complete
      streamed(s, turnOf(s, ev.t, cloned), "tool", ev.bytes, ev.t);
      break;
    }

    case "tool_call": {
      const turn = turnOf(s, ev.t, cloned);
      turn.streaming = null;
      const nextN = rowCountIn(s, turn.n) + 1;
      const rows = traceFor(s, turn.n, cloned);
      const row: TraceRow = {
        n: nextN, id: ev.id, kind: ev.kind, title: ev.title, tool: ev.tool, seq,
        target: ev.locations[0] ?? ev.title, startMs: ev.t, endMs: ev.status === "ok" || ev.status === "failed" ? ev.t : null,
        status: ev.status, output: "", diff: null,
      };
      cloned.add(row);
      rows.push(row);
      break;
    }

    case "tool_update": {
      const row = findRow(s, ev.id, cloned);
      if (!row) break;
      row.status = ev.status;
      if (ev.output_delta) row.output += ev.output_delta;
      if (ev.status === "ok" || ev.status === "failed") { row.endMs = ev.t; row.inferredEnd = false; }
      if (ev.diff) {
        const view = buildDiffView(ev.diff.path, ev.diff);
        row.diff = view;
        row.target = ev.diff.path;
        if (s.open !== null) {
          const turn = ownTurn(s, s.open - 1, cloned);
          turn.files[ev.diff.path] = { added: view.added, removed: view.removed };
          s.items.push({ k: "diff", turn: turn.n, rowId: row.id, diff: view });
        }
      }
      break;
    }

    case "plan":
      s.plan = ev.entries;
      break;

    case "usage": {
      const turn = usageTurn(s, ev.t, cloned);
      // Drivers report cumulative snapshots of the turn: a populated field replaces the old value.
      if (ev.input != null) turn.usage.input = ev.input;
      if (ev.output != null) turn.usage.output = ev.output;
      if (ev.thought != null) turn.usage.thought = ev.thought;
      if (ev.cache_read != null) turn.usage.cacheRead = ev.cache_read;
      if (ev.cache_write != null) turn.usage.cacheWrite = ev.cache_write;
      // the live count: the real report replaces the estimate (added per call for a per-call driver)
      report(turn.live, ev.output, ev.thought, reportIsPerCall(s.perCall, ev.cost_usd, ev.context_size));
      if (ev.output != null) sample(s, turn, ev.t, true);
      if (ev.cost_usd != null) turn.costUsd = ev.cost_usd;
      const prevUsedBefore = s.context?.used ?? null;
      const prevCache = s.cacheRead, prevCacheTurn = s.cacheTurn;
      if (ev.context_used != null) {
        turn.contextEnd = ev.context_used;
        if (s.baseTokens === null) s.baseTokens = ev.context_used;
        s.context = { used: ev.context_used, size: ev.context_size ?? s.context?.size ?? null };
      } else if (ev.context_size != null && s.context) {
        s.context = { ...s.context, size: ev.context_size };
      }
      // "From cache" is the context's: the last call's own figure. A row that says it has none (null) carries a
      // turn's or a thread's running sum in cache_read, which is not the context's; an older row (no field) keeps the old rule.
      // A new context (another call) with no per-call figure: the previous call's figure is not this one's.
      // (another size, or a call of another turn: the same size is the same call only within its turn)
      if (ev.context_cache_read != null) { s.cacheRead = ev.context_cache_read; s.cacheTurn = turn.n; }
      else if (ev.context_cache_read === undefined && ev.cache_read != null) { s.cacheRead = ev.cache_read; s.cacheTurn = turn.n; }
      else if (ev.context_cache_read === null && ev.context_used != null && (ev.context_used !== prevUsedBefore || s.cacheTurn !== turn.n)) s.cacheRead = null;
      // a cache read is part of the context it was read into: one larger than that context is a sum of several calls
      // (or another call's), never this context's figure (the server filters the same way: cache <= used)
      const ctxUsed = ev.context_used ?? s.context?.used ?? null;
      if (s.cacheRead != null && ctxUsed != null && s.cacheRead > ctxUsed) {
        // the same call reported again (same context, same turn, no figure of its own: Claude's result row carries the
        // turn's sum in cache_read) keeps that call's own figure, as the server's series does; anything else: none
        const repeat = ev.context_used != null && ev.context_used === prevUsedBefore && ev.context_cache_read == null && prevCacheTurn === turn.n && prevCache != null && prevCache <= ctxUsed;
        s.cacheRead = repeat ? prevCache : null;
        if (repeat) s.cacheTurn = prevCacheTurn;
      }
      if ((ev.cache_read ?? 0) > 0 || (ev.cache_write ?? 0) > 0) s.cacheT = Math.max(s.cacheT ?? 0, ev.t);
      // The lifetime follows the call's own writes (a turn's sum, `context_cache_write: null`, says nothing new): a call
      // that wrote nothing leaves it, a write whose split is not reported makes it unknown. An older row (no field) has
      // only the scope-less figures.
      {
        const own = ev.context_cache_write !== undefined;
        const w = own ? ev.context_cache_write : ev.cache_write;
        const h = own ? ev.context_cache_write_1h : ev.cache_write_1h;
        if (w != null && w > 0) s.cacheTtlMs = h == null ? null : h > 0 ? CACHE_TTL_1H_MS : CACHE_TTL_5M_MS;
      }
      break;
    }

    case "rate_limit":
      s.rateLimits[ev.window] = { usedPct: ev.used_pct, resetsAt: ev.resets_at };
      break;

    case "permission_request":
      if (!s.pending.some((p) => p.id === ev.id)) s.pending.push({ id: ev.id, tool: ev.tool, title: ev.title, options: ev.options, t: ev.t });
      break;

    case "permission_decided":
      s.pending = s.pending.filter((p) => p.id !== ev.id);
      s.decided.push({ id: ev.id, option: ev.option, by: ev.by });
      break;

    case "context_usage": {
      // each report replaces the last one: compaction turned off, or no threshold reported, clears the marker
      const { autocompact_threshold: at, autocompact_enabled: on, max } = ev.snapshot;
      s.compactAt = on !== false && at != null && at > 0 && max > 0 && at <= max ? at / max : null;
      break;
    }
    case "compaction": {
      const turn = s.open ?? s.turns.length;
      s.compactions.push({ before: ev.before, after: ev.after, turn, t: ev.t, seq });
      if (ev.after != null && s.context) s.context = { ...s.context, used: ev.after };
      // what was read from cache belonged to the context the compaction replaced
      s.cacheRead = null;
      // the turn now ends (so far) at what the compaction left
      if (ev.after != null) {
        for (let i = s.turns.length - 1; i >= 0; i--) {
          if (s.turns[i].n === turn) { ownTurn(s, i, cloned).contextEnd = ev.after; break; }
        }
      }
      break;
    }

    case "turn_end": {
      if (s.open !== null) {
        const turn = ownTurn(s, s.open - 1, cloned);
        turn.endT = ev.t;
        turn.durationMs = ev.duration_ms;
        turn.stopReason = ev.stop_reason;
        for (let i = s.items.length - 1; i >= 0; i--) {
          const it = s.items[i];
          if (beforeTurn(it, turn.n)) break;
          if (it.k === "trace" && it.turn === turn.n) {
            let trace: Extract<Item, { k: "trace" }> | null = null;
            for (let j = 0; j < it.rows.length; j++) {
              if (it.rows[j].endMs === null) {
                if (!trace) trace = ownTrace(s, i, cloned);
                const r = ownRow(trace, j, cloned);
                r.inferredEnd = true;
                r.endMs = ev.t;
                if (r.status === "running" || r.status === "pending") r.status = "ok";
              }
            }
          } else if (it.k === "agent" && it.turn === turn.n && !it.done) {
            ownAgent(s, i, cloned).done = true;
          }
        }
        s.open = null;
      }
      break;
    }

    case "error":
      s.items.push({ k: "note", turn: s.open ?? s.turns.length, level: "error", text: ev.message, t: ev.t, seq });
      break;

    case "recording_issue":
      s.items.push({ k: "note", turn: ev.turn ?? s.open ?? s.turns.length, level: "warn", text: ev.message, t: ev.t, seq });
      break;

    case "log_gap": {
      const range = ev.from !== undefined && ev.to !== undefined
        ? `Events ${ev.from}–${ev.to} are unavailable.`
        : `${ev.dropped} events are unavailable.`;
      s.items.push({ k: "note", turn: s.open ?? s.turns.length, level: "warn", text: range, t: ev.t, seq });
      break;
    }

    case "notice":
      s.items.push({ k: "note", turn: s.open ?? s.turns.length, level: ev.level, text: ev.message, t: ev.t, seq });
      break;

    case "context_version": {
      const row: Item = { k: "version", turn: s.open ?? s.turns.length, n: ev.n, summary: ev.summary, via: ev.applied_via, from: ev.restored_from ?? null, t: ev.t, seq };
      // applied through a restart: confirmed by the agent's init, before whatever that turn did after it
      const at = s.initAt;
      if (ev.applied_via.includes("resume") && at !== null && at.item <= s.items.length) {
        s.items.splice(at.item, 0, { ...row, turn: at.turn });
        s.initAt = { item: at.item + 1, turn: at.turn };
      } else s.items.push(row);
      break;
    }

    case "exited":
      s.exitCode = ev.code;
      s.open = null;
      break;

    case "raw":
      break;
  }
  return s;
}

/** Apply a batch of events to `from`, cloning each touched tail item/turn at most once across the entire batch. */
export function applyBatch(from: SessionState, events: { seq?: number; event: MusterEvent }[]): SessionState {
  const cloned = new Set<object>();
  let s = cloneState(from);
  for (const e of events) s = applyEvent(s, e.event, e.seq, cloned);
  return s;
}

export function reduceAll(id: string, events: { seq?: number; event: MusterEvent }[], from: SessionState = initSession(id)): SessionState {
  return applyBatch(from, events);
}

// ---- selectors ------------------------------------------------------------------------------

export interface TapeSegment {
  /** "older": what the last compaction left of everything before it. */
  kind: "base" | "turn" | "older";
  turn: number | null;
  tokens: number;
  live: boolean;
}

/** The context tape: system+tools, then one segment per turn (growth in context_used over the turn). After a compaction,
 *  one "older" segment holds what it left of everything before it, and the turns grow on top: the tape adds up to the
 *  context held. */
export function contextTape(s: SessionState): TapeSegment[] {
  const out: TapeSegment[] = [];
  const last = [...s.compactions].reverse().find((c) => c.after != null) ?? null;
  let prev: number;
  if (last) {
    out.push({ kind: "older", turn: null, tokens: last.after as number, live: false });
    prev = last.after as number;
  } else {
    if (s.baseTokens !== null) out.push({ kind: "base", turn: null, tokens: s.baseTokens, live: false });
    prev = s.baseTokens ?? 0;
  }
  for (const t of s.turns) {
    if (last && t.n < last.turn) continue;
    const end = t.contextEnd ?? prev;
    out.push({ kind: "turn", turn: t.n, tokens: Math.max(0, end - prev), live: s.open === t.n });
    prev = end;
  }
  return out;
}

/** What the session's context bar draws, as one key: a streamed chunk (a new turns array, a new live count) leaves it
 *  unchanged, so the folded bar does not render again; a usage report, a compaction or the cache changes it. */
export function tapeKey(s: SessionState | undefined): string {
  if (!s) return "";
  return JSON.stringify([s.context, s.cacheRead, s.compactAt, s.open, contextTape(s)]);
}

export interface TraceMetrics {
  /** Bar position and width as fractions of the turn span, 0..1. */
  left: number;
  width: number;
}

/** Gantt placement for a trace row inside a turn. Spans the turn start to its end (or last event). */
export function ganttOf(row: TraceRow, turn: Turn, lastT: number): TraceMetrics {
  const end = turn.endT ?? lastT;
  const span = Math.max(1, end - turn.startT);
  const rs = Math.max(0, row.startMs - turn.startT);
  const re = Math.max(rs, (row.endMs ?? end) - turn.startT);
  return { left: Math.min(1, rs / span), width: Math.max(0.012, Math.min(1, (re - rs) / span)) };
}

export function needsYou(all: Record<string, SessionState>): { session: string; perm: PendingPermission }[] {
  const out: { session: string; perm: PendingPermission }[] = [];
  for (const [id, st] of Object.entries(all)) for (const p of st.pending) out.push({ session: id, perm: p });
  return out.sort((a, b) => a.perm.t - b.perm.t);
}

/** A turn's output, thinking and whether either is still an estimate (shown "≈"): what the screens show. */
export function liveOf(s: SessionState, t: Turn): LiveView {
  return view(t.live, s.family);
}

/** Output tokens per second over the turn so far (the live count, so it moves while the model writes). */
export function turnTokensPerSec(t: Turn, lastT: number, s?: SessionState): number | null {
  // the writing speed: from the prompt until the output last grew, or until now while it may still grow; the wait
  // after the reply (the agent's own wrap-up, e.g. its hooks) is not writing
  const end = t.endT !== null || t.streaming === null ? t.lastGrowT ?? t.endT ?? lastT : lastT;
  const secs = (end - t.startT) / 1000;
  const out = s ? liveOf(s, t).out : t.usage.output;
  if (secs <= 0 || out <= 0) return null;
  return out / secs;
}

export type WorkingState = "thinking" | "writing" | "tool_input" | "tool" | "working" | "needs_you" | "done" | "stopped" | "error";

/** The composer's working line: the last turn, live or just finished. */
export interface WorkingView {
  open: boolean;
  n: number;
  /** Event times (ms into the session). */
  startT: number;
  endT: number | null;
  out: number;
  think: number;
  estimated: boolean;
  thinkEstimated: boolean;
  rate: number | null;
  state: WorkingState;
  /** The running tool's title (state "tool"). */
  tool: string | null;
}

export function workingOf(s: SessionState): WorkingView | null {
  const t = s.turns[s.turns.length - 1];
  if (!t) return null;
  const open = s.open === t.n;
  const v = liveOf(s, t);
  let state: WorkingState;
  let tool: string | null = null;
  if (!open) {
    const r = (t.stopReason ?? "").toLowerCase();
    state = r === "error" ? "error" : r === "cancelled" || r === "canceled" || r === "interrupted" ? "stopped" : "done";
  } else if (s.pending.length > 0) state = "needs_you";
  else {
    for (let i = s.items.length - 1; i >= 0 && !tool; i--) {
      const it = s.items[i];
      if (it.turn < t.n) break;
      if (it.k === "trace") for (let j = it.rows.length - 1; j >= 0; j--) { const r = it.rows[j]; if (r.kind !== "thought" && r.endMs === null) { tool = r.title || r.kind; break; } }
    }
    // nothing streaming after the model already wrote: the agent works on something it does not stream
    state = tool ? "tool" : t.streaming === "tool" ? "tool_input" : t.streaming === "text" ? "writing" : t.streaming === "thought" || t.firstChunkT === null ? "thinking" : "working";
  }
  return { open, n: t.n, startT: t.startT, endT: t.endT, out: v.out, think: v.think, estimated: v.estimated, thinkEstimated: v.thinkEstimated, rate: turnTokensPerSec(t, s.lastT, s), state, tool };
}

export type EffortTier = "low" | "medium" | "high" | "xhigh";

export interface EffortSpec {
  tier: EffortTier;
  bars: 1 | 2 | 3 | 4;
  label: string;
  shortLabel: string;
  budgetTokens: number;
  budgetLabel: string;
  wireProtocol: string;
  billingNote: string;
  latencyNote: string;
  compactionNote: string;
}

const EFFORT_SPECS: Record<EffortTier, Omit<EffortSpec, "wireProtocol">> = {
  low: {
    tier: "low",
    bars: 1,
    label: "Low effort",
    shortLabel: "Low",
    budgetTokens: 4096,
    budgetLabel: "≤ 4k think tok",
    billingNote: "Minimal output-token burn (~1–3% of turn budget)",
    latencyNote: "Fastest first token (~0.4–1.2s TTFT); direct tool dispatch",
    compactionNote: "Light context footprint; rarely triggers thinking-block trim",
  },
  medium: {
    tier: "medium",
    bars: 2,
    label: "Medium effort",
    shortLabel: "Med",
    budgetTokens: 16384,
    budgetLabel: "≤ 16k think tok",
    billingNote: "Standard output-token rate; balanced 5h session bar usage",
    latencyNote: "Balanced first token (~1.2–3.0s TTFT); multi-step verification",
    compactionNote: "Older thought blocks cleared at compaction (clear_thinking_20251015)",
  },
  high: {
    tier: "high",
    bars: 3,
    label: "High effort",
    shortLabel: "High",
    budgetTokens: 31999,
    budgetLabel: "≤ 32k think tok",
    billingNote: "Thinking tokens billed as output tokens; higher 5h & weekly bar draw",
    latencyNote: "Deep pre-tool synthesis (~3–8s TTFT); architecture & root-cause analysis",
    compactionNote: "High thought-token deposit; auto-cleared across turn horizons",
  },
  xhigh: {
    tier: "xhigh",
    bars: 4,
    label: "Max / xHigh effort",
    shortLabel: "xHigh",
    budgetTokens: 63999,
    budgetLabel: "≤ 64k think tok",
    billingNote: "Heavy 5h & weekly bar consumption (every thought token = 1 output token)",
    latencyNote: "Extended internal search (8–20s+ TTFT before first visible chunk)",
    compactionNote: "Aggressive thought deposit; pruned first on context compaction",
  },
};

export function detectEffortTier(
  routeId?: string | null,
  modelLabel?: string | null,
  reported?: string | null,
): EffortTier {
  const raw = `${reported ?? ""} ${routeId ?? ""} ${modelLabel ?? ""}`.toLowerCase();
  if (/\b(xhigh|max|ultra)\b|[-_(]xhigh\b/.test(raw)) return "xhigh";
  if (/\beffort\s+high\b|[-_(]high\b|^high$/.test(raw)) return "high";
  if (/\beffort\s+medium\b|[-_(]medium\b|^medium$/.test(raw)) return "medium";
  if (/\beffort\s+low\b|[-_(]low\b|^low$/.test(raw)) return "low";
  if (/opus|astra|gpt-6|o3|grok-4/.test(raw)) return "high";
  if (/haiku|flash|mini/.test(raw)) return "low";
  return "medium";
}

export function effortSpecOf(agent: string | null | undefined, tier: EffortTier): EffortSpec {
  const base = EFFORT_SPECS[tier];
  const ag = (agent ?? "").toLowerCase();
  let wireProtocol: string;
  if (ag === "claude") {
    wireProtocol = `thinking: { type: "enabled", budget_tokens: ${base.budgetTokens} }`;
  } else if (ag === "codex") {
    wireProtocol = `turn/start · reasoningEffort: "${tier}" (-c model_reasoning_effort=${tier})`;
  } else {
    wireProtocol = `ACP session/set_config_option · configId: "reasoning_effort", value: "${tier}"`;
  }
  return { ...base, wireProtocol };
}

export type LivePhase = "starting" | WorkingState;

export interface LiveStagePill {
  id: "think" | "tools" | "edits" | "write";
  step: string;
  label: string;
  status: "idle" | "active" | "done";
  meta: string;
}

export interface LiveToolActivity {
  n: number;
  kind: string;
  verb: string;
  title: string;
  target: string;
  status: ToolStatus;
  outputTail: string | null;
}

export interface LiveActivityView {
  open: boolean;
  turnN: number;
  phase: LivePhase;
  startT: number;
  endT: number | null;
  out: number;
  think: number;
  estimated: boolean;
  thinkEstimated: boolean;
  rate: number | null;
  headline: string;
  subline: string | null;
  thoughtPreview: string | null;
  activeTool: LiveToolActivity | null;
  toolCount: number;
  editFiles: number;
  editAdded: number;
  editRemoved: number;
  stages: LiveStagePill[];
}

const TOOL_VERB: Record<string, string> = {
  thought: "Thought",
  think: "Thought",
  read: "Read",
  edit: "Edit",
  search: "Search",
  run: "Run",
  fetch: "Fetch",
  other: "Tool",
};

function compactTokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(Math.round(n));
}

function lastLines(text: string, maxLines = 2, maxChars = 160): string | null {
  const lines = text
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter(Boolean);
  if (!lines.length) return null;
  const joined = lines.slice(-maxLines).join(" · ");
  return joined.length > maxChars ? `${joined.slice(0, maxChars - 1)}…` : joined;
}

/** Rich in-frame coding-agent phase transition view for the latest/active turn. */
export function liveActivityOf(s: SessionState | undefined, streaming = false): LiveActivityView | null {
  if (!s || s.turns.length === 0) {
    if (!streaming) return null;
    return {
      open: true,
      turnN: 1,
      phase: "starting",
      startT: 0,
      endT: null,
      out: 0,
      think: 0,
      estimated: false,
      thinkEstimated: false,
      rate: null,
      headline: "Initializing coding agent turn…",
      subline: "Connecting stream and preparing context window",
      thoughtPreview: null,
      activeTool: null,
      toolCount: 0,
      editFiles: 0,
      editAdded: 0,
      editRemoved: 0,
      stages: [
        { id: "think", step: "01", label: "Reason", status: "active", meta: "starting…" },
        { id: "tools", step: "02", label: "Tools", status: "idle", meta: "0 steps" },
        { id: "edits", step: "03", label: "Diffs", status: "idle", meta: "no edits" },
        { id: "write", step: "04", label: "Output", status: "idle", meta: "waiting" },
      ],
    };
  }

  const w = workingOf(s);
  if (!w) return null;
  const t = s.turns[s.turns.length - 1];
  const open = w.open || streaming;

  let thoughtCount = 0;
  let latestThought = "";
  let toolCount = 0;
  let runningToolRow: TraceRow | null = null;
  let lastToolRow: TraceRow | null = null;
  let hasAgentText = false;

  for (let i = 0; i < s.items.length; i++) {
    const it = s.items[i];
    if (it.turn !== t.n) continue;
    if (it.k === "agent" && it.text.trim().length > 0) hasAgentText = true;
    if (it.k === "trace") {
      for (let j = 0; j < it.rows.length; j++) {
        const r = it.rows[j];
        if (r.kind === "thought") {
          thoughtCount++;
          if (r.title.trim()) latestThought = r.title;
        } else {
          toolCount++;
          lastToolRow = r;
          if (r.endMs === null) runningToolRow = r;
        }
      }
    }
  }

  const fileEntries = Object.values(t.files);
  const editFiles = fileEntries.length;
  const editAdded = fileEntries.reduce((a, f) => a + f.added, 0);
  const editRemoved = fileEntries.reduce((a, f) => a + f.removed, 0);

  const isStarting = open && t.firstChunkT === null && toolCount === 0 && thoughtCount === 0 && w.out === 0 && w.think === 0 && s.pending.length === 0;
  const phase: LivePhase = isStarting ? "starting" : w.state;

  const thoughtPreview = lastLines(latestThought, 1, 140);
  const focalTool = runningToolRow ?? lastToolRow;
  const activeTool: LiveToolActivity | null = focalTool
    ? {
        n: focalTool.n,
        kind: focalTool.kind,
        verb:
          focalTool.kind === "edit" && focalTool.diff && focalTool.diff.removed === 0 && focalTool.diff.lines.every((l) => l.kind === "add")
            ? "Create"
            : TOOL_VERB[focalTool.kind] ?? focalTool.kind,
        title: focalTool.title || focalTool.kind,
        target: focalTool.target || focalTool.title || focalTool.kind,
        status: focalTool.status,
        outputTail: lastLines(focalTool.output, 2, 160),
      }
    : null;

  const pending = s.pending[s.pending.length - 1] ?? null;

  let headline: string;
  let subline: string | null = null;
  switch (phase) {
    case "starting":
      headline = "Starting turn · waiting for first agent token…";
      subline = "Dispatching prompt to model runtime";
      break;
    case "thinking":
      headline = thoughtPreview ?? "Reasoning through prompt and planning steps…";
      subline = w.think > 0 ? `Streaming internal reasoning (${w.thinkEstimated ? "≈" : ""}${compactTokens(w.think)} tokens)` : "Evaluating context & tools";
      break;
    case "tool_input":
      headline = activeTool ? `Preparing ${activeTool.verb.toLowerCase()} payload · ${activeTool.target}` : "Writing tool call arguments…";
      subline = `Streaming structured tool parameters (${w.estimated ? "≈" : ""}${compactTokens(w.out)} tokens)`;
      break;
    case "tool":
      headline = activeTool ? `${activeTool.verb} · ${activeTool.target}` : `Running ${w.tool ?? "tool"}…`;
      subline = activeTool?.outputTail ?? (activeTool && activeTool.title !== activeTool.target ? activeTool.title : "Executing tool step in workspace");
      break;
    case "needs_you":
      headline = pending ? `${permissionVerb(pending.tool)} · ${pending.title}` : "Waiting for your approval to continue";
      subline = "Approve or deny in the permission bar below";
      break;
    case "writing":
      headline = "Streaming response into transcript…";
      subline = w.rate != null ? `Generating at ${w.estimated ? "≈" : ""}${Math.round(w.rate)} tok/s` : null;
      break;
    case "working":
      headline = activeTool ? `Completed ${activeTool.verb.toLowerCase()} · advancing to next step…` : "Working on next turn step…";
      subline = toolCount > 0 ? `${toolCount} tool ${toolCount === 1 ? "step" : "steps"} executed this turn` : null;
      break;
    case "stopped":
      headline = `Turn ${ String(t.n).padStart(2, "0") } stopped`;
      subline = null;
      break;
    case "error":
      headline = `Turn ${ String(t.n).padStart(2, "0") } ended with an error`;
      subline = null;
      break;
    case "done":
    default:
      headline = `Turn ${ String(t.n).padStart(2, "0") } complete`;
      subline = null;
      break;
  }

  const thinkStatus: "idle" | "active" | "done" =
    phase === "thinking" || phase === "starting" ? "active" : w.think > 0 || thoughtCount > 0 ? "done" : "idle";
  const toolsStatus: "idle" | "active" | "done" =
    phase === "tool" || phase === "tool_input" || phase === "needs_you" ? "active" : toolCount > 0 ? "done" : "idle";
  const editsStatus: "idle" | "active" | "done" =
    phase === "tool" && activeTool?.kind === "edit" ? "active" : editFiles > 0 ? "done" : "idle";
  const writeStatus: "idle" | "active" | "done" =
    phase === "writing" ? "active" : hasAgentText || (!open && w.out > 0) ? "done" : "idle";

  const stages: LiveStagePill[] = [
    {
      id: "think",
      step: "01",
      label: "Reason",
      status: thinkStatus,
      meta:
        w.think > 0
          ? `${w.thinkEstimated ? "≈" : ""}${compactTokens(w.think)} tok`
          : thoughtCount > 0
            ? `${thoughtCount} step${thoughtCount > 1 ? "s" : ""}`
            : thinkStatus === "active"
              ? "thinking…"
              : "–",
    },
    {
      id: "tools",
      step: "02",
      label: "Tools",
      status: toolsStatus,
      meta:
        phase === "tool" && activeTool
          ? `${activeTool.verb} #${String(activeTool.n).padStart(2, "0")}`
          : phase === "tool_input"
            ? "drafting…"
            : phase === "needs_you"
              ? "approval"
              : toolCount > 0
                ? `${toolCount} step${toolCount > 1 ? "s" : ""}`
                : "0 steps",
    },
    {
      id: "edits",
      step: "03",
      label: "Diffs",
      status: editsStatus,
      meta: editFiles > 0 ? `+${editAdded} −${editRemoved} · ${editFiles}f` : editsStatus === "active" ? "editing…" : "0 files",
    },
    {
      id: "write",
      step: "04",
      label: "Output",
      status: writeStatus,
      meta:
        phase === "writing" && w.rate != null
          ? `${w.estimated ? "≈" : ""}${Math.round(w.rate)} tok/s`
          : w.out > 0
            ? `${w.estimated ? "≈" : ""}${compactTokens(w.out)} tok`
            : writeStatus === "active"
              ? "writing…"
              : "–",
    },
  ];

  return {
    open,
    turnN: t.n,
    phase,
    startT: t.startT,
    endT: t.endT,
    out: w.out,
    think: w.think,
    estimated: w.estimated,
    thinkEstimated: w.thinkEstimated,
    rate: w.rate,
    headline,
    subline,
    thoughtPreview,
    activeTool,
    toolCount,
    editFiles,
    editAdded,
    editRemoved,
    stages,
  };
}

/** Plain-language request title: what the agent wants to do. */
export function permissionVerb(tool: string): string {
  switch (tool) {
    case "run": case "bash": case "shell": case "command": return "Wants to run a command";
    case "edit": case "write": return "Wants to edit a file";
    case "read": return "Wants to read a file";
    case "fetch": return "Wants to fetch a URL";
    default: return `Wants to use ${tool}`;
  }
}

export function sessionEventCounts(s: SessionState): [string, number][] {
  return Object.entries(s.counts).sort((a, b) => b[1] - a[1]);
}
