import { describe, expect, it } from "vitest";
import type { MusterEvent, SeqEvent } from "../api/types";
import { catchUpPages } from "./catchup";

const ev = (seq: number): SeqEvent => ({ seq, event: { session: "s", t: seq, type: "chunk", role: "agent", text: "x" } as MusterEvent });

/** The server: pages of at most `limit` events after `since`. */
const server = (total: number, limit = 5000) => async (since: number) => {
  const events: SeqEvent[] = [];
  for (let n = since + 1; n <= total && events.length < limit; n++) events.push(ev(n));
  return { events, next: events.length ? events[events.length - 1].seq : since };
};

describe("catching up", () => {
  it("pages until it has all 12,000 events of a long idle session", async () => {
    let seq = 0;
    let got = 0;
    const pages = await catchUpPages(server(12_000), () => seq, (evs) => { got += evs.length; seq = evs[evs.length - 1].seq; });
    expect(seq).toBe(12_000);
    expect(got).toBe(12_000);
    expect(pages).toBe(3);
  });

  it("stops at once when there is nothing newer, and when a page makes no progress", async () => {
    let seq = 5;
    expect(await catchUpPages(server(5), () => seq, () => { throw new Error("nothing to apply"); })).toBe(0);
    // a page the store could not apply (seq did not move) must not loop forever
    let calls = 0;
    await catchUpPages(async () => { calls++; return { events: [ev(1)], next: 1 }; }, () => 0, () => undefined);
    expect(calls).toBe(1);
  });
});

describe("catching up an ended session", () => {
  const ended = (total: number, limit = 5000) => async (since: number) => {
    const events: SeqEvent[] = [];
    for (let n = since + 1; n <= total && events.length < limit; n++) events.push(ev(n));
    return { events, next: events.length ? events[events.length - 1].seq : since, live: false };
  };
  it("reads a short transcript with one request, not one plus an empty one", async () => {
    let seq = 0;
    const asked: number[] = [];
    const f = ended(9);
    await catchUpPages((since) => { asked.push(since); return f(since); }, () => seq, (evs) => { seq = evs[evs.length - 1].seq; });
    expect(seq).toBe(9);
    expect(asked).toEqual([0]);
  });
  it("still pages through a long one, and a live session still asks until a page is empty", async () => {
    let seq = 0;
    const asked: number[] = [];
    const f = ended(12_000);
    await catchUpPages((since) => { asked.push(since); return f(since); }, () => seq, (evs) => { seq = evs[evs.length - 1].seq; });
    expect(asked).toEqual([0, 5000, 10_000]);
    let lseq = 0;
    const live: number[] = [];
    await catchUpPages(async (since) => { live.push(since); const p = await ended(9)(since); return { ...p, live: true }; }, () => lseq, (evs) => { lseq = evs[evs.length - 1].seq; });
    expect(live).toEqual([0, 9]);
  });
});
