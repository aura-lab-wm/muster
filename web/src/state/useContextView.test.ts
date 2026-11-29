import { afterEach, describe, expect, it, vi } from "vitest";
import type { ContextPoint, ContextPush, ContextView } from "../api/types";
import { applyPush, createContextFeed, RETRY_MAX_MS, retryDelay, type FeedState } from "./useContextView";

const ID = "0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6d";
const pt = (n: number, total: number, extra: Partial<ContextPoint> = {}): ContextPoint => ({ n, turn: 1, call: n, t: n, total, cache_read: null, trimmed: false, ...extra });
const doc = (rev: number, series: ContextPoint[], total = 100): ContextView => ({
  session: ID, agent: "claude", live: true, supported: true, origin: "agent", not_reported: [], reason: null,
  latest: { total } as ContextView["latest"], series, rev, changed_at: 1, latest_in_turn: true, running: null, turn_tools: [],
});
const push = (rev: number, from: number, points: ContextPoint[], total = 200, session = ID): ContextPush => {
  const { series: _s, ...view } = doc(rev, [], total);
  return { type: "context", session, rev, from, view, points };
};

describe("a context push", () => {
  it("adds the new points and replaces the changed ones, numbered from `from`", () => {
    const v = doc(3, [pt(1, 10), pt(2, 20)]);
    const r = applyPush(v, push(4, 2, [pt(2, 25, { end: true }), pt(3, 30)]));
    expect(r).not.toBe("stale");
    const nv = r as ContextView;
    expect(nv.series.map((p) => [p.n, p.total])).toEqual([[1, 10], [2, 25], [3, 30]]);
    expect(nv.rev).toBe(4);
    expect(nv.latest?.total).toBe(200);
  });
  it("keeps the breakdown it holds when the push leaves it out (unchanged)", () => {
    const m = push(4, 2, [pt(2, 20)]);
    delete m.view.latest;
    const r = applyPush(doc(3, [pt(1, 10)], 123), m) as ContextView;
    expect(r.latest?.total).toBe(123);
    expect(r.series.length).toBe(2);
  });
  it("is old when its revision is not above the view's", () => {
    expect(applyPush(doc(5, [pt(1, 10)]), push(5, 2, [pt(2, 20)]))).toBe("stale");
    expect(applyPush(doc(5, [pt(1, 10)]), push(4, 2, [pt(2, 20)]))).toBe("stale");
  });
  it("says points were missed when it starts after the view's last point + 1", () => {
    expect(applyPush(doc(1, [pt(1, 10)]), push(9, 4, [pt(4, 40)]))).toBe("gap");
    expect(applyPush(doc(1, []), push(2, 1, [pt(1, 10)]))).not.toBe("gap");
  });
});

describe("sharing what a push leaves unchanged", () => {
  it("keeps the held series when the push adds no point, and a new one when it does", () => {
    const v = doc(3, [pt(1, 10), pt(2, 20)]);
    const same = applyPush(v, push(4, 3, [])) as ContextView;
    expect(same.series).toBe(v.series);
    const more = applyPush(v, push(4, 3, [pt(3, 30)])) as ContextView;
    expect(more.series).not.toBe(v.series);
    expect(more.series.map((p) => p.n)).toEqual([1, 2, 3]);
  });
  it("keeps the held breakdown and origins when the push repeats them, and takes them when they differ", () => {
    const v = { ...doc(3, [pt(1, 10)], 100), origins: { total: "agent" as const } };
    const echo = push(4, 2, []);
    echo.view = { ...echo.view, latest: { total: 100 } as ContextView["latest"], origins: { total: "agent" } };
    const r = applyPush(v, echo) as ContextView;
    expect(r.latest).toBe(v.latest);
    expect(r.origins).toBe(v.origins);
    expect(r.rev).toBe(4);
    const changed = push(5, 2, []);
    changed.view = { ...changed.view, latest: { total: 111 } as ContextView["latest"], origins: { total: "muster" } };
    const c = applyPush(r, changed) as ContextView;
    expect(c.latest?.total).toBe(111);
    expect(c.origins).toEqual({ total: "muster" });
  });
  it("replaces the points from `from` on even when the array is held for the no-point case", () => {
    const v = doc(3, [pt(1, 10), pt(2, 20)]);
    const r = applyPush(v, push(4, 2, [pt(2, 22)])) as ContextView;
    expect(r.series.map((p) => p.total)).toEqual([10, 22]);
  });
});

