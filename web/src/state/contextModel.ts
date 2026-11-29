// The Context window's view model: what the page draws, computed from a ContextView. Pure functions, no React.
import type { ContextPoint, ContextSnapshot, ContextView } from "../api/types";

/** What a row of the stack is, for its colour: the agent's own system part, MCP, the user's configuration (memory,
 *  agents, skills), the conversation, or one undivided "in context" figure (an agent with no breakdown). */
export type RowKind = "sys" | "mcp" | "cfg" | "msg" | "ctx";
export interface StackRow {
  id: string; label: string; tokens: number; pctWindow: number; group: "base" | "messages"; kind: RowKind;
  /** Drawn to scale from the agent's split, not reported as such (the split did not add up to its total): shown with ≈. */
  est?: boolean;
}
export interface ToolRow { label: string; calls: number; tokens: number; /** tokens are muster's estimate, not the agent's */ est: boolean }
export interface Trim { turn: number; drop: number; total: number; /** its point's index in the series (a turn has a point per API call) */ at: number }
export interface McpServer { name: string; status: string; tools: number; tokens: number }

export interface ContextModel {
  turn: number | null;
  total: number;
  max: number;
  /** The agent's compaction threshold, or null when it does not report one (no line is drawn then). */
  threshold: number | null;
  /** Where the compaction line sits, 0..1 of the window; null with no threshold. */
  compactAt: number | null;
  compaction: boolean;
  /** Section ids the agent did not report (ContextView.not_reported); each section says so in its own body. */
  notReported: Set<string>;
  /** Whether any tool has tokens (Claude's tools_by_type, or muster's estimates); false: the tokens column says not reported. */
  hasToolTokens: boolean;
  /** The tool tokens are muster's estimates (the agent reports none per tool): shown with "≈". */
  toolTokensEst: boolean;
  /** Rows of the used stack, bottom to top. Empty when the agent gives no breakdown. */
  stack: StackRow[];
  messagesRows: StackRow[];
  messagesTotal: number;
  deferred: { id: string; label: string; tokens: number }[];
  buffer: number;
  kpis: { used: number; pctWindow: number | null; cacheRead: number | null; toCompaction: number | null; toolCalls: number | null; mcpConnected: number | null; mcpTotal: number | null; mcpLive: boolean };
  tools: ToolRow[];
  toolsTokens: number;
  mcp: {
    status: { connected: number; needsAuth: number; pending: number; used: number; configured: number; failed: number; other: number };
    total: number;
    inContext: number;
    loaded: number;
    instructions: number;
    deferred: number;
    connectedTools: number;
    /** false: no MCP token figure at all (not reported, or none loaded and none deferred): the tokens say so. */
    hasTokens: boolean;
    /** Whether any server carries its own token figure (else the server list counts tools only). */
    serverTokens: boolean;
    top: McpServer[];
    /** Every server, most tokens first, then most tools, then the connected ones. */
    all: McpServer[];
  };
  memory: ContextSnapshot["memory_files"];
  skills: ContextSnapshot["skills"];
  agents: ContextSnapshot["agents"];
  commands: ContextSnapshot["slash_commands"];
  series: ContextPoint[];
  /** How many turns the series covers (it can carry several points per turn, one per model call). */
  turns: number;
  trims: Trim[];
}

/** Where a section's numbers came from (contract C2, `origins` on the view): a quiet note on its panel. */
export type Origin = "agent" | "muster" | "none";
export type Origins = Partial<Record<string, Origin>>;

/** The view's per-section origins when the server sends them (newer servers); undefined otherwise. */
export const originsOf = (v: ContextView | null): Origins | undefined => {
  const o = (v as { origins?: unknown } | null)?.origins;
  return o && typeof o === "object" && !Array.isArray(o) ? (o as Origins) : undefined;
};

/** The note for one origin: "from Codex", "Muster estimate", "not reported by Codex"; null without an origin. */
export function sourceNote(o: Origin | string | undefined, who: string): string | null {
  if (o === "agent") return `from ${who}`;
  if (o === "muster") return "Muster estimate";
  if (o === "none") return `not reported by ${who}`;
  return null;
}

