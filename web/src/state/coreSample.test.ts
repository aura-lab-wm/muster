import { describe, expect, it } from "vitest";
import type { ContextPoint, ContextView } from "../api/types";
import sample from "../fixtures/context-sample.json";
import codexSample from "../fixtures/context-codex-sample.json";
import smallSample from "../fixtures/context-claude-small.json";
import { contextModel } from "./contextModel";
import { barFigures, compactShare, coreSample, fitCache, paceOf, sessionCompactShare, forecast, headline, mcpLedger, notVisible, provOf, rowProv, stripSessions, tapeLayers, type Core } from "./coreSample";
import type { SessionRow } from "./store";
import { coreGeometry } from "./coreGeometry";

const view = sample as unknown as ContextView;
const codex = codexSample as unknown as ContextView;
const small = smallSample as unknown as ContextView;
const core = (v: ContextView): Core => coreSample(contextModel(v)!, v);
const sumOf = (c: Core) => c.layers.reduce((a, l) => a + l.tokens, 0);
const pt = (turn: number, total: number, extra: Partial<ContextPoint> = {}): ContextPoint => ({ turn, t: turn, total, cache_read: null, trimmed: false, ...extra });

/** A Claude view: bedrock 2k + 1k, deposits 3k + 4k, messages on top; `series` as given. */
const claude = (series: ContextPoint[], total: number, over: Partial<ContextView> = {}): ContextView => {
  const l = view.latest!;
  const msgs = total - 10_000;
  return {
    ...view, origins: { total: "agent", window: "agent", compaction: "agent", categories: "agent", memory: "agent", mcp: "agent", skills: "agent", agents: "agent", commands: "agent", tools: "agent", messages: "agent" },
    series,
    latest: {
      ...l, total, max: 1_000_000, autocompact_threshold: 967_000,
      categories: [
        { id: "system_prompt", name: "System prompt", tokens: 2000, kind: "used" },
        { id: "system_tools", name: "System tools", tokens: 1000, kind: "used" },
        { id: "memory_files", name: "Memory files", tokens: 3000, kind: "used" },
        { id: "skills", name: "Skills", tokens: 4000, kind: "used" },
        { id: "messages", name: "Messages", tokens: msgs, kind: "used" },
      ],
      messages: { ...l.messages, user: msgs, assistant: 0, tool_calls: 0, tool_results: 0, attachments: 0, other: 0 },
    },
    ...over,
  };
};

