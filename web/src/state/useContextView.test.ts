import { describe, expect, it } from "vitest";
import type { ContextPoint, ContextPush, ContextView } from "../api/types";
import { applyPush, createContextFeed, type FeedState } from "./useContextView";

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

/** A fake server: reads answer when `answer()` is called; pushes go through `send`. */
function rig(first: ContextView) {
  const reads: ((v: ContextView) => void)[] = [];
  let listener: ((m: ContextPush | null) => void) | null = null;
  const states: FeedState[] = [];
  let next = first;
  const feed = createContextFeed(ID, () => new Promise<ContextView>((res) => reads.push(res)), (l) => { listener = l; return () => { listener = null; }; }, (s) => states.push(s));
  const flush = () => new Promise((r) => setTimeout(r, 0));
  return {
    feed, states, reads,
    setNext: (v: ContextView) => { next = v; },
    answer: async () => { const r = reads.shift(); r?.(next); await flush(); },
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
