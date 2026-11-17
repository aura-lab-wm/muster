import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { renderHook } from "../testing/renderHook";
import { createQueryCache, keepSame, useQuery, visibleInterval } from "./query";

const later = <T,>() => { let done: (v: T) => void = () => undefined; let fail: (e: Error) => void = () => undefined; const p = new Promise<T>((r, j) => { done = r; fail = j; }); return { p, done, fail }; };

describe("the query cache", () => {
  it("shares a request in flight with every caller", async () => {
    const c = createQueryCache();
    const fn = vi.fn(() => Promise.resolve({ n: 1 }));
    const [a, b] = [c.fetch("k", fn), c.fetch("k", fn)];
    expect(fn).toHaveBeenCalledTimes(1);
    expect(await a).toBe(await b);
  });
  it("serves an answer younger than staleMs with no request, and asks again after", async () => {
    let now = 1000;
    const c = createQueryCache(() => now);
    const fn = vi.fn(() => Promise.resolve(now));
    await c.fetch("k", fn, { staleMs: 500 });
    now += 400;
    expect(await c.fetch("k", fn, { staleMs: 500 })).toBe(1000);
    expect(fn).toHaveBeenCalledTimes(1);
    now += 200;
    expect(await c.fetch("k", fn, { staleMs: 500 })).toBe(1600);
    expect(fn).toHaveBeenCalledTimes(2);
  });
  it("an older request finishing after a newer one does not overwrite it (visits A, B, C)", async () => {
    const c = createQueryCache();
    const slow = later<string>();
    void c.fetch("money", () => slow.p);
    await c.fetch("money", () => Promise.resolve("newer"), { force: true });
    slow.done("older");
    await slow.p;
    await Promise.resolve();
    expect(c.peek("money")).toBe("newer");
  });
  it("keeps the held object when an answer has the same content, so nothing re-renders", async () => {
    const c = createQueryCache();
    const first = await c.fetch("k", () => Promise.resolve({ a: [1, 2] }));
    const second = await c.fetch("k", () => Promise.resolve({ a: [1, 2] }), { force: true });
    expect(second).toBe(first);
    const third = await c.fetch("k", () => Promise.resolve({ a: [1, 3] }), { force: true });
    expect(third).not.toBe(first);
    expect(keepSame(undefined, 5)).toBe(5);
  });
  it("a failed request keeps the last answer and is asked again next time", async () => {
    const c = createQueryCache();
    await c.fetch("k", () => Promise.resolve(1));
    await expect(c.fetch("k", () => Promise.reject(new Error("down")), { force: true })).rejects.toThrow("down");
    expect(c.peek("k")).toBe(1);
    expect(c.error("k")).toBe("down");
    expect(await c.fetch("k", () => Promise.resolve(2))).toBe(2);
    expect(c.error("k")).toBeUndefined();
  });
  it("invalidation asks again only for a key a screen is showing", async () => {
    const c = createQueryCache();
    const shown = vi.fn(() => Promise.resolve("s"));
    const hidden = vi.fn(() => Promise.resolve("h"));
    await c.fetch("shown", shown, { staleMs: 60_000 });
    await c.fetch("hidden", hidden, { staleMs: 60_000 });
    const off = c.subscribe("shown", () => undefined);
    c.invalidate((k) => k === "shown" || k === "hidden");
    expect(shown).toHaveBeenCalledTimes(2);
    expect(hidden).toHaveBeenCalledTimes(1);
    expect(c.fresh("hidden", 60_000)).toBe(false); // its next read asks
    off();
  });
  it("an answer stored from elsewhere is shared and wins over a request begun before it", async () => {
    const c = createQueryCache();
    const slow = later<string>();
    void c.fetch("money:today", () => slow.p);
    const seen: unknown[] = [];
    c.subscribe("money:today", () => seen.push(c.peek("money:today")));
    c.set("money:today", "from the bar");
    slow.done("late");
    await slow.p;
    await Promise.resolve();
    expect(c.peek("money:today")).toBe("from the bar");
    expect(seen).toEqual(["from the bar"]);
  });
  it("a request a newer one replaced answers with the newer answer: its caller never gets what the cache refused", async () => {
    const c = createQueryCache();
    const a = later<string>();
    const b = later<string>();
    const pa = c.fetch("k", () => a.p);
    const pb = c.fetch("k", () => b.p, { force: true });
    a.done("turn 1");
    b.done("turn 2");
    expect(await pb).toBe("turn 2");
    expect(await pa).toBe("turn 2");
    // replaced by an answer stored from elsewhere
    const s = later<string>();
    const ps = c.fetch("k", () => s.p, { force: true });
    c.set("k", "stored");
    s.done("late");
    expect(await ps).toBe("stored");
    // a replaced request that fails follows the newer one too: its failure is not the key's
    const f = later<string>();
    const g = later<string>();
    const pf = c.fetch("k", () => f.p, { force: true });
    const pg = c.fetch("k", () => g.p, { force: true });
    f.fail(new Error("down"));
    g.done("turn 3");
    expect(await pf).toBe("turn 3");
    expect(await pg).toBe("turn 3");
    expect(c.error("k")).toBeUndefined();
  });
});

