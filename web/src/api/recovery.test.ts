// Astra round 4 (on 802cede): a read still on its way when the socket comes back, and a loader that followed its screen
// onto another key. Both failed there.
import { act, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { connectWs, resetSocketState } from "./client";
import { createQueryCache, queries, retryFailedOnReconnect } from "./query";
import { KEY, useMoney, watchMoneyDocs } from "./queries";
import { renderHook } from "../testing/renderHook";
import type { MoneyDoc } from "./types";

class FakeWs {
  static all: FakeWs[] = [];
  onopen: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  constructor(public url: unknown) { FakeWs.all.push(this); }
  close() { /* the test fires onclose */ }
}

/** A connection whose socket opened, then was lost; `back()` opens the reconnect. */
function lostConnection() {
  vi.stubGlobal("WebSocket", FakeWs);
  const g = globalThis as Record<string, unknown>;
  const doc = (g.document as Record<string, unknown> | undefined) ?? {};
  if (g.document === undefined) g.document = doc;
  (doc as Record<string, unknown>).baseURI = "http://127.0.0.1:1/";
  const sock = connectWs({ onMessage: () => undefined, onOpen: () => undefined, onState: () => undefined });
  FakeWs.all[0].onopen!();
  FakeWs.all[0].onclose!();
  return { sock, back: () => { vi.advanceTimersByTime(600); FakeWs.all.at(-1)!.onopen!(); } };
}

afterEach(() => { FakeWs.all = []; resetSocketState(); vi.useRealTimers(); vi.unstubAllGlobals(); queries.clear(); });

describe("a read on its way when the socket comes back (round 4 #1)", () => {
  it("fails after the recovery: asked again once, and the screen gets the answer", async () => {
    vi.useFakeTimers();
    const { sock, back } = lostConnection();
    const cache = createQueryCache();
    const off = retryFailedOnReconnect(cache);
    cache.subscribe("fleet", () => undefined);
    let reject!: (e: Error) => void;
    const fn = vi.fn()
      .mockImplementationOnce(() => new Promise((_, r) => { reject = r; }))
      .mockImplementation(() => Promise.resolve(["row"]));
    const first = cache.fetch("fleet", fn).catch(() => undefined);
    back(); // the socket is back while the read is still on its way
    reject(new Error("refused")); // ...and then it fails
    await first;
    await vi.runAllTimersAsync();
    expect(fn).toHaveBeenCalledTimes(2);
    expect(cache.peek("fleet")).toEqual(["row"]);
    // once only: a read that keeps failing is asked again once, not in a loop
    cache.subscribe("other", () => undefined);
    let rej2!: (e: Error) => void;
    const fn2 = vi.fn()
      .mockImplementationOnce(() => new Promise((_, r) => { rej2 = r; }))
      .mockImplementation(() => Promise.reject(new Error("still down")));
    const p2 = cache.fetch("other", fn2).catch(() => undefined);
    FakeWs.all.at(-1)!.onclose!();
    back();
    rej2(new Error("x"));
    await p2;
    await vi.runAllTimersAsync();
    expect(fn2).toHaveBeenCalledTimes(2);
    off();
    sock.close();
  });
});

describe("a retry on its way across a second recovery (Astra round 5)", () => {
  it("fails after the socket came back again: asked again for that recovery too", async () => {
    vi.useFakeTimers();
    const { sock, back } = lostConnection();
    const cache = createQueryCache();
    const off = retryFailedOnReconnect(cache);
    cache.subscribe("fleet", () => undefined);
    let rejectFirst!: (e: Error) => void;
    let rejectRetry!: (e: Error) => void;
    const fn = vi.fn()
      .mockImplementationOnce(() => new Promise((_, r) => { rejectFirst = r; }))
      .mockImplementationOnce(() => new Promise((_, r) => { rejectRetry = r; }))
      .mockImplementation(() => Promise.resolve(["row"]));
    const first = cache.fetch("fleet", fn).catch(() => undefined);
    back(); // recovery 1 while the first read is on its way
    rejectFirst(new Error("refused"));
    await first;
    await vi.advanceTimersByTimeAsync(0); // the retry starts
    expect(fn).toHaveBeenCalledTimes(2);
    FakeWs.all.at(-1)!.onclose!(); // lost again while the retry is on its way...
    back(); // ...and recovery 2
    rejectRetry(new Error("refused again"));
    await vi.runAllTimersAsync();
    expect(fn).toHaveBeenCalledTimes(3);
    expect(cache.peek("fleet")).toEqual(["row"]);
    off();
    sock.close();
  });
});

describe("a loader fills only its own key (round 4 #2: seven days stored as today)", () => {
  it("Today fails, switch to 7 days (fails), reconnect: money:today and the top bar keep today's value", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const { sock, back } = lostConnection();
    const off = retryFailedOnReconnect(queries);
    const bar: string[] = [];
    const unwatch = watchMoneyDocs((d) => bar.push((d as unknown as { since: string }).since), () => undefined);
    let down = true;
    vi.stubGlobal("fetch", async (u: string) => {
      if (down) throw new TypeError("Failed to fetch");
      const since = new URL(u, "http://x/").searchParams.get("since");
      return { ok: true, json: async () => ({ since }) } as Response;
    });
    vi.useRealTimers();
    let setSince!: (s: "today" | "7d") => void;
    const h = await renderHook(() => { const [since, set] = useState<"today" | "7d">("today"); setSince = set; return useMoney(since); });
    await act(async () => { setSince("7d"); });
    await h.settle();
    expect(queries.error(KEY.money("today"))).toBeTruthy();
    expect(queries.error(KEY.money("7d"))).toBeTruthy();
    down = false;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    back();
    vi.useRealTimers();
    await h.settle();
    expect((queries.peek(KEY.money("today")) as MoneyDoc & { since?: string } | undefined)?.since ?? "today").toBe("today");
    expect((queries.peek(KEY.money("7d")) as MoneyDoc & { since?: string } | undefined)?.since).toBe("7d");
    expect(bar.every((s) => s === "today")).toBe(true);
    h.unmount();
    unwatch();
    off();
    sock.close();
  });
});
