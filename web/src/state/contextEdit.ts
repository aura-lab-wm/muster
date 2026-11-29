// Context edits with versions, the page's side (pure, tested): the pending change set, what it says in one line, which
// layer a core-sample row opens, and where each version sits on the over-time chart. The server does the work
// (crates/muster-server/src/ctxedit.rs); nothing here guesses a number.
import type { ContextPending, ContextPoint, ContextVersionMark } from "../api/types";

export const emptyPending = (): ContextPending => ({ mcp_off: [], mcp_on: [] });

export function isEmpty(p: ContextPending): boolean {
  return p.mcp_off.length === 0 && p.mcp_on.length === 0 && p.skills_off == null && !p.append_prompt && !p.replace_prompt && !p.clear_prompt;
}

/** Switch one MCP server in the pending set: `off` = the server is off now (so the change switches it on). A second
 *  click on the same server takes the change back. */
export function toggleMcp(p: ContextPending, name: string, offNow: boolean): ContextPending {
  const has = (l: string[]) => l.includes(name);
  if (has(p.mcp_off)) return { ...p, mcp_off: p.mcp_off.filter((n) => n !== name) };
  if (has(p.mcp_on)) return { ...p, mcp_on: p.mcp_on.filter((n) => n !== name) };
  return offNow ? { ...p, mcp_on: [...p.mcp_on, name] } : { ...p, mcp_off: [...p.mcp_off, name] };
}

/** What a server will be after the pending change ("off" / "on"), or null when the change leaves it alone. */
export function mcpPending(p: ContextPending, name: string): "off" | "on" | null {
  return p.mcp_off.includes(name) ? "off" : p.mcp_on.includes(name) ? "on" : null;
}

const lines = (t: string) => Math.max(1, t.split("\n").length);
const pl = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

/** "−2 MCP · +1 MCP · skills off · prompt +1 line" (the bar's one line). */
export function pendingSummary(p: ContextPending): string {
  const out: string[] = [];
  if (p.mcp_off.length) out.push(`−${p.mcp_off.length} MCP`);
  if (p.mcp_on.length) out.push(`+${p.mcp_on.length} MCP`);
  if (p.skills_off === true) out.push("skills and commands off");
  if (p.skills_off === false) out.push("skills and commands on");
  if (p.append_prompt) out.push(`prompt +${pl(lines(p.append_prompt), "line")}`);
  if (p.replace_prompt) out.push(`prompt replaced (${pl(lines(p.replace_prompt), "line")})`);
  if (p.clear_prompt) out.push("prompt back to the agent's own");
  return out.join(" · ");
}

/** What a click on a core-sample layer or a ledger row opens. */
export type LayerRef =
  | { kind: "system_prompt" }
  | { kind: "mcp"; name: string }
  | { kind: "mcp_all" }
  | { kind: "skills" }
  | { kind: "agents" }
  | { kind: "commands" }
  | { kind: "memory"; name: string }
  | { kind: "category"; label: string; tokens: number }
  | { kind: "turn"; label: string; tokens: number }
  | { kind: "versions"; n?: number };

/** The drawer a core layer opens, from the layer's id (the agent's category ids, muster's turn ids). */
export function layerRefOf(id: string, label: string, tokens: number): LayerRef {
  if (id === "system_prompt") return { kind: "system_prompt" };
  if (id === "mcp_tools" || id === "mcp_instructions" || id === "mcp_tools_deferred") return { kind: "mcp_all" };
  if (id === "skills") return { kind: "skills" };
  if (id === "custom_agents" || id === "agents") return { kind: "agents" };
  if (id === "slash_commands" || id === "commands") return { kind: "commands" };
  if (id === "memory_files") return { kind: "memory", name: "" };
  if (id === "turns" || /^(turn|older)-\d/.test(id)) return { kind: "turn", label, tokens };
  return { kind: "category", label, tokens };
}

/** Each version's x on the over-time chart: after the last point it followed (`at_point`), halfway to the next one;
 *  at the right edge when no point came after it yet. Same x rule as growthGeometry. */
export function versionXs(series: ContextPoint[], marks: ContextVersionMark[], plot: { l: number; r: number }): { n: number; x: number; summary: string }[] {
  const n = series.length;
  if (n === 0) return [];
  const x = (i: number) => (n <= 1 ? plot.l : plot.l + (i / (n - 1)) * (plot.r - plot.l));
  return marks.map((m) => {
    let i = -1;
    series.forEach((p, k) => { if ((p.n ?? k + 1) <= m.at_point) i = k; });
    const at = i < 0 ? plot.l : i >= n - 1 ? plot.r : (x(i) + x(i + 1)) / 2;
    return { n: m.n, x: Math.round(at * 10) / 10, summary: m.summary };
  });
}
