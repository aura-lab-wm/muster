import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RoutesDoc } from "../api/types";

const routes = vi.fn();
vi.mock("../api/client", () => ({ api: { routes: (a: string) => routes(a) } }));

import { ROUTES_TTL_MS, clearRoutesCache, loadRoutes } from "./routes";

const doc = (limit: { window: string; resets_at: number | null } | null): RoutesDoc => ({
  agent: "claude", display: "Claude Code", installed: true, disabled: null,
  routes: [{ id: "opus", label: "Opus", model: "Opus 5.5", where: "Anthropic plan", group: null, billing: "plan", price: null, plan_use: limit ? "week 100%" : "week 6%", context: null, health: "ok", note: "", limit }],
  gateway: { models: 0, error: null }, banned_routes_dropped: 0,
} as unknown as RoutesDoc);

describe("the route cache", () => {
  beforeEach(() => { vi.useFakeTimers(); vi.setSystemTime(new Date("2026-11-14T12:00:00Z")); clearRoutesCache(); routes.mockReset(); });
  afterEach(() => vi.useRealTimers());

  it("asks again after the TTL, so a route at 100% is selectable again after its reset", async () => {
    const resets = Math.floor(Date.now() / 1000) + 3600;
    routes.mockResolvedValueOnce(doc({ window: "weekly", resets_at: resets })).mockResolvedValueOnce(doc(null));
    expect((await loadRoutes("claude")).routes[0].limit).not.toBeNull();
    await loadRoutes("claude");
    expect(routes).toHaveBeenCalledTimes(1); // inside the TTL: one request
    vi.setSystemTime(Date.now() + ROUTES_TTL_MS + 1);
    const again = await loadRoutes("claude");
    expect(routes).toHaveBeenCalledTimes(2);
    expect(again.routes[0].limit).toBeNull();
  });

  it("drops a document at the moment a limit it shows resets, inside the TTL", async () => {
    const resets = Math.floor(Date.now() / 1000) + 5;
    routes.mockResolvedValueOnce(doc({ window: "weekly", resets_at: resets })).mockResolvedValueOnce(doc(null));
    await loadRoutes("claude");
    vi.setSystemTime(Date.now() + 6000);
    expect((await loadRoutes("claude")).routes[0].limit).toBeNull();
    expect(routes).toHaveBeenCalledTimes(2);
  });

  it("does not keep a failed request", async () => {
    routes.mockRejectedValueOnce(new Error("down")).mockResolvedValueOnce(doc(null));
    await expect(loadRoutes("claude")).rejects.toThrow();
    await Promise.resolve();
    await loadRoutes("claude");
    expect(routes).toHaveBeenCalledTimes(2);
  });
});
