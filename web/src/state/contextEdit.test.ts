import { describe, expect, it } from "vitest";
import type { ContextPoint } from "../api/types";
import { emptyPending, isEmpty, layerRefOf, mcpPending, pendingSummary, toggleMcp, versionXs } from "./contextEdit";

describe("pending context changes", () => {
  it("a server is switched off, a second click takes the change back; one that is off is switched on", () => {
    let p = toggleMcp(emptyPending(), "openalex", false);
    expect(p.mcp_off).toEqual(["openalex"]);
    expect(mcpPending(p, "openalex")).toBe("off");
    p = toggleMcp(p, "openalex", false);
    expect(isEmpty(p)).toBe(true);
    p = toggleMcp(p, "mail", true);
    expect(p.mcp_on).toEqual(["mail"]);
    expect(mcpPending(p, "mail")).toBe("on");
  });
  it("says what is pending in one line", () => {
    expect(pendingSummary({ mcp_off: ["a", "b"], mcp_on: ["c"], skills_off: true, append_prompt: "one\ntwo" })).toBe("−2 MCP · +1 MCP · skills and commands off · prompt +2 lines");
    expect(pendingSummary({ mcp_off: [], mcp_on: [], replace_prompt: "x" })).toBe("prompt replaced (1 line)");
    expect(pendingSummary(emptyPending())).toBe("");
  });
});

describe("layers open their drawer", () => {
  it("maps the agent's category ids", () => {
    expect(layerRefOf("system_prompt", "System prompt", 1)).toEqual({ kind: "system_prompt" });
    expect(layerRefOf("mcp_tools", "MCP tools", 1)).toEqual({ kind: "mcp_all" });
    expect(layerRefOf("custom_agents", "Custom agents", 1)).toEqual({ kind: "agents" });
    expect(layerRefOf("system_tools", "System tools", 42)).toEqual({ kind: "category", label: "System tools", tokens: 42 });
    expect(layerRefOf("turn-3", "Turn 3", 40)).toEqual({ kind: "turn", label: "Turn 3", tokens: 40 });
  });
});

describe("version marks on the over-time chart", () => {
  const pt = (n: number, turn: number): ContextPoint => ({ n, turn, t: n, total: 1000 * n, cache_read: null, trimmed: false });
  const series = [pt(1, 1), pt(2, 1), pt(3, 2), pt(4, 3)];
  const mark = (n: number, at_point: number) => ({ n, at_point, turn: 0, reason: "apply", summary: `v${n}`, applied_via: "live" });
  it("sits between the point it followed and the next one, at the right edge when none came after", () => {
    const xs = versionXs(series, [mark(2, 2), mark(3, 4), mark(4, 0)], { l: 0, r: 300 });
    expect(xs.map((x) => x.x)).toEqual([150, 300, 0]);
  });
  it("draws nothing before the first point", () => {
    expect(versionXs([], [mark(2, 0)], { l: 0, r: 300 })).toEqual([]);
  });
});
