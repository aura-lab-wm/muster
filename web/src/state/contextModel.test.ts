import { describe, expect, it } from "vitest";
import type { ContextView } from "../api/types";
import sample from "../fixtures/context-sample.json";
import codexSample from "../fixtures/context-codex-sample.json";
import { contextModel, layoutLabels, MAX_POINTS, MAX_TOKENS, mcpToolLabel, niceTicks, pctText, rowHeights, zoomFactor } from "./contextModel";

const view = sample as unknown as ContextView;
const codex = codexSample as unknown as ContextView;

describe("context view model", () => {
  const m = contextModel(view)!;

  it("lists the stack rows with tokens and the share of the window", () => {
    const sys = m.stack.find((r) => r.id === "system_prompt")!;
    expect(sys).toMatchObject({ tokens: 5100, pctWindow: 0.51 });
    expect(m.stack.some((r) => r.id === "free_space" || r.id === "autocompact_buffer" || r.id.endsWith("_deferred"))).toBe(false);
    expect(m.stack.reduce((a, r) => a + r.tokens, 0)).toBe(134050);
  });

  it("splits Messages into the six parts, as the bracket group", () => {
    expect(m.messagesRows.map((r) => r.label)).toEqual(["User", "Assistant", "Tool calls", "Tool results", "Attachments"]);
    expect(m.messagesTotal).toBe(90800);
    expect(m.stack.filter((r) => r.group === "messages")).toHaveLength(5);
  });

  it("KPIs: used, % of the window, cache, to compaction, tool calls, MCP connected of total", () => {
    expect(m.kpis).toMatchObject({ used: 134000, pctWindow: 13.4, cacheRead: 134000, toCompaction: 666000, toolCalls: 229, mcpConnected: 29, mcpTotal: 65 });
  });

  it("counts the MCP statuses and splits context from deferred", () => {
    expect(m.mcp.status).toEqual({ connected: 29, needsAuth: 35, pending: 1, used: 0, configured: 0, other: 0 });
    expect(m.mcp.inContext).toBe(450 + 3400);
    expect(m.mcp.deferred).toBe(115900);
    expect(m.mcp.top[0].name).toBe("Microsoft 365");
    expect(m.mcp.connectedTools).toBeGreaterThan(300);
  });

  it("joins tool calls with their tokens and labels an MCP tool by its server", () => {
    expect(m.tools[0]).toMatchObject({ label: "Bash", calls: 112, tokens: 31000 });
    expect(m.tools.find((t) => t.label === "MCP · openalex")).toMatchObject({ calls: 4, tokens: 1100 });
    expect(m.toolsTokens).toBe(61300);
    expect(mcpToolLabel("mcp__openalex__openalex_search_entities")).toBe("MCP · openalex");
    expect(mcpToolLabel("mcp__claude_ai_Notion__notion_search")).toBe("MCP · claude_ai_Notion");
    expect(mcpToolLabel("Bash")).toBe("Bash");
  });

  it("names an MCP tool by its server's own name, joined on the agent's key", () => {
    const servers = [{ name: "claude.ai Claude Data" }, { name: "plugin:browser-use:browser-use" }];
    expect(mcpToolLabel("mcp__claude_ai_Claude_Data__get_live_results", servers)).toBe("MCP · claude.ai Claude Data");
    expect(mcpToolLabel("mcp__plugin_browser-use_browser-use__browser_exec", servers)).toBe("MCP · plugin:browser-use:browser-use");
    expect(mcpToolLabel("mcp__unknown_srv__x", servers)).toBe("MCP · unknown_srv");
    expect(mcpToolLabel("Bash", servers)).toBe("Bash");
  });

  it("counts MCP as connected-of-total only when the agent reports connection states", () => {
    expect(contextModel(sample as unknown as ContextView)!.kpis.mcpLive).toBe(true);
    const codex = contextModel(codexSample as unknown as ContextView)!.kpis;
    expect(codex.mcpLive).toBe(false);
    expect(codex.mcpTotal).toBe(2);
  });

  it("marks the trims with how much they cleared", () => {
    expect(m.trims.map((t) => [t.turn, t.total])).toEqual([[7, 117000], [15, 116000], [23, 129000]]);
    expect(m.trims.every((t) => t.drop > 0)).toBe(true);
  });

  it("compaction line sits at the threshold of the window", () => {
    expect(m.compactAt).toBeCloseTo(0.8);
    expect(m.compaction).toBe(true);
    expect(m.threshold).toBe(800000);
  });

  it("zoom factor: how many times the used part is stretched", () => {
    expect(zoomFactor(134000, 1_000_000, 240, 480)).toBeCloseTo(480 / (240 * 0.134), 5);
    expect(zoomFactor(0, 1_000_000, 240, 480)).toBe(1);
  });

  it("formats a percent of the window the way the design does", () => {
    expect(pctText(0.0004)).toBe("<0.1%");
    expect(pctText(1.2)).toBe("1.2%");
    expect(pctText(13.4)).toBe("13%");
  });

  it("an aura-built view (Codex) has the same model shape: one In context row, no compaction, tools, configured MCP", () => {
    const c = contextModel(codex)!;
    expect(c.stack.map((r) => [r.id, r.tokens])).toEqual([["in_context", 61200]]);
    expect(c.compaction).toBe(false);
    expect(c.compactAt).toBeNull();
    expect(c.threshold).toBeNull();
    expect(c.kpis.toCompaction).toBeNull();
    expect(c.buffer).toBe(0);
    expect(c.kpis.used).toBe(61200);
    expect(c.kpis.toolCalls).toBe(52);
    expect(c.mcp.status.configured).toBe(2);
    expect(c.kpis).toMatchObject({ mcpConnected: 0, mcpTotal: 2 });
    expect(c.mcp.top.map((x) => x.name)).toEqual(["github", "openalex"]);
    // the same keys as Claude's model: nothing is added or dropped for another agent
    expect(Object.keys(c).sort()).toEqual(Object.keys(m).sort());
    expect(Object.keys(c.kpis).sort()).toEqual(Object.keys(m.kpis).sort());
  });

  it("reads which sections the agent did not report", () => {
    const c = contextModel(codex)!;
    for (const id of ["system_prompt", "memory_files", "skills", "messages_split", "deferred", "autocompact"]) expect(c.notReported.has(id)).toBe(true);
    expect(m.notReported.size).toBe(0);
    expect(c.hasToolTokens).toBe(false);
    expect(m.hasToolTokens).toBe(true);
  });

  it("a series with no snapshot still yields the same model, every section empty", () => {
    const u = contextModel({ ...codex, latest: null }, 258400)!;
    expect(u.stack).toEqual([]);
    expect(u.kpis.used).toBe(codex.series.at(-1)!.total);
    expect(u.kpis.toolCalls).toBeNull();
    expect(u.kpis.toCompaction).toBeNull();
  });

  it("returns null with nothing to show", () => {
    expect(contextModel({ ...view, latest: null, series: [] })).toBeNull();
  });
});

