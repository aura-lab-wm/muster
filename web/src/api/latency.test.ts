// The latency bugs this round fixed, asserted only through interfaces that existed before the fix (each failed on cfc93c6).
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { api } from "./client";
import { catchUpPages } from "../state/catchup";
import { clearRoutesCache, loadRoutes, ROUTES_REFRESH_MS, useRouteDocsSettled } from "../state/routes";
import type { MusterEvent, SeqEvent } from "./types";

afterEach(() => { vi.unstubAllGlobals(); vi.useRealTimers(); });

const pending = () => {
  const calls: { url: string; done: (b: unknown) => void }[] = [];
  vi.stubGlobal("fetch", (u: string) => new Promise<Response>((res) => calls.push({ url: u, done: (b) => res({ ok: true, json: async () => b } as Response) })));
  return calls;
};

describe("red on the old tree, green after", () => {
  it("B1 three panels asking one session's detail at once send ONE request", () => {
    const calls = pending();
    void api.session("s1"); void api.session("s1"); void api.session("s1");
    expect(calls.length).toBe(1);
  });
  it("B2 an ended session's 9-event transcript is read with ONE request", async () => {
    const ev = (seq: number): SeqEvent => ({ seq, event: { type: "notice", t: seq, level: "info", message: "x" } as unknown as MusterEvent });
    let seq = 0; const asked: number[] = [];
    await catchUpPages(async (since) => { asked.push(since); const events = since < 9 ? Array.from({ length: 9 - since }, (_, i) => ev(since + i + 1)) : []; return { events, next: events.length ? 9 : since, live: false }; }, () => seq, (evs) => { seq = evs[evs.length - 1].seq; });
    expect(asked).toEqual([0]);
  });
  it("B3 a Routes poll one period later asks the server nothing when nothing changed", async () => {
    vi.useFakeTimers(); vi.setSystemTime(new Date("2026-11-14T12:00:00Z"));
    clearRoutesCache();
    const calls = pending();
    const a = loadRoutes("claude"); calls[0].done({ agent: "claude", routes: [] }); await a;
    vi.setSystemTime(Date.now() + ROUTES_REFRESH_MS + 1);
    void loadRoutes("claude");
    expect(calls.length).toBe(1);
  });
  it("B4 a second visit to Routes lays the board out on its first paint (no skeleton)", async () => {
    clearRoutesCache();
    const calls = pending();
    const a = loadRoutes("claude"); calls[0].done({ agent: "claude", routes: [] }); await a;
    const Board = () => createElement("p", null, useRouteDocsSettled(["claude"]).settled ? "board" : "skeleton");
    expect(renderToStaticMarkup(createElement(Board))).toBe("<p>board</p>");
  });
});