/** A fake server: reads answer when `answer()` is called (or fail on `fail()`); pushes go through `send`. */
function rig(first: ContextView) {
  const reads: { res: (v: ContextView) => void; rej: (e: Error) => void }[] = [];
  let listener: ((m: ContextPush | null) => void) | null = null;
  const states: FeedState[] = [];
  let next = first;
  const feed = createContextFeed(ID, () => new Promise<ContextView>((res, rej) => reads.push({ res, rej })), (l) => { listener = l; return () => { listener = null; }; }, (s) => states.push(s));
  // promise callbacks only (no timer), so it works under fake timers too
  const flush = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };
  return {
    feed, states, reads,
    setNext: (v: ContextView) => { next = v; },
    answer: async () => { const r = reads.shift(); r?.res(next); await flush(); },
    fail: async (msg = "HTTP 502") => { const r = reads.shift(); r?.rej(new Error(msg)); await flush(); },
    send: (m: ContextPush | null) => listener?.(m),
    last: () => states[states.length - 1],
    subscribed: () => listener !== null,
  };
}

describe("the Context window's live feed", () => {
  it("reads once, then follows the pushes with no other read", async () => {
    const r = rig(doc(1, [pt(1, 10)]));
    expect(r.reads.length).toBe(1);
    await r.answer();
    expect(r.last().view?.series.length).toBe(1);
    r.send(push(2, 2, [pt(2, 20)]));
    r.send(push(3, 3, [pt(3, 30)]));
    expect(r.last().view?.series.map((p) => p.total)).toEqual([10, 20, 30]);
    expect(r.reads.length).toBe(0);
    // another session's push is not ours
    r.send(push(9, 4, [pt(4, 99)], 1, "other"));
    expect(r.last().view?.series.length).toBe(3);
  });
  it("tells the page nothing for a push that is not newer than its view", async () => {
    const r = rig(doc(5, [pt(1, 10)]));
    await r.answer();
    const n = r.states.length;
    const held = r.last();
    r.send(push(5, 2, [pt(2, 20)]));
    r.send(push(4, 2, [pt(2, 20)]));
    expect(r.states.length).toBe(n);
    expect(r.last()).toBe(held);
    r.send(push(6, 2, [pt(2, 20)]));
    expect(r.states.length).toBe(n + 1);
    expect(r.last().view?.series.length).toBe(2);
  });
  it("applies the pushes that came before the first read answered, and never goes back to an older read", async () => {
    const r = rig(doc(1, [pt(1, 10)]));
    r.send(push(2, 2, [pt(2, 20)]));
    await r.answer();
    expect(r.last().view?.series.map((p) => p.total)).toEqual([10, 20]);
    // a refresh whose answer is older than what the pushes gave
    r.feed.refresh();
    expect(r.last().refreshing).toBe(true);
    r.send(push(3, 3, [pt(3, 30)]));
    r.setNext(doc(2, [pt(1, 10), pt(2, 20)]));
    await r.answer();
    expect(r.last().view?.rev).toBe(3);
    expect(r.last().refreshing).toBe(false);
  });
  it("reads again on a gap and after a reconnect (whatever revision the server is at then)", async () => {
    const r = rig(doc(5, [pt(1, 10)]));
    await r.answer();
    r.send(push(9, 5, [pt(5, 50)]));
    expect(r.reads.length).toBe(1);
    r.setNext(doc(9, [pt(1, 10), pt(2, 20), pt(3, 30), pt(4, 40), pt(5, 50)]));
    await r.answer();
    expect(r.last().view?.series.length).toBe(5);
    r.send(null); // the socket came back: the server may have restarted, its revisions too
    r.setNext(doc(1, [pt(1, 7)]));
    await r.answer();
    expect(r.last().view?.rev).toBe(1);
  });
  it("stops on close", async () => {
    const r = rig(doc(1, []));
    await r.answer();
    const n = r.states.length;
    r.feed.close();
    expect(r.subscribed()).toBe(false);
    r.feed.refresh();
    expect(r.reads.length).toBe(0);
    expect(r.states.length).toBe(n);
  });
});

