import { afterEach, describe, expect, it, vi } from "vitest";
import { api, forgetInflight, prefetchEvents, resetEventsPrefetch, setServerUp } from "./client";
import { visibleInterval } from "./query";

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

describe("a stopped server (Windows CI: ERR_CONNECTION_REFUSED from a page whose server was gone)", () => {
  afterEach(() => setServerUp(true));
  it("while the socket says the server is gone, no GET is sent to it; it rejects at once", async () => {
    const calls = pending();
    setServerUp(false);
    await expect(api.sessions()).rejects.toThrow(/not reachable/);
    expect(calls).toHaveLength(0);
    setServerUp(true);
    const p = api.sessions();
    expect(calls).toHaveLength(1);
    calls[0].done([]);
    await expect(p).resolves.toEqual([]);
  });
  it("a poll that falls while the server is gone runs once when it is back", () => {
    vi.useFakeTimers();
    try {
      const fn = vi.fn();
      const stop = visibleInterval(fn, 1000, undefined);
      setServerUp(false);
      vi.advanceTimersByTime(3500);
      expect(fn).not.toHaveBeenCalled();
      setServerUp(true);
      expect(fn).toHaveBeenCalledTimes(1);
      vi.advanceTimersByTime(1000);
      expect(fn).toHaveBeenCalledTimes(2);
      stop();
    } finally { vi.useRealTimers(); }
  });
});