describe("a screen on the cache", () => {
  it("paints the held answer on its first render, before any request", () => {
    const c = createQueryCache();
    c.set("fleet", ["claude", "codex"]);
    const View = () => {
      const q = useQuery<string[]>("fleet", () => new Promise(() => undefined), { cache: c });
      return createElement("p", null, q.data ? q.data.join(",") : "skeleton");
    };
    expect(renderToStaticMarkup(createElement(View))).toBe("<p>claude,codex</p>");
  });
});

describe("a screen on the cache while answers race (a turn's end invalidates a request already on its way)", () => {
  const twoRequests = () => {
    const a = later<string>();
    const b = later<string>();
    const queue = [a, b];
    const fn = vi.fn(() => queue.shift()!.p);
    return { a, b, fn };
  };
  it("shows the cache's newest answer: the late answer of the request the invalidation replaced does not bring turn 1 back", async () => {
    const c = createQueryCache();
    const { a, b, fn } = twoRequests();
    const h = await renderHook(() => useQuery<string>("session:s1", fn, { cache: c }));
    expect(fn).toHaveBeenCalledTimes(1); // A
    c.invalidate("session:s1"); // the turn ended: B
    expect(fn).toHaveBeenCalledTimes(2);
    b.done("turn 2");
    await h.settle();
    expect(h.current().data).toBe("turn 2");
    a.done("turn 1"); // A, begun before the turn ended, answers last
    await h.settle();
    expect(c.peek("session:s1")).toBe("turn 2");
    expect(h.current().data).toBe("turn 2");
    expect(h.current().error).toBeNull();
    expect(h.current().refreshing).toBe(false);
    h.unmount();
  });
  it("the failure of the request the invalidation replaced is not shown over the newer answer", async () => {
    const c = createQueryCache();
    const { a, b, fn } = twoRequests();
    const h = await renderHook(() => useQuery<string>("session:s1", fn, { cache: c }));
    c.invalidate("session:s1");
    b.done("turn 2");
    await h.settle();
    a.fail(new Error("connection reset"));
    await h.settle();
    expect(c.error("session:s1")).toBeUndefined();
    expect(h.current().error).toBeNull();
    expect(h.current().data).toBe("turn 2");
    h.unmount();
  });
  it("an older answer arriving while the newer request is still on its way is not painted (the cache never held it)", async () => {
    const c = createQueryCache();
    c.set("session:s1", "turn 0");
    const { a, b, fn } = twoRequests();
    const h = await renderHook(() => useQuery<string>("session:s1", fn, { cache: c }));
    c.invalidate("session:s1");
    a.done("turn 1");
    await h.settle();
    expect(h.current().data).toBe("turn 0");
    expect(h.current().refreshing).toBe(true);
    b.done("turn 2");
    await h.settle();
    expect(h.current().data).toBe("turn 2");
    expect(h.current().refreshing).toBe(false);
    h.unmount();
  });
  it("the newest request's own failure is shown, and the next answer clears it", async () => {
    const c = createQueryCache();
    const a = later<string>();
    const b = later<string>();
    const queue = [a, b];
    const h = await renderHook(() => useQuery<string>("doctor", () => queue.shift()!.p, { cache: c }));
    a.fail(new Error("down"));
    await h.settle();
    expect(h.current().error).toBe("down");
    const answers = h.current().answers;
    h.current().reload();
    await h.settle();
    b.done("ok");
    await h.settle();
    expect(h.current().error).toBeNull();
    expect(h.current().data).toBe("ok");
    expect(h.current().answers).toBe(answers + 1);
    h.unmount();
  });
});

describe("polls", () => {
  const fakeDoc = () => {
    const ls = new Set<() => void>();
    return {
      visibilityState: "visible" as DocumentVisibilityState,
      addEventListener: (_: string, f: () => void) => ls.add(f),
      removeEventListener: (_: string, f: () => void) => ls.delete(f),
      fire() { ls.forEach((f) => f()); },
    };
  };
  it("do not run while the page is hidden, and catch up once when it shows", () => {
    vi.useFakeTimers();
    const doc = fakeDoc();
    const fn = vi.fn();
    const stop = visibleInterval(fn, 1000, doc as unknown as Document);
    vi.advanceTimersByTime(2000);
    expect(fn).toHaveBeenCalledTimes(2);
    doc.visibilityState = "hidden";
    vi.advanceTimersByTime(10_000);
    expect(fn).toHaveBeenCalledTimes(2);
    doc.visibilityState = "visible";
    doc.fire();
    expect(fn).toHaveBeenCalledTimes(3); // one catch-up, not ten
    doc.fire();
    expect(fn).toHaveBeenCalledTimes(3);
    stop();
    vi.advanceTimersByTime(5000);
    expect(fn).toHaveBeenCalledTimes(3);
    vi.useRealTimers();
  });
});