describe("the core sample's layers", () => {
  it("add up to the total, bedrock at the bottom, then deposits, then the turns oldest first (the design's sample)", () => {
    const c = core(view);
    expect(sumOf(c)).toBeCloseTo(c.total, 6);
    expect(c.layers.slice(0, 2).map((l) => [l.id, l.kind])).toEqual([["system_prompt", "bedrock"], ["system_tools", "bedrock"]]);
    const kinds = c.layers.map((l) => l.kind);
    expect(kinds.lastIndexOf("bedrock")).toBeLessThan(kinds.indexOf("deposit"));
    expect(kinds.lastIndexOf("deposit")).toBeLessThan(kinds.findIndex((k) => k === "turn" || k === "older"));
    // the turns share exactly what the total leaves above bedrock and deposits (the sample's categories add up to 134 050,
    // its total is 134 000: the total wins, so the column is never taller than what is used)
    const below = c.layers.filter((l) => l.kind === "bedrock" || l.kind === "deposit").reduce((a, l) => a + l.tokens, 0);
    expect(c.layers.filter((l) => l.kind === "turn" || l.kind === "older").reduce((a, l) => a + l.tokens, 0)).toBeCloseTo(134_000 - below, 6);
  });

  it("a fall (trim) folds the older turns into one layer and marks the boundary", () => {
    const c = core(view);
    expect(c.falls.map((f) => [f.turn, f.kind])).toEqual([[7, "trim"], [15, "trim"], [23, "trim"]]);
    const older = c.layers.filter((l) => l.kind === "older");
    expect(older).toHaveLength(1);
    expect(older[0].fall?.turn).toBe(23);
    // the trimmed turn is part of what the trim kept (its part before the trim went into it)
    expect(older[0].turns).toEqual([1, 23]);
    // after the last fall, one layer per turn
    expect(c.layers.filter((l) => l.kind === "turn").map((l) => l.turns![0])).toEqual([24]);
  });

  it("a fall without the trim flag is a compaction", () => {
    const v = claude([pt(1, 40_000, { end: true }), pt(2, 90_000, { end: true }), pt(3, 25_000, { end: true }), pt(4, 30_000, { end: true })], 30_000);
    const c = core(v);
    expect(c.falls).toEqual([{ turn: 3, drop: 65_000, kind: "compaction" }]);
    // turn 3's call already holds the compaction: turns 1–3 are what it kept
    expect(c.layers.find((l) => l.kind === "older")).toMatchObject({ label: "Turns 1–3", turns: [1, 3] });
    expect(sumOf(c)).toBeCloseTo(30_000, 6);
  });

  it("per-call points: each turn's layer is its growth from the previous turn's end", () => {
    const v = claude([pt(1, 12_000, { call: 1 }), pt(1, 14_000, { call: 2 }), pt(1, 15_000, { call: 3, end: true }), pt(2, 18_000, { call: 1 }), pt(2, 25_000, { call: 2, end: true })], 25_000);
    const c = core(v);
    expect(c.layers.filter((l) => l.kind === "turn").map((l) => [l.label, Math.round(l.tokens)])).toEqual([["Turn 1", 5000], ["Turn 2", 10_000]]);
    expect(c.layers.every((l) => l.prov === "measured")).toBe(true);
    expect(sumOf(c)).toBeCloseTo(25_000, 6);
  });

  it("per-call totals that disagree with the agent's own total are scaled to it and marked as estimates", () => {
    const v = claude([pt(1, 20_000, { end: true }), pt(2, 40_000, { end: true })], 25_000);
    const c = core(v);
    const turns = c.layers.filter((l) => l.kind === "turn");
    expect(turns.map((l) => Math.round(l.tokens))).toEqual([5000, 10_000]);
    expect(turns.every((l) => l.prov === "estimate")).toBe(true);
    expect(sumOf(c)).toBeCloseTo(25_000, 6);
  });

  it("no series (an agent that reports no context per call): the turns are one layer, as the messages' source says", () => {
    const l = view.latest!;
    const v: ContextView = {
      ...view, origin: "muster", series: [], turn_tools: [{ turn: 1, calls: 0, mcp_calls: 0 }, { turn: 2, calls: 13, mcp_calls: 0 }],
      origins: { total: "muster", window: "none", compaction: "none", categories: "muster", memory: "muster", mcp: "muster", skills: "muster", agents: "muster", commands: "muster", tools: "muster", messages: "muster" },
      latest: { ...l, turn: 2, total: 23_315, max: 0, autocompact_threshold: null, categories: [
        { id: "memory_files", name: "Memory files", tokens: 8771, kind: "used" }, { id: "skills", name: "Skills", tokens: 6630, kind: "used" },
        { id: "custom_agents", name: "Custom agents", tokens: 50, kind: "used" }, { id: "messages", name: "Messages", tokens: 7864, kind: "used" },
      ] },
    };
    const c = core(v);
    expect(c.layers.at(-1)).toMatchObject({ label: "Turns 1–2", kind: "turn", prov: "estimate" });
    expect(Math.round(c.layers.at(-1)!.tokens)).toBe(7864);
    expect(c.measured).toBe(0);
    expect(c.turnsLeft).toBeNull();
    expect(sumOf(c)).toBeCloseTo(23_315, 6);
  });

  it("an agent with no split (Codex): one unsplit start layer from muster; its turn, derived from it, is an estimate", () => {
    const l = codex.latest!;
    const v: ContextView = {
      ...codex, series: [pt(1, 24_993, { end: true, cache_read: 13_312 })],
      origins: { total: "agent", window: "agent", compaction: "muster", categories: "muster", memory: "muster", mcp: "muster", skills: "muster", agents: "none", commands: "muster", tools: "muster", messages: "muster" },
      latest: { ...l, total: 24_993, max: 258_400, autocompact_threshold: 244_800, categories: [
        { id: "messages", name: "Messages", tokens: 35, kind: "used" }, { id: "unattributed", name: "Unattributed", tokens: 24_958, kind: "used" },
        { id: "free_space", name: "Free", tokens: 219_807, kind: "free" },
      ] },
    };
    const c = core(v);
    // the messages are muster's (origins.messages) and derived from an estimated start: the turn is an estimate too
    expect(c.layers.map((l) => [l.kind, l.prov])).toEqual([["start", "estimate"], ["turn", "estimate"]]);
    expect(c.layers[0].label).toBe("Loaded at start, not split");
    expect(sumOf(c)).toBeCloseTo(24_993, 6);
    expect(c.cache).toBe(13_312);
  });

  it("the e2e fixtures add up too, and a turn-0 point is the session's start", () => {
    for (const v of [small, codex]) expect(sumOf(core(v))).toBeCloseTo(contextModel(v)!.total, 6);
    // Codex's fixture: one undivided In context row, so the turns' share is 0 and nothing is invented above it
    expect(core(codex).layers.map((l) => l.kind)).toEqual(["start"]);
  });

  it("a cache read larger than its own call's total is not a figure (never clamped into one)", () => {
    const v = claude([pt(1, 15_000, { end: true, cache_read: 900_000 })], 15_000);
    expect(core(v).cache).toBeNull();
  });
});