/** One note for a panel fed by several sections: the shared one, or both kinds joined ("from Grok + Muster estimate"). */
export function panelNote(origins: Origins | undefined, keys: string[], who: string): string | null {
  if (!origins) return null;
  const seen = [...new Set(keys.map((k) => origins[k]).filter((o): o is Origin => o === "agent" || o === "muster" || o === "none"))];
  if (seen.length === 0) return null;
  if (seen.length === 1) return sourceNote(seen[0], who);
  const has = (o: Origin) => seen.includes(o);
  return [has("agent") ? `from ${who}` : null, has("muster") ? "Muster estimate" : null].filter(Boolean).join(" + ") || null;
}

const STACK_ORDER = ["system_prompt", "system_tools", "mcp_tools", "mcp_instructions", "custom_agents", "memory_files", "skills"];
const KIND: Record<string, RowKind> = { system_prompt: "sys", system_tools: "sys", mcp_tools: "mcp", mcp_instructions: "mcp", in_context: "ctx" };
const kindOf = (id: string, group: "base" | "messages"): RowKind => (group === "messages" ? "msg" : KIND[id] ?? (id.startsWith("mcp") ? "mcp" : "cfg"));
/** A message split within this share of the agent's Messages total is drawn as reported; further off, to scale. */
const SPLIT_SLACK = 0.1;
const LABELS: Record<string, string> = { in_context: "In context", mcp_tools: "MCP tools loaded", mcp_instructions: "MCP instructions", memory_files: "Memory files" };

/** The key an agent uses for a server inside tool names: every character outside [A-Za-z0-9_-] becomes "_"
 *  (Claude Code: "claude.ai Claude Data" -> "claude_ai_Claude_Data"). */
export const mcpKey = (server: string): string => server.replace(/[^A-Za-z0-9_-]/g, "_");

/** "mcp__openalex__openalex_search_entities" -> "MCP · openalex"; any other tool keeps its name. With the
 *  session's servers, the label uses the server's own name ("MCP · claude.ai Claude Data"). */
export function mcpToolLabel(name: string, servers: { name: string }[] = []): string {
  const m = /^mcp__(.+?)__/.exec(name);
  if (!m) return name;
  const s = servers.find((x) => mcpKey(x.name) === m[1]);
  return `MCP · ${s ? s.name : m[1]}`;
}

/** A share of the window as the design writes it: "<0.1%", "1.2%", "13%". */
export function pctText(p: number): string {
  if (p < 0.05) return "<0.1%";
  if (p < 10) return `${+p.toFixed(1)}%`;
  return `${Math.round(p)}%`;
}

/** The largest token figure the page believes (a trillion): anything above is clamped, so no figure can size a loop or a bar. */
export const MAX_TOKENS = 1e12;
/** The most growth points the page keeps (the latest ones). */
export const MAX_POINTS = 1000;
const MAX_ROWS = 500;

/** A server number made safe: NaN, a non-number or a negative is 0; above MAX_TOKENS is MAX_TOKENS. */
export const sane = (x: unknown): number => (typeof x === "number" && Number.isFinite(x) && x > 0 ? Math.min(x, MAX_TOKENS) : 0);

/** Axis ticks from 0 to just above `max`: a step of 1, 2, 2.5, 5 x 10^n chosen from the magnitude, so never more than 6 ticks at any size. */
export function niceTicks(max: number): number[] {
  const m = typeof max === "number" && !Number.isNaN(max) ? Math.min(max, MAX_TOKENS) : 0;
  if (!(m > 0)) return [0, 1];
  const raw = m / 4;
  const mag = 10 ** Math.floor(Math.log10(raw));
  let step = 10 * mag;
  for (const k of [1, 2, 2.5, 5]) if (k * mag >= raw) { step = k * mag; break; }
  const n = Math.min(6, Math.max(1, Math.ceil(m / step - 1e-9)));
  return Array.from({ length: n + 1 }, (_, i) => i * step);
}

/**
 * A ContextView with every number made safe and bounded in count. History (the series) is bounded by sane() only: a window
 * that changed (1M, then 200k) must not rewrite what an earlier turn held. Only the CURRENT figures (latest total, threshold)
 * are capped at the current window, because the memory map draws them inside it.
 */
