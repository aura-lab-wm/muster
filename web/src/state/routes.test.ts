import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RoutesDoc } from "../api/types";

const routes = vi.fn();
vi.mock("../api/client", () => ({ api: { routes: (a: string) => routes(a) }, recoveryEpoch: () => 0, pollsHeld: () => false, onSocketBack: () => () => undefined }));

import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { ROUTES_REFRESH_MS, ROUTES_TTL_MS, clearRoutesCache, invalidateRoutes, loadRoutes, pullRoutes, routesBuild, useRouteDocsSettled, useRoutes } from "./routes";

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

  it("never asks twice for a request still in flight, even one slower than the TTL", async () => {
    let finish: (d: RoutesDoc) => void = () => undefined;
    routes.mockReturnValueOnce(new Promise<RoutesDoc>((r) => { finish = r; }));
    const a = loadRoutes("claude");
    vi.setSystemTime(Date.now() + ROUTES_TTL_MS * 3);
    const b = loadRoutes("claude");
    expect(routes).toHaveBeenCalledTimes(1);
    finish(doc(null));
    expect(await a).toBe(await b);
  });

  it("asks for the selected agent first and for the others only once it has answered", async () => {
    const order: string[] = [];
    let finishFirst: (d: RoutesDoc) => void = () => undefined;
    routes.mockImplementation((a: string) => {
      order.push(a);
      return a === "grok" ? new Promise<RoutesDoc>((r) => { finishFirst = r; }) : Promise.resolve(doc(null));
    });
    const got: string[] = [];
    const done = pullRoutes(["claude", "grok", "qwen"], "grok", (n) => got.push(n));
    await Promise.resolve();
    expect(order).toEqual(["grok"]);
    finishFirst(doc(null));
    await done;
    expect(got[0]).toBe("grok");
    expect(order.sort()).toEqual(["claude", "grok", "qwen"]);
  });

  it("a screen's poll a period later asks nothing while the documents are fresh", async () => {
    routes.mockResolvedValue(doc(null));
    await loadRoutes("claude");
    vi.setSystemTime(Date.now() + ROUTES_REFRESH_MS + 1);
    await loadRoutes("claude");
    expect(routes).toHaveBeenCalledTimes(1);
  });

  it("a turn's end (plan use moved) makes that agent's documents stale, every build", async () => {
    routes.mockResolvedValue(doc(null));
    await loadRoutes("claude");
    await loadRoutes("claude", "work");
    await loadRoutes("codex");
    invalidateRoutes("claude");
    await loadRoutes("claude");
    await loadRoutes("claude", "work");
    await loadRoutes("codex");
    expect(routes).toHaveBeenCalledTimes(5);
  });

  it("a second visit lays the routes out on its first paint from the held documents", async () => {
    routes.mockResolvedValue(doc(null));
    await loadRoutes("claude");
    await loadRoutes("grok");
    const Board = () => {
      const { docs, settled } = useRouteDocsSettled(["claude", "grok"]);
      return createElement("p", null, `${settled ? "settled" : "skeleton"} ${Object.keys(docs).length}`);
    };
    expect(renderToStaticMarkup(createElement(Board))).toBe("<p>settled 2</p>");
    const Stage = () => createElement("p", null, useRoutes("claude") ? "routes" : "none");
    expect(renderToStaticMarkup(createElement(Stage))).toBe("<p>routes</p>");
  });
});

describe("the build asked for", () => {
  it("is none for the agent's first build: the plain document is that build's, one request serves both", () => {
    const builds = [{ name: "standard" }, { name: "work" }];
    expect(routesBuild(builds, "standard")).toBeNull();
    expect(routesBuild(builds, "work")).toBe("work");
    expect(routesBuild(builds, null)).toBeNull();
    expect(routesBuild(undefined, "work")).toBe("work");
  });
});