describe("solid vs hatched follows the origins exactly", () => {
  it("agent = measured; muster and none = estimate; a row's own ≈ is an estimate whatever its section says", () => {
    expect(provOf("agent", "muster")).toBe("measured");
    expect(provOf("muster", "agent")).toBe("estimate");
    expect(provOf("none", "agent")).toBe("estimate");
    expect(provOf("agent", "agent", true)).toBe("estimate");
  });
  it("without origins (an older server) the view's own origin decides", () => {
    expect(provOf(undefined, "agent")).toBe("measured");
    expect(provOf(undefined, "muster")).toBe("estimate");
  });
  it("each row reads its own section: memory, skills, agents, commands, MCP, the rest from categories", () => {
    const o = { categories: "agent", memory: "muster", skills: "agent", agents: "muster", commands: "agent", mcp: "muster" } as const;
    const got = Object.fromEntries(["system_prompt", "system_tools", "memory_files", "skills", "custom_agents", "slash_commands", "mcp_tools", "mcp_instructions", "unattributed", "anything_else"]
      .map((id) => [id, rowProv({ id }, o, "agent")]));
    expect(got).toEqual({
      system_prompt: "measured", system_tools: "measured", memory_files: "estimate", skills: "measured", custom_agents: "estimate",
      slash_commands: "measured", mcp_tools: "estimate", mcp_instructions: "estimate", unattributed: "measured", anything_else: "measured",
    });
    expect(rowProv({ id: "skills", est: true }, o, "agent")).toBe("estimate");
  });
  it("turn layers follow the total's origin", () => {
    const v = claude([pt(1, 12_000, { end: true }), pt(2, 15_000, { end: true })], 15_000);
    expect(core({ ...v, origins: { ...v.origins, total: "muster" } }).layers.filter((l) => l.kind === "turn").every((l) => l.prov === "estimate")).toBe(true);
    expect(core(v).layers.filter((l) => l.kind === "turn").every((l) => l.prov === "measured")).toBe(true);
  });
});

describe("the forecast and the headline", () => {
  it("turns left from the recent pace; nothing with under 2 turns or no threshold", () => {
    expect(forecast(77_000, 967_000, 20_000)).toBe(44);
    expect(forecast(77_000, null, 20_000)).toBeNull();
    expect(forecast(77_000, 967_000, null)).toBeNull();
    expect(forecast(77_000, 967_000, 0)).toBeNull();
    expect(forecast(980_000, 967_000, 5_000)).toBe(0);
    const one = core(claude([pt(1, 15_000, { end: true })], 15_000));
    expect(one.pace).toBeNull();
    expect(one.turnsLeft).toBeNull();
    // two observed growths (from the session's start point): 5k, then 10k
    const two = core(claude([pt(0, 10_000), pt(1, 15_000, { end: true }), pt(2, 25_000, { end: true })], 25_000));
    expect(two.pace).toBeCloseTo(7500, 6);
    expect(two.turnsLeft).toBe(Math.floor((967_000 - 25_000) / 7500));
  });
  it("the pace is the last 5 single turns, never a folded band", () => {
    const s = [10, 20, 30, 40, 50, 60, 70].map((t, i) => pt(i + 1, 10_000 + t * 1000, { end: true }));
    const c = core(claude(s, 80_000));
    expect(c.pace).toBeCloseTo(10_000, 6);
  });
  it("reads as one line, leaving out what nobody can say", () => {
    expect(headline({ total: 77_000, max: 1_000_000, threshold: 967_000, turnsLeft: 40 })).toEqual({ used: "77k", rest: ["of 1M", "compacts at 967k (97%)", "~40 turns left at this pace"] });
    expect(headline({ total: 61_200, max: 258_400, threshold: null, turnsLeft: null })).toEqual({ used: "61k", rest: ["of 258k"] });
    expect(headline({ total: 23_315, max: 0, threshold: null, turnsLeft: null })).toEqual({ used: "23k", rest: ["in context"] });
    expect(headline({ total: 970_000, max: 1_000_000, threshold: 967_000, turnsLeft: 0 }).rest.at(-1)).toBe("at the compaction line");
  });
});