describe("the Context window after a failed first read", () => {
  afterEach(() => { vi.useRealTimers(); });
  it("a valid push reads again: one failed GET and a push is not an empty page forever", async () => {
    vi.useFakeTimers();
    const r = rig(doc(1, [pt(1, 10)]));
    await r.fail("connection refused");
    expect(r.last().view).toBeNull();
    expect(r.last().error).toBe("connection refused");
    r.send(push(2, 2, [pt(2, 20)]));
    await vi.advanceTimersByTimeAsync(60_000);
    expect(r.reads.length).toBe(1);
    await r.answer();
    expect(r.last().view?.series.map((p) => p.total)).toEqual([10, 20]); // the read, then the push that asked for it
    expect(r.last().error).toBeNull();
    r.feed.close();
  });
  it("waits longer after each failed read, never more than RETRY_MAX_MS, and asks again only while pushes come", async () => {
    vi.useFakeTimers();
    expect([1, 2, 3, 4, 5, 6, 50].map(retryDelay)).toEqual([1000, 2000, 4000, 8000, 16000, RETRY_MAX_MS, RETRY_MAX_MS]);
    const r = rig(doc(1, [pt(1, 10)]));
    await r.fail();
    r.send(push(2, 2, [pt(2, 20)]));
    r.send(push(3, 3, [pt(3, 30)])); // a burst of pushes asks once
    await vi.advanceTimersByTimeAsync(retryDelay(1) - 1);
    expect(r.reads.length).toBe(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(r.reads.length).toBe(1);
    await r.fail();
    // no push since that read began: nothing more is asked, however long the page stays open
    await vi.advanceTimersByTimeAsync(10 * RETRY_MAX_MS);
    expect(r.reads.length).toBe(0);
    r.send(push(4, 4, [pt(4, 40)]));
    await vi.advanceTimersByTimeAsync(retryDelay(2) - 1);
    expect(r.reads.length).toBe(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(r.reads.length).toBe(1);
    // a push while that read is on its way: when it fails too, the next read is due after the third wait
    r.send(push(5, 5, [pt(5, 50)]));
    await r.fail();
    await vi.advanceTimersByTimeAsync(retryDelay(3) - 1);
    expect(r.reads.length).toBe(0);
    await vi.advanceTimersByTimeAsync(1);
    expect(r.reads.length).toBe(1);
    r.setNext(doc(3, [pt(1, 10), pt(2, 20), pt(3, 30)]));
    await r.answer();
    expect(r.last().view?.series.map((p) => p.total)).toEqual([10, 20, 30, 40, 50]);
    r.feed.close();
  });
  it("Refresh during the wait reads at once and only once; close stops the wait", async () => {
    vi.useFakeTimers();
    const r = rig(doc(1, [pt(1, 10)]));
    await r.fail();
    r.send(push(2, 2, [pt(2, 20)]));
    r.feed.refresh();
    expect(r.reads.length).toBe(1);
    await vi.advanceTimersByTimeAsync(RETRY_MAX_MS);
    expect(r.reads.length).toBe(1);
    await r.fail();
    r.send(push(3, 3, [pt(3, 30)]));
    r.feed.close();
    await vi.advanceTimersByTimeAsync(RETRY_MAX_MS);
    expect(r.reads.length).toBe(0);
  });
  it("another session's pushes do not ask for this one's view", async () => {
    vi.useFakeTimers();
    const r = rig(doc(1, [pt(1, 10)]));
    await r.fail();
    r.send(push(2, 2, [pt(2, 20)], 200, "other"));
    await vi.advanceTimersByTimeAsync(RETRY_MAX_MS);
    expect(r.reads.length).toBe(0);
    r.feed.close();
  });
});
