import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { LaunchAccount, Route } from "../api/types";
import { BOARD_SHOWN, RouteBoard, boardOrder, shownRoutes, type BoardGroup } from "./RouteBoard";

const r = (id: string): Route => ({ id, label: id, model: id, where: "x", group: null, billing: "plan", price: null, plan_use: null, context: null, health: "ok", note: "" });
const g = (key: string, billing: Route["billing"], n: number): BoardGroup => ({ key, title: key, billing, routes: Array.from({ length: n }, (_, i) => r(`${key}${i}`)) });

describe("the route board", () => {
  it("puts plan columns first, then metered, then the rest, bigger first", () => {
    const order = boardOrder([g("rocco", "unpriced", 25), g("near", "metered", 1), g("openai", "plan", 1), g("anthropic", "plan", 6)]).map((x) => x.key);
    expect(order).toEqual(["anthropic", "openai", "near", "rocco"]);
  });
  it("folds a long column to the first few and keeps a picked model visible", () => {
    const routes = g("rocco", "unpriced", 25).routes;
    expect(shownRoutes(routes, false, null)).toHaveLength(BOARD_SHOWN);
    expect(shownRoutes(routes, true, null)).toHaveLength(25);
    const picked = shownRoutes(routes, false, "rocco20");
    expect(picked).toHaveLength(BOARD_SHOWN);
    expect(picked.map((x) => x.id)).toContain("rocco20");
  });
  it("never folds a short column", () => {
    expect(shownRoutes(g("near", "metered", 2).routes, false, null)).toHaveLength(2);
  });
});

// The board is memoised per column: what it draws must still follow every input that changes (a stale column is the classic bug).
describe("the route board output follows its inputs", () => {
  const html = (o: Partial<Parameters<typeof RouteBoard>[0]> & { groups: BoardGroup[] }) =>
    renderToStaticMarkup(createElement(RouteBoard, { agentsOf: () => [], selectedId: null, onPick: () => undefined, expandAll: false, ...o }));
  const pressed = (h: string) => [...h.matchAll(/aria-pressed="true"[^>]*>.*?<span class="rb-n"[^>]*>([^<]*)</g)].map((m) => m[1]);

  it("marks only the selected model, and moves the mark when the selection moves", () => {
    const groups = [g("anthropic", "plan", 3), g("near", "metered", 3)];
    expect(pressed(html({ groups, selectedId: "near1" }))).toEqual(["near1"]);
    expect(pressed(html({ groups, selectedId: "anthropic2" }))).toEqual(["anthropic2"]);
    expect(pressed(html({ groups, selectedId: null }))).toEqual([]);
  });
  it("shows a selected model that sits below the fold of its column", () => {
    const groups = [g("rocco", "unpriced", 25)];
    const h = html({ groups, selectedId: "rocco20" });
    expect(h).toContain(">rocco20<");
    expect(h).not.toContain(">rocco10<");
    expect(html({ groups, selectedId: "rocco20", expandAll: true })).toContain(">rocco10<");
  });
  it("draws the groups it is given now, not the ones it drew before", () => {
    expect(html({ groups: [g("a", "plan", 1)] })).toContain(">a0<");
    const h = html({ groups: [g("b", "plan", 1)] });
    expect(h).toContain(">b0<");
    expect(h).not.toContain(">a0<");
  });
  it("asks for a plan column's accounts and the agents of every column", () => {
    const acct = { label: "AuraLAB", account: { email: "a***@x.io", key: "k1" } } as unknown as LaunchAccount;
    const h = html({
      groups: [g("anthropic", "plan", 2), g("near", "metered", 1)],
      accountsOf: (x) => (x.billing === "plan" ? [acct] : []),
      agentsOf: (routes) => [{ name: "claude", display: `Claude ${routes.length}` }],
    });
    expect(h).toContain('data-testid="board-accounts"');
    expect(h.match(/data-testid="board-accounts"/g)).toHaveLength(1);
    expect(h).toContain("Used by Claude 2");
    expect(h).toContain("Used by Claude 1");
  });
});