describe("the MCP ledger", () => {
  const l = view.latest!;
  const v = (servers: { name: string; status: string; tools: number; tokens: number }[], calls: ContextView["latest"] extends infer L ? L extends { tool_calls: infer T } ? T : never : never): ContextView =>
    ({ ...view, latest: { ...l, mcp: { ...l.mcp, servers }, tool_calls: calls } });
  it("counts calls per server (by its key in the tool's name, or the call's own server) and flags the idle ones", () => {
    const g = mcpLedger(v([
      { name: "claude.ai Gmail", status: "connected", tools: 31, tokens: 30_253 },
      { name: "openalex", status: "connected", tools: 5, tokens: 14_135 },
      { name: "docs", status: "configured", tools: 0, tokens: 0 },
      { name: "cloudflare-dex", status: "needs-auth", tools: 0, tokens: 0 },
      { name: "bumble", status: "failed", tools: 0, tokens: 0 },
    ], [
      { name: "mcp__claude_ai_Gmail__search", calls: 3 }, { name: "Bash", calls: 9 }, { name: "read_page", calls: 2, server: "docs" },
    ]));
    expect(g.rows.map((r) => [r.name, r.calls, r.idle])).toEqual([["claude.ai Gmail", 3, false], ["openalex", 0, true], ["docs", 2, false]]);
    expect(g.down).toEqual({ needsAuth: 1, failed: 1, disabled: 0 });
    expect(g).toMatchObject({ called: 2, idle: 1, idleTokens: 14_135 });
  });
  it("credits a call's server key to its displayed server, including a server since disabled", () => {
    const g = mcpLedger(v([
      { name: "My docs", status: "configured", tools: 1, tokens: 10 },
      { name: "old", status: "disabled", tools: 0, tokens: 0 },
    ], [
      { name: "read", server: "My_docs", calls: 2 },
      { name: "mcp__old__read", calls: 1 },
    ]));
    expect(g.rows).toMatchObject([{ name: "My docs", calls: 2, idle: false }]);
    expect(g).toMatchObject({ total: 2, called: 2, idle: 0 });
  });
  it("no servers: an empty ledger", () => {
    expect(mcpLedger(v([], []))).toMatchObject({ rows: [], called: 0, idle: 0 });
  });
});

describe("not visible for the agent", () => {
  it("lists what nobody reports, each once", () => {
    const v: ContextView = { ...codex, origins: { window: "none", compaction: "none", agents: "none" }, not_reported: ["system_prompt", "autocompact", "mcp_tools"] };
    expect(notVisible(v, contextModel(v))).toEqual(["system prompt", "compaction limit", "MCP tool tokens", "window size", "custom agents"]);
    expect(notVisible({ ...view, not_reported: [], origins: undefined }, contextModel(view))).toEqual(["cache reads"].filter(() => view.series.every((p) => p.cache_read == null)));
  });
  it("no series: the per-turn growth is not visible", () => {
    const v: ContextView = { ...view, series: [], not_reported: [] };
    expect(notVisible(v, contextModel(v))).toContain("per-turn growth");
  });
});

