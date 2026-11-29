import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import type { ContextView } from "../../api/types";
import agents from "../../../mock/fixtures/agents.json";
import sample from "../../fixtures/context-codex-sample.json";
import { contextModel } from "../../state/contextModel";
import { coreSample } from "../../state/coreSample";
import { CorePanel } from "./CorePanel";
import { LayerOpen } from "./Edit";
import { McpLedger, StartLedger } from "./Strata";

const fixture = sample as unknown as ContextView;
let view: ContextView | null;
vi.mock("../../state/useContextView", () => ({ useContextView: () => ({ view }) }));
vi.mock("../../state/store", () => ({ useStoreActions: () => ({}) }));
vi.mock("./useSize", () => ({ useSize: () => [{ current: null }, { w: 0, h: 0 }] }));
vi.mock("./Edit", async (load) => ({ ...(await load<typeof import("./Edit")>()), EditBar: () => null }));

function surfaces(who: string) {
  const panel = createElement(CorePanel, { id: "test", who, fallbackMax: null, onView: () => {}, panelId: "context" });
  const ledger = createElement(McpLedger, { view, who });
  return [renderToStaticMarkup(panel), renderToStaticMarkup(ledger)].map((html) => html.replace(/<[^>]*>/g, ""));
}

describe("session and context inventories", () => {
  it.each(agents.agents.map((a) => [a.name, a.display]))("%s keeps an unknown MCP inventory distinct from a reported empty list", (agent, who) => {
    view = { ...fixture, agent, origins: { mcp: "none" }, latest: { ...fixture.latest!, mcp: { ...fixture.latest!.mcp, servers: [] } } };
    for (const text of surfaces(who)) {
      expect(text).toContain(`Not reported by ${who}`);
      expect(text).not.toMatch(/0 (?:up|servers)/);
    }
    for (const origin of ["agent", "muster"] as const) {
      view.origins = { mcp: origin };
      for (const text of surfaces(who)) expect(text).toContain("0 servers");
    }
  });

  it("keeps pending and configured servers in the inventory without claiming they are up or called", () => {
    view = { ...fixture, latest: { ...fixture.latest!, tool_calls: [], mcp: { ...fixture.latest!.mcp, servers: [
      { name: "search", status: "pending", tools: 0, tokens: 0 },
      { name: "docs", status: "configured", tools: 0, tokens: 0 },
    ] } } };
    for (const text of surfaces("Codex")) {
      expect(text).toContain("2 servers · 0 called");
      expect(text).not.toContain("2 servers up");
    }
  });

  it("opens reported inventories from the session tab when they have no token layer", () => {
    view = { ...fixture, not_reported: ["custom_agents"], latest: { ...fixture.latest!,
      skills: { count: 7, tokens: 0 }, slash_commands: { count: 2, tokens: 0 }, agents: null,
    } };
    const html = renderToStaticMarkup(createElement(CorePanel, { id: "test", who: "Codex", fallbackMax: null, onView: () => {}, panelId: "context" }));
    expect(html).toContain('data-open="skills"');
    expect(html).toContain('data-open="commands"');
    expect(html).not.toContain('data-open="agents"');
  });

  it("waits for a snapshot before showing counts", () => {
    view = { ...fixture, live: true, latest: null, series: [] };
    const [panel, ledger] = surfaces("Codex");
    expect(panel).toContain("Awaiting counts");
    for (const text of [panel, ledger]) {
      expect(text).toContain("Waiting for the first context snapshot");
      expect(text).not.toMatch(/0 (?:up|servers)/);
    }
  });

  it("opens a reported memory file by its path even when it has no directory prefix", () => {
    view = { ...fixture, latest: { ...fixture.latest!, memory_files: [{ path: "AGENTS.md", kind: "project", tokens: 10 }] } };
    const model = contextModel(view)!;
    const ledger = createElement(StartLedger, { model, core: coreSample(model, view), view });
    const html = renderToStaticMarkup(createElement(LayerOpen.Provider, { value: () => {} }, ledger));
    expect(html).toMatch(/data-open="memory"[^>]*>.*?AGENTS\.md/);
  });
});
