import { describe, expect, it } from "vitest";
import type { ContextView } from "../api/types";
import sample from "../fixtures/context-sample.json";
import codexSample from "../fixtures/context-codex-sample.json";
import { contextModel, layoutLabels, mcpToolLabel, pctText, rowHeights, zoomFactor } from "./contextModel";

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