describe("the strip of sessions", () => {
  const row = (id: string, status: SessionRow["status"], started: string, ctx: { used: number; size: number } | null = null): SessionRow =>
    ({ id, agent: "claude", build: "standard", route: "r", label: "Claude Code · Haiku", billing: "plan", status, needs_you: false, context: ctx, cost: null, started_at: started, turns: 1 }) as unknown as SessionRow;
  it("live sessions oldest first, the current one even when ended, the ended others left out", () => {
    const s = [row("c", "streaming", "2026-11-17T10:03:00Z"), row("a", "idle", "2026-11-17T10:01:00Z", { used: 77_000, size: 1_000_000 }), row("x", "done", "2026-11-17T09:00:00Z"), row("b", "exited", "2026-11-17T10:02:00Z")];
    const got = stripSessions(s, "b");
    expect(got.map((i) => [i.id, i.live, i.current])).toEqual([["a", true, false], ["b", false, true], ["c", true, false]]);
    expect(got[0].pct).toBeCloseTo(7.7, 6);
    expect(got[2].pct).toBeNull();
  });
  it("switching sessions does not reorder the strip", () => {
    const s = [row("c", "streaming", "2026-11-17T10:03:00Z"), row("a", "idle", "2026-11-17T10:01:00Z")];
    expect(stripSessions(s, "a").map((i) => i.id)).toEqual(stripSessions(s, "c").map((i) => i.id));
  });
});

describe("the session bar", () => {
  it("layers from the agent's own usage reports are measured; the server's bare total is one estimate", () => {
    expect(tapeLayers([{ kind: "base", turn: null, tokens: 9000, live: false }, { kind: "turn", turn: 1, tokens: 400, live: true }], 9400))
      .toEqual([{ kind: "start", turn: null, tokens: 9000, live: false, prov: "measured" }, { kind: "turn", turn: 1, tokens: 400, live: true, prov: "measured" }]);
    expect(tapeLayers([], 23_000)).toEqual([{ kind: "turn", turn: null, tokens: 23_000, live: false, prov: "estimate" }]);
    expect(tapeLayers([], 0)).toEqual([]);
  });
  it("compacts where THIS agent compacts: the view's threshold, else the log's, else nowhere (never a guessed 80%)", () => {
    expect(compactShare(967_000, 1_000_000, 0.8)).toBeCloseTo(0.967, 6);
    expect(compactShare(244_800, 258_400, null)).toBeCloseTo(244_800 / 258_400, 6);
    expect(compactShare(null, 1_000_000, 0.967)).toBeCloseTo(0.967, 6);
    expect(compactShare(null, 1_000_000, null)).toBeNull();
    expect(compactShare(2_000_000, 1_000_000, null)).toBeNull();
  });
});

describe("the collapsed bar's figures", () => {
  it("no compaction point: no label and no 'to compaction' figure (it used to read a fixed 80%)", () => {
    expect(barFigures(88_000, 1_000_000, null, null)).toMatchObject({ toCompaction: null, label: null });
  });
  it("the agent's own point: 967k of 1M at 77k leaves 890k", () => {
    expect(barFigures(77_000, 1_000_000, 11_000, 0.967)).toEqual({ pct: 7.7, cache: 11_000, toCompaction: 890_000, label: "compacts at 97%" });
  });
  it("a cache read above the context is never shown (seen: 169k from cache at 88k of 1M)", () => {
    expect(barFigures(88_000, 1_000_000, 169_000, null).cache).toBeNull();
  });
});

describe("one compaction point everywhere", () => {
  it("the folded bar and the side panel read the session summary's compact_at (Codex reports none in its events)", () => {
    expect(sessionCompactShare({ used: 24_993, size: 258_400, compact_at: 244_800, compact_origin: "muster" }, null)).toBeCloseTo(244_800 / 258_400, 6);
    expect(sessionCompactShare({ used: 76_938, size: 1_000_000, compact_at: 967_000, compact_origin: "agent" }, 0.8)).toBeCloseTo(0.967, 6);
  });
  it("an older server (no field) falls back to the agent's own report in the events; nothing known: null", () => {
    expect(sessionCompactShare({ used: 1, size: 1_000_000 }, 0.967)).toBeCloseTo(0.967, 6);
    expect(sessionCompactShare({ used: 1, size: 1_000_000, compact_at: null }, null)).toBeNull();
    expect(sessionCompactShare(null, null)).toBeNull();
  });
});

// ---- Astra review (PR #21): each case failed on the head it reviewed ------------------------------------------------

