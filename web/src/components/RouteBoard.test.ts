import { describe, expect, it } from "vitest";
import type { Route } from "../api/types";
import { BOARD_SHOWN, boardOrder, shownRoutes, type BoardGroup } from "./RouteBoard";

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