function cleanView(v: ContextView, fallbackMax?: number | null): ContextView {
  const l = v.latest;
  const max = sane(l?.max) || sane(fallbackMax);
  const cap = (x: unknown) => { const n = sane(x); return max > 0 ? Math.min(n, max) : n; };
  const series = (Array.isArray(v.series) ? v.series : []).slice(-MAX_POINTS).map((p) => ({
    ...p, turn: sane(p.turn), total: sane(p.total), cache_read: p.cache_read == null ? null : sane(p.cache_read),
  }));
  if (!l) return { ...v, series };
  const cleanCount = <T extends { tokens: number }>(r: T): T => ({ ...r, tokens: sane(r.tokens) });
  return {
    ...v,
    series,
    latest: {
      ...l,
      turn: sane(l.turn),
      total: cap(l.total), max,
      autocompact_threshold: l.autocompact_threshold == null ? null : cap(l.autocompact_threshold),
      categories: l.categories.slice(0, MAX_ROWS).map(cleanCount),
      memory_files: l.memory_files.slice(0, MAX_ROWS).map(cleanCount),
      mcp: {
        servers: l.mcp.servers.slice(0, MAX_ROWS).map((x) => ({ ...x, tools: sane(x.tools), tokens: sane(x.tokens) })),
        tokens_loaded: sane(l.mcp.tokens_loaded), tokens_instructions: sane(l.mcp.tokens_instructions), tokens_deferred: sane(l.mcp.tokens_deferred),
      },
      agents: l.agents ? { count: sane(l.agents.count), tokens: sane(l.agents.tokens) } : null,
      skills: l.skills ? { count: sane(l.skills.count), tokens: sane(l.skills.tokens) } : null,
      slash_commands: l.slash_commands ? { count: sane(l.slash_commands.count), tokens: sane(l.slash_commands.tokens) } : null,
      messages: {
        ...l.messages,
        tool_calls: sane(l.messages.tool_calls), tool_results: sane(l.messages.tool_results), attachments: sane(l.messages.attachments),
        assistant: sane(l.messages.assistant), user: sane(l.messages.user), other: sane(l.messages.other),
        tools_by_type: l.messages.tools_by_type.slice(0, MAX_ROWS).map(cleanCount),
        attachments_by_type: l.messages.attachments_by_type.slice(0, MAX_ROWS).map(cleanCount),
      },
      tool_calls: l.tool_calls.slice(0, MAX_ROWS).map((c) => ({ ...c, calls: sane(c.calls), call_tokens: sane(c.call_tokens), result_tokens: sane(c.result_tokens) })),
    },
  };
}

/** Heights for rows of these tokens that add up to `total`; a small row keeps `min` and the others share the rest. */
export function rowHeights(tokens: number[], total: number, min: number): number[] {
  const fixed = new Array<boolean>(tokens.length).fill(false);
  let k = 0;
  for (let guard = 0; guard <= tokens.length; guard++) {
    const free = tokens.reduce((a, t, i) => a + (fixed[i] ? 0 : t), 0);
    const room = total - min * fixed.filter(Boolean).length;
    k = free > 0 ? room / free : 0;
    let changed = false;
    tokens.forEach((t, i) => { if (!fixed[i] && t * k < min) { fixed[i] = true; changed = true; } });
    if (!changed) break;
  }
  return tokens.map((t, i) => (fixed[i] ? min : t * k));
}

/** Label positions: as close to each row's centre as they can be, `gap` apart, kept inside top..bottom, in order. */
export function layoutLabels(centers: number[], gap: number, top: number, bottom: number): number[] {
  const y: number[] = [];
  centers.forEach((c, i) => { y.push(i === 0 ? Math.max(c, top) : Math.max(c, y[i - 1] + gap)); });
  const n = y.length;
  if (n && y[n - 1] > bottom) {
    y[n - 1] = bottom;
    for (let i = n - 2; i >= 0; i--) y[i] = Math.min(y[i], y[i + 1] - gap);
  }
  return y;
}

/** Token counts as the design writes them in tables: 31.0k, 0.45k, 134k (one decimal below 100k, none above). */
export function tk(n: number): string {
  if (n >= 1_000_000) return `${+(n / 1_000_000).toFixed(2)}M`;
  if (n >= 100_000) return `${Math.round(n / 1000)}k`;
  if (n >= 1000) return `${(n / 1000).toFixed(1)}k`;
  if (!(n > 0)) return "0";
  if (n < 5) return "<0.01k";
  return `${+(n / 1000).toFixed(2)}k`;
}