describe("stack drawing helpers", () => {
  it("row heights add up to the stack and never fall under the minimum", () => {
    const h = rowHeights([5100, 6300, 450, 3400, 90800], 400, 4);
    expect(h.reduce((a, b) => a + b, 0)).toBeCloseTo(400, 5);
    expect(Math.min(...h)).toBeGreaterThanOrEqual(4 - 1e-9);
  });
  it("labels keep their distance, stay inside the box, and keep their order", () => {
    const y = layoutLabels([20, 21, 300, 302, 304, 306], 26, 10, 330);
    for (let i = 1; i < y.length; i++) expect(y[i] - y[i - 1]).toBeGreaterThanOrEqual(26 - 1e-9);
    expect(y[0]).toBeGreaterThanOrEqual(10);
    expect(y.at(-1)!).toBeLessThanOrEqual(330);
  });
});

describe("hostile numbers from the server", () => {
  const hostile = (over: Partial<ContextView["latest"] & object>, series?: ContextView["series"]): ContextView =>
    ({ ...view, latest: { ...view.latest!, ...over }, series: series ?? view.series });

  it("niceTicks gives a handful of ticks at any magnitude (10^18 used to mean 10^12 of them)", () => {
    for (const max of [1, 134_000, 1e6, 1e9, 1e12, 1e18, Number.MAX_SAFE_INTEGER, 1.8e19]) {
      const t = niceTicks(max);
      expect(t.length).toBeGreaterThanOrEqual(2);
      expect(t.length).toBeLessThanOrEqual(8);
      expect(t[0]).toBe(0);
      expect(t[t.length - 1]).toBeGreaterThanOrEqual(Math.min(max, MAX_TOKENS));
    }
    expect(niceTicks(NaN)).toEqual([0, 1]);
    expect(niceTicks(-5)).toEqual([0, 1]);
    expect(niceTicks(Infinity).length).toBeLessThanOrEqual(8);
  });

  it("clamps NaN, negative and absurd values; a total above the window is the window", () => {
    const m = contextModel(hostile({ total: 1e18, max: 1_000_000 }, [{ turn: 0, t: 1, total: 1e18, cache_read: -5, trimmed: false }, { turn: 1, t: 2, total: NaN, cache_read: 1e19, trimmed: false }]))!;
    expect(m.total).toBe(1_000_000);
    expect(m.kpis.used).toBe(1_000_000);
    // history is bounded by sane() only, never by the current window
    expect(m.series.map((p) => p.total)).toEqual([MAX_TOKENS, 0]);
    expect(m.series.map((p) => p.cache_read)).toEqual([0, MAX_TOKENS]);
    expect(m.kpis.cacheRead).toBe(1_000_000); // the current cache figure is capped at the window
    expect(m.kpis.pctWindow).toBe(100);
    expect(m.kpis.toCompaction).toBe(0);
  });

  it("a window of 10^18 is capped too, and the zoom stays finite", () => {
    const m = contextModel(hostile({ total: 1e18, max: 1e18, autocompact_threshold: 8e17 }))!;
    expect(m.max).toBeLessThanOrEqual(MAX_TOKENS);
    expect(Number.isFinite(m.compactAt!)).toBe(true);
    expect(zoomFactor(1, 1e18, 240, 480)).toBeLessThanOrEqual(1e6);
    expect(Number.isFinite(zoomFactor(NaN, NaN, 240, 480))).toBe(true);
  });

  it("negative and NaN tokens in categories, MCP, tools and memory become 0", () => {
    const l = view.latest!;
    const m = contextModel(hostile({
      categories: l.categories.map((c, i) => (i === 0 ? { ...c, tokens: -1 } : i === 1 ? { ...c, tokens: NaN } : c)),
      tool_calls: [{ name: "Bash", calls: -4 }, { name: "Read", calls: 1e30 }],
      mcp: { ...l.mcp, servers: [{ name: "x", status: "connected", tools: NaN, tokens: -9 }] },
    }))!;
    expect(m.stack.every((r) => r.tokens > 0 && Number.isFinite(r.tokens))).toBe(true);
    expect(m.tools.every((t) => Number.isFinite(t.calls) && t.calls >= 0 && t.calls <= MAX_TOKENS)).toBe(true);
    expect(m.mcp.top[0]).toMatchObject({ tools: 0, tokens: 0 });
  });

  it("a huge series is bounded", () => {
    const many = Array.from({ length: 50_000 }, (_, i) => ({ turn: i, t: i, total: i, cache_read: null, trimmed: i % 2 === 0 }));
    const m = contextModel({ ...view, series: many })!;
    expect(m.series.length).toBeLessThanOrEqual(MAX_POINTS);
    expect(m.trims.length).toBeLessThanOrEqual(MAX_POINTS);
  });

  it("history survives a window switch: 1M then 200k keeps its real totals and the real size of a trim", () => {
    const l = view.latest!;
    const v: ContextView = {
      ...view,
      latest: { ...l, total: 100_000, max: 200_000, autocompact_threshold: 160_000 },
      series: [
        { turn: 1, t: 1, total: 600_000, cache_read: 590_000, trimmed: false },
        { turn: 2, t: 2, total: 100_000, cache_read: 90_000, trimmed: true },
      ],
    };
    const m = contextModel(v)!;
    expect(m.series.map((p) => p.total)).toEqual([600_000, 100_000]);
    expect(m.series.map((p) => p.cache_read)).toEqual([590_000, 90_000]);
    expect(m.trims).toEqual([{ turn: 2, total: 100_000, drop: 500_000, at: 1 }]);
    // the memory map still shows the current window
    expect(m.total).toBe(100_000);
    expect(m.max).toBe(200_000);
    expect(m.kpis.cacheRead).toBe(90_000);
  });
});

describe("tool tokens", () => {
  it("are aura's estimates, marked, for an agent that reports none per tool", () => {
    const l = codex.latest!;
    const v: ContextView = { ...codex, latest: { ...l, messages: { ...l.messages, tools_by_type: [] }, tool_calls: [
      { name: "shell", calls: 2, call_tokens: 30, result_tokens: 470, est: true },
      { name: "mcp__fake_docs__read_page", calls: 1, call_tokens: 5, result_tokens: 95, est: true },
    ] } };
    const m = contextModel(v)!;
    expect(m.hasToolTokens).toBe(true);
    expect(m.toolTokensEst).toBe(true);
    expect(m.toolsTokens).toBe(600);
    expect(m.tools.map((t) => [t.label, t.calls, t.tokens, t.est])).toEqual([["shell", 2, 500, true], ["MCP · fake_docs", 1, 100, true]]);
  });
  it("are the agent's own when it reports them (never mixed with an estimate)", () => {
    const m = contextModel(view)!;
    expect(m.toolTokensEst).toBe(false);
    expect(m.tools.every((t) => !t.est)).toBe(true);
  });
});
