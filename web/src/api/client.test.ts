import { afterEach, describe, expect, it, vi } from "vitest";
import { api, connectWs, forgetInflight, pollsHeld, prefetchEvents, resetEventsPrefetch, resetSocketState } from "./client";
import { createQueryCache, retryFailedOnReconnect, visibleInterval } from "./query";

afterEach(() => { vi.unstubAllGlobals(); forgetInflight(); resetEventsPrefetch(); });

/** A fetch whose answers the test releases: one entry per request made. */
function pending() {
  const calls: { url: string; method: string; done: (body: unknown) => void }[] = [];
  vi.stubGlobal("fetch", (u: string, init?: RequestInit) => new Promise<Response>((res) => {
    calls.push({ url: u, method: init?.method ?? "GET", done: (body) => res({ ok: true, json: async () => body } as Response) });
  }));
  return calls;
}

describe("doctor", () => {
  it("asks to run the check again with the flag spelling the server parses (refresh=true)", async () => {
    const urls: string[] = [];
    vi.stubGlobal("fetch", async (u: string) => {
      urls.push(u);
      return { ok: true, json: async () => ({}) } as Response;
    });
    await api.doctor(true);
    await api.doctor();
    expect(urls).toEqual(["api/v1/doctor?refresh=true", "api/v1/doctor"]);
  });
});

describe("requests in flight", () => {
  it("three panels asking for one session's detail at once send one request and get one answer", async () => {
    const calls = pending();
    const a = api.session("s1");
    const b = api.session("s1");
    const c = api.session("s1");
    expect(calls.map((x) => x.url)).toEqual(["api/v1/sessions/s1"]);
    calls[0].done({ id: "s1", turns: [] });
    expect(await a).toBe(await b);
    expect(await c).toBe(await a);
  });
  it("a read asked for after a write does not get an answer begun before it", async () => {
    const calls = pending();
    void api.session("s1");
    void api.prompt("s1", "hi");
    void api.session("s1");
    expect(calls.map((x) => `${x.method} ${x.url}`)).toEqual(["GET api/v1/sessions/s1", "POST api/v1/sessions/s1/prompt", "GET api/v1/sessions/s1"]);
  });
  it("once one has answered, the next read asks again", async () => {
    const calls = pending();
    const a = api.fleet();
    calls[0].done([]);
    await a;
    void api.fleet();
    expect(calls.length).toBe(2);
  });
});

describe("session events", () => {
  it("asks for an explicit page size, so a short page of an ended session can end the catch-up", async () => {
    const calls = pending();
    void api.events("s1", 0);
    expect(calls[0].url).toBe("api/v1/sessions/s1/events?since=0&limit=5000");
  });
  it("the first read after a hover uses the page fetched ahead, once", async () => {
    const calls = pending();
    prefetchEvents("s2");
    expect(calls.length).toBe(1);
    calls[0].done({ events: [{ seq: 1, event: { type: "notice", t: 1, level: "info", message: "x" } }], next: 1, live: false });
    const page = await api.events("s2", 0);
    expect(page.events.length).toBe(1);
    expect(calls.length).toBe(1); // no second request
    void api.events("s2", 0);
    expect(calls.length).toBe(2); // used once only
  });
  it("is not fetched ahead for a session whose transcript was read lately", () => {
    const calls = pending();
    void api.events("s3", 0);
    prefetchEvents("s3");
    expect(calls.length).toBe(1);
  });
});

/** A WebSocket the test drives: every socket the client opens, with its handlers. */
class FakeWs {
  static all: FakeWs[] = [];
  onopen: (() => void) | null = null;
  onclose: (() => void) | null = null;
  onmessage: ((e: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  constructor(public url: unknown) { FakeWs.all.push(this); }
  close() { /* the test fires onclose itself, as late as it likes */ }
}

describe("polls, the socket and one-shot reads (Astra round 3)", () => {
  afterEach(() => { FakeWs.all = []; resetSocketState(); vi.useRealTimers(); });
  const connect = () => {
    vi.stubGlobal("WebSocket", FakeWs);
    vi.stubGlobal("document", { baseURI: "http://127.0.0.1:1/", visibilityState: "visible", addEventListener: () => undefined, removeEventListener: () => undefined });
    return connectWs({ onMessage: () => undefined, onOpen: () => undefined, onState: () => undefined });
  };

  it("NEW 2: a one-shot read is never held by the socket: sent even while a socket is lost", async () => {
    vi.useFakeTimers();
    connect();
    FakeWs.all[0].onopen!();
    FakeWs.all[0].onclose!(); // the socket is lost
    expect(pollsHeld()).toBe(true);
    const calls = pending();
    const p = api.fleet();
    expect(calls).toHaveLength(1); // HTTP may answer while the socket cannot (the server's 429 for a 17th socket)
    calls[0].done([]);
    await expect(p).resolves.toEqual([]);
  });

  it("NEW 2: a socket the server refused (never opened) holds no poll", () => {
    vi.useFakeTimers();
    connect();
    FakeWs.all[0].onclose!(); // 429: closed before it opened
    expect(pollsHeld()).toBe(false);
  });

  it("NEW 3: a stale socket's late close does not hold the polls of the socket that replaced it", () => {
    vi.useFakeTimers();
    connect();
    const a = FakeWs.all[0];
    a.onopen!();
    a.onclose!(); // lost: polls held, a reconnect is scheduled
    vi.advanceTimersByTime(600);
    const b = FakeWs.all[1];
    b.onopen!(); // back
    expect(pollsHeld()).toBe(false);
    a.onclose!(); // A's late close
    a.onopen!();
    expect(pollsHeld()).toBe(false);
    // and a disposed connection's callbacks touch nothing either
    const s = connect();
    const c = FakeWs.all.at(-1)!;
    c.onopen!();
    s.close();
    c.onclose!();
    expect(pollsHeld()).toBe(false);
  });

  it("a poll held while the socket is lost runs once when the current socket is back", () => {
    vi.useFakeTimers();
    connect();
    FakeWs.all[0].onopen!();
    const fn = vi.fn();
    const stop = visibleInterval(fn, 1000, undefined);
    FakeWs.all[0].onclose!();
    vi.advanceTimersByTime(3500);
    expect(fn).not.toHaveBeenCalled();
    FakeWs.all.at(-1)!.onopen!();
    expect(fn).toHaveBeenCalledTimes(1);
    stop();
  });

  it("NEW 1: a mounted reader whose read failed while the socket was lost asks again once when it is back", async () => {
    vi.useFakeTimers();
    connect();
    FakeWs.all[0].onopen!();
    const cache = createQueryCache();
    const off = cache.subscribe("fleet", () => undefined);
    let up = false;
    const fn = vi.fn(() => (up ? Promise.resolve(["row"]) : Promise.reject(new Error("refused"))));
    FakeWs.all[0].onclose!();
    await cache.fetch("fleet", fn).catch(() => undefined);
    expect(cache.error("fleet")).toBe("refused");
    up = true;
    retryFailedOnReconnect(cache);
    FakeWs.all.at(-1)!.onopen!();
    await vi.runAllTimersAsync();
    expect(fn).toHaveBeenCalledTimes(2);
    expect(cache.peek("fleet")).toEqual(["row"]);
    // a key nobody shows is not asked again
    off();
    up = false;
    await cache.fetch("other", () => Promise.reject(new Error("x"))).catch(() => undefined);
    FakeWs.all.at(-1)!.onclose!();
    vi.advanceTimersByTime(600);
    FakeWs.all.at(-1)!.onopen!();
    expect(fn).toHaveBeenCalledTimes(2);
  });
});