describe("review #4: the forecast measures context growth, not rescaled attribution", () => {
  /** Completed totals 40k -> 50k -> 60k, a 90k threshold, an estimated 2k message category. */
  const v = (): ContextView => {
    const l = view.latest!;
    return {
      ...view, origins: { total: "agent", window: "agent", compaction: "agent", categories: "muster", messages: "muster" },
      series: [pt(1, 40_000, { end: true }), pt(2, 50_000, { end: true }), pt(3, 60_000, { end: true })],
      latest: { ...l, total: 60_000, max: 100_000, autocompact_threshold: 90_000, categories: [
        { id: "unattributed", name: "Unattributed", tokens: 58_000, kind: "used" }, { id: "messages", name: "Messages", tokens: 2_000, kind: "used" }] },
    };
  };
  it("pace = the observed growth of completed turns: 10k a turn, 3 turns left", () => {
    const c = core(v());
    expect(c.pace).toBeCloseTo(10_000, 6);
    expect(c.turnsLeft).toBe(3);
  });
  it("no compaction is invented at turn 1 from today's unattributed remainder", () => {
    expect(core(v()).falls).toEqual([]);
  });
  it("a pace never crosses a compaction: growth across a fall is not counted", () => {
    expect(paceOf([pt(1, 40_000, { end: true }), pt(2, 80_000, { end: true }), pt(3, 20_000, { end: true }), pt(4, 30_000, { end: true }), pt(5, 40_000, { end: true })], null)).toBeCloseTo(10_000, 6);
  });
  it("only completed turns count (the running turn's partial growth is not a pace)", () => {
    expect(paceOf([pt(1, 10_000, { end: true }), pt(2, 20_000, { end: true }), pt(3, 21_000, { end: false })], 3)).toBeNull();
    expect(paceOf([pt(1, 10_000, { end: true }), pt(2, 20_000, { end: true }), pt(3, 30_000, { end: true }), pt(4, 31_000, { end: false })], 4)).toBeCloseTo(10_000, 6);
  });
  it("'at the compaction line' only when the total has reached it; under one turn left reads so", () => {
    expect(headline({ total: 89_000, max: 100_000, threshold: 90_000, turnsLeft: 0 }).rest.at(-1)).toBe("<1 turn left at this pace");
    expect(headline({ total: 90_000, max: 100_000, threshold: 90_000, turnsLeft: 0 }).rest.at(-1)).toBe("at the compaction line");
  });
});

describe("review #6: a compaction inside a turn is a fall", () => {
  it("turn 1 ends at 20k, turn 2 reaches 80k and compacts to 30k: the fall is at turn 2", () => {
    const c = core(claude([pt(1, 20_000, { end: true }), pt(2, 50_000, { call: 1 }), pt(2, 80_000, { call: 2 }), pt(2, 30_000, { call: 3, end: true })], 30_000));
    expect(c.falls).toEqual([{ turn: 2, drop: 50_000, kind: "compaction" }]);
    expect(c.layers.some((l) => l.kind === "older" && l.fall?.turn === 2)).toBe(true);
    expect(sumOf(c)).toBeCloseTo(30_000, 6);
  });
});

describe("review #7: a cache figure belongs to its own measurement", () => {
  it("an 80k point with 70k cached beside a 30k breakdown: no cache figure (never '30k read from cache')", () => {
    const c = core(claude([pt(1, 80_000, { end: true, cache_read: 70_000 })], 30_000));
    expect(c.cache).toBeNull();
  });
  it("the same measurement: shown as reported", () => {
    expect(core(claude([pt(1, 30_000, { end: true, cache_read: 20_000 })], 30_000)).cache).toBe(20_000);
  });
});

describe("review #2: switched-off auto-compaction", () => {
  it("a threshold reported with auto-compaction off draws no line and no forecast", () => {
    const v = claude([pt(1, 15_000, { end: true }), pt(2, 25_000, { end: true })], 25_000);
    const off = { ...v, latest: { ...v.latest!, autocompact_enabled: false } };
    const c = core(off);
    expect(c.threshold).toBeNull();
    expect(c.turnsLeft).toBeNull();
  });
});

describe("review #8: the folded bar's layers add up to what it says is used", () => {
  it("segments that add up to more (a stale split) become one layer of what is used; fewer get the rest on the last", () => {
    const seg = (kind: "base" | "turn" | "older", tokens: number, turn: number | null = null) => ({ kind, turn, tokens, live: false });
    expect(tapeLayers([seg("base", 70_000), seg("turn", 10_000, 1)], 10_000)).toEqual([{ kind: "older", turn: null, tokens: 10_000, live: false, prov: "measured" }]);
    expect(tapeLayers([seg("older", 10_000), seg("turn", 2_000, 2)], 14_000).map((l) => l.tokens)).toEqual([10_000, 4_000]);
    expect(tapeLayers([seg("older", 10_000), seg("turn", 4_000, 2)], 14_000).map((l) => [l.kind, l.tokens])).toEqual([["older", 10_000], ["turn", 4_000]]);
  });
});