const sum = (xs: number[]) => xs.reduce((a, b) => a + b, 0);
const RANK: Record<string, number> = { connected: 0, used: 1, pending: 2, "needs-auth": 3, configured: 4, failed: 5 };
const rank = (status: string) => RANK[status] ?? 6;

export function contextModel(raw: ContextView, fallbackMax?: number | null): ContextModel | null {
  const v = cleanView(raw, fallbackMax);
  const l = v.latest;
  const last = v.series.length ? v.series[v.series.length - 1] : null;
  const max = l?.max || sane(fallbackMax);
  // the current total sits inside the current window (the memory map draws it there); history is not capped
  const total0 = l?.total ?? last?.total;
  if (total0 == null) return null;
  const total = max > 0 ? Math.min(total0, max) : total0;
  // auto-compaction switched off by the agent: no compaction point, whatever threshold it also reports
  const threshold = l?.autocompact_enabled === false ? null : l?.autocompact_threshold ?? null;
  const w = (t: number) => (max > 0 ? (t * 100) / max : 0);

  const cats = l?.categories ?? [];
  const byId = new Map(cats.map((c) => [c.id, c]));
  const row = (id: string, label: string, tokens: number, group: "base" | "messages", est = false): StackRow => ({ id, label, tokens, pctWindow: w(tokens), group, kind: kindOf(id, group), ...(est ? { est } : {}) });
  const used = cats.filter((c) => c.kind === "used");
  const base: StackRow[] = [];
  for (const id of STACK_ORDER) { const c = byId.get(id); if (c && c.kind === "used" && c.tokens > 0) base.push(row(id, LABELS[id] ?? c.name, c.tokens, "base")); }
  for (const c of used) if (c.id !== "messages" && !STACK_ORDER.includes(c.id) && c.tokens > 0) base.push(row(c.id, LABELS[c.id] ?? c.name, c.tokens, "base"));

  let messagesRows: StackRow[] = [];
  const msg = l?.messages;
  if (msg) {
    const parts: [string, string, number][] = [
      ["user", "User", msg.user], ["assistant", "Assistant", msg.assistant], ["tool_calls", "Tool calls", msg.tool_calls],
      ["tool_results", "Tool results", msg.tool_results], ["attachments", "Attachments", msg.attachments], ["other", "Other", msg.other],
    ];
    const kept = parts.filter(([, , t]) => t > 0);
    const split = sum(kept.map(([, , t]) => t));
    const real = byId.get("messages")?.kind === "used" ? byId.get("messages")!.tokens : 0;
    // The agent's Messages total is what the context holds (it adds up with the other categories to the total). Claude's
    // split of it is counted another way and can be far off (seen: 80.6k of attachments in 13.1k of Messages); then the
    // parts are drawn to scale inside the real total and marked ≈, so the stack still adds up to what is used.
    const off = real > 0 && split > 0 && Math.abs(split - real) > real * SPLIT_SLACK;
    messagesRows = kept.map(([id, label, t]) => (off ? row(id, label, (t * real) / split, "messages", true) : row(id, label, t, "messages")));
  }
  const msgCat = byId.get("messages");
  if (messagesRows.length === 0 && msgCat && msgCat.tokens > 0) messagesRows = [row("messages", "Messages", msgCat.tokens, "messages")];
  const stack = [...base, ...messagesRows];

  const servers = l?.mcp.servers ?? [];
  const status = { connected: 0, needsAuth: 0, pending: 0, used: 0, configured: 0, failed: 0, other: 0 };
  for (const s of servers) {
    if (s.status === "connected") status.connected++;
    else if (s.status === "needs-auth") status.needsAuth++;
    else if (s.status === "pending") status.pending++;
    else if (s.status === "used") status.used++;
    else if (s.status === "configured") status.configured++;
    else if (s.status === "failed") status.failed++;
    else status.other++;
  }

  const calls = l?.tool_calls ?? [];
  const toks = l?.messages.tools_by_type ?? [];
  const agg = new Map<string, ToolRow>();
  // Muster can fill both the in-context message breakdown and the session-wide call estimates.
  // Prefer the call estimates for session totals unless the breakdown came from the agent.
  const hasBreakdown = toks.some((t) => t.tokens > 0);
  const hasCallEstimates = calls.some((c) => c.est && (c.call_tokens ?? 0) + (c.result_tokens ?? 0) > 0);
  const useCallEstimates = hasCallEstimates && (!hasBreakdown || v.origins?.tools !== "agent");
  const est = useCallEstimates || (hasBreakdown && v.origins?.tools === "muster");
  const bump = (name: string, c: number, t: number) => {
    const label = mcpToolLabel(name, servers);
    const r = agg.get(label) ?? { label, calls: 0, tokens: 0, est };
    r.calls += c; r.tokens += t;
    agg.set(label, r);
  };
  for (const c of calls) bump(c.name, c.calls, useCallEstimates && c.est ? (c.call_tokens ?? 0) + (c.result_tokens ?? 0) : 0);
  if (hasBreakdown && !useCallEstimates) for (const t of toks) bump(t.name, 0, t.tokens);
  const tools = [...agg.values()].sort((a, b) => b.calls - a.calls || b.tokens - a.tokens || a.label.localeCompare(b.label));

  const trims: Trim[] = [];
  v.series.forEach((p, i) => { if (p.trimmed) trims.push({ turn: p.turn, total: p.total, drop: i > 0 ? Math.max(0, v.series[i - 1].total - p.total) : 0, at: i }); });

  return {
    turn: l?.turn ?? last?.turn ?? null,
    total, max, threshold,
    compactAt: threshold != null && max > 0 ? threshold / max : null,
    compaction: threshold != null,
    notReported: new Set(v.not_reported ?? []),
    hasToolTokens: hasBreakdown || useCallEstimates,
    toolTokensEst: est,
    stack,
    messagesRows,
    messagesTotal: sum(messagesRows.map((r) => r.tokens)),
    deferred: cats.filter((c) => c.kind === "deferred").map((c) => ({ id: c.id, label: c.name.replace(/ \(deferred\)$/, ""), tokens: c.tokens })),
    buffer: threshold == null ? 0 : byId.get("autocompact_buffer")?.tokens ?? Math.max(0, max - threshold),
    kpis: {
      used: total,
      pctWindow: max > 0 ? w(total) : null,
      cacheRead: last?.cache_read == null ? null : max > 0 ? Math.min(last.cache_read, max) : last.cache_read,
      toCompaction: max > 0 && threshold != null ? Math.max(0, threshold - total) : null,
      toolCalls: l ? sum(calls.map((c) => c.calls)) : null,
      mcpConnected: l ? status.connected : null,
      mcpTotal: l ? servers.length : null,
      /** The agent reports connection states (Claude); otherwise muster only knows which servers exist. */
      mcpLive: status.connected + status.needsAuth + status.pending > 0,
    },
    tools,
    toolsTokens: sum(tools.map((t) => t.tokens)),
    mcp: {
      status, total: servers.length,
      inContext: (l?.mcp.tokens_loaded ?? 0) + (l?.mcp.tokens_instructions ?? 0),
      loaded: l?.mcp.tokens_loaded ?? 0, instructions: l?.mcp.tokens_instructions ?? 0,
      deferred: l?.mcp.tokens_deferred ?? 0,
      hasTokens: !(v.not_reported ?? []).includes("mcp_tools") && (servers.some((x) => x.tokens > 0) || (l?.mcp.tokens_loaded ?? 0) + (l?.mcp.tokens_instructions ?? 0) + (l?.mcp.tokens_deferred ?? 0) > 0),
      serverTokens: servers.some((x) => x.tokens > 0),
      connectedTools: sum(servers.filter((s) => s.status === "connected").map((s) => s.tools)),
      top: [...servers].sort((a, b) => b.tokens - a.tokens || b.tools - a.tools || a.name.localeCompare(b.name)).slice(0, 8),
      all: [...servers].sort((a, b) => b.tokens - a.tokens || b.tools - a.tools || rank(a.status) - rank(b.status) || a.name.localeCompare(b.name)),
    },
    memory: l?.memory_files ?? [],
    skills: l?.skills ?? null, agents: l?.agents ?? null, commands: l?.slash_commands ?? null,
    series: v.series,
    turns: new Set(v.series.map((p) => p.turn)).size,
    trims,
  };
}