// ---- Astra review round 2 (on 733fad0): each case failed there ------------------------------------------------------

describe("round 2 / #6: a fall inside ANY turn draws its boundary", () => {
  it("an 80k -> 30k fall inside turn 1: one retained band with its fall, and the column draws the boundary", () => {
    const c = core(claude([pt(1, 50_000, { call: 1 }), pt(1, 80_000, { call: 2 }), pt(1, 30_000, { call: 3, end: true })], 30_000));
    expect(c.falls).toEqual([{ turn: 1, drop: 50_000, kind: "compaction" }]);
    const older = c.layers.filter((l) => l.kind === "older");
    expect(older).toHaveLength(1);
    expect(older[0]).toMatchObject({ label: "Turn 1", turns: [1, 1], fall: { turn: 1 } });
    expect(coreGeometry(c, 640, 372).falls).toHaveLength(1);
  });
  it("a fall inside a later turn draws its boundary too", () => {
    const c = core(claude([pt(1, 20_000, { end: true }), pt(2, 80_000, { call: 1 }), pt(2, 30_000, { call: 2, end: true }), pt(3, 36_000, { end: true })], 36_000));
    expect(coreGeometry(c, 640, 372).falls).toHaveLength(1);
  });
});

describe("round 2 / NEW 2: the compacting turn is part of what the compaction kept", () => {
  it("10k bedrock, turn 1 ends at 20k, turn 2 reaches 80k and compacts to 30k: 'Turns 1–2' keep 20k; nothing grew after", () => {
    const c = core(claude([pt(1, 20_000, { end: true }), pt(2, 50_000, { call: 1 }), pt(2, 80_000, { call: 2 }), pt(2, 30_000, { call: 3, end: true })], 30_000));
    const turns = c.layers.filter((l) => l.kind === "turn" || l.kind === "older");
    expect(turns.map((l) => [l.label, l.kind, Math.round(l.tokens), l.prov, l.turns])).toEqual([["Turns 1–2", "older", 20_000, "measured", [1, 2]]]);
  });
  it("growth after the compaction in the same turn is its own layer, then later turns", () => {
    const c = core(claude([pt(1, 20_000, { end: true }), pt(2, 80_000, { call: 1 }), pt(2, 30_000, { call: 2 }), pt(2, 34_000, { call: 3, end: true }), pt(3, 40_000, { end: true })], 40_000));
    const turns = c.layers.filter((l) => l.kind === "turn" || l.kind === "older");
    expect(turns.map((l) => [l.label, Math.round(l.tokens)])).toEqual([["Turns 1–2", 20_000], ["Turn 2, after compaction", 4_000], ["Turn 3", 6_000]]);
    expect(sumOf(c)).toBeCloseTo(40_000, 6);
  });
});

describe("round 2 / NEW 1: one cache rule for every surface", () => {
  // a 30,500-token call that read 30,400 from cache, beside a 30,000-token breakdown
  const v = () => claude([pt(1, 30_500, { end: true, cache_read: 30_400 })], 30_000);
  it("the cache must fit the total shown: no figure in the core, the column, the panel or the bar", () => {
    const c = core(v());
    expect(c.cache).toBeNull();
    expect(coreGeometry(c, 640, 372).texts.some((t) => t.text === "read from cache")).toBe(false);
    expect(barFigures(30_000, 1_000_000, 30_400, null).cache).toBeNull();
    expect(fitCache(30_400, 30_000)).toBeNull();
    expect(fitCache(30_400, 30_000, 30_500)).toBeNull();
  });
  it("a figure that fits its own measurement and the total shown passes everywhere", () => {
    expect(fitCache(20_000, 30_000, 30_200)).toBe(20_000);
    expect(core(claude([pt(1, 30_200, { end: true, cache_read: 20_000 })], 30_000)).cache).toBe(20_000);
    expect(barFigures(30_000, 1_000_000, 20_000, null).cache).toBe(20_000);
    // another measurement (an 80k call beside a 30k breakdown) is never this context's
    expect(fitCache(20_000, 30_000, 80_000)).toBeNull();
  });
});
