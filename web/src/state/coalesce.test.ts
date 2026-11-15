import { describe, expect, it } from "vitest";
import { createCoalescer, evictAfterFlush, planBatch, type Msg, type Schedule } from "./coalesce";

/** A schedule the test steps by hand: `tick()` is the next animation frame. */
function manual() {
  let cb: (() => void) | null = null;
  let scheduled = 0;
  let cancelled = 0;
  const schedule: Schedule = (f) => {
    scheduled++;
    cb = f;
    return () => { cancelled++; cb = null; };
  };
  return { schedule, tick: () => { const f = cb; cb = null; f?.(); }, get scheduled() { return scheduled; }, get cancelled() { return cancelled; }, pending: () => cb !== null };
}

describe("createCoalescer", () => {
  it("hands over everything pushed within one frame as one batch, in order", () => {
    const m = manual();
    const batches: number[][] = [];
    const c = createCoalescer<number>((b) => batches.push(b), m.schedule);
    for (let i = 1; i <= 500; i++) c.push(i);
    expect(batches).toEqual([]);
    expect(m.scheduled).toBe(1); // one frame was asked for, not 500
    m.tick();
    expect(batches).toHaveLength(1);
    expect(batches[0]).toHaveLength(500);
    expect(batches[0][0]).toBe(1);
    expect(batches[0][499]).toBe(500);
  });

  it("starts a new batch for what arrives after the frame", () => {
    const m = manual();
    const batches: number[][] = [];
    const c = createCoalescer<number>((b) => batches.push(b), m.schedule);
    c.push(1);
    m.tick();
    c.push(2);
    c.push(3);
    m.tick();
    expect(batches).toEqual([[1], [2, 3]]);
  });

  it("flush() delivers now and the frame then finds nothing", () => {
    const m = manual();
    const batches: number[][] = [];
    const c = createCoalescer<number>((b) => batches.push(b), m.schedule);
    c.push(1);
    c.push(2);
    c.flush();
    expect(batches).toEqual([[1, 2]]);
    expect(m.pending()).toBe(false);
    m.tick();
    expect(batches).toHaveLength(1);
    c.flush(); // empty: no empty batch
    expect(batches).toHaveLength(1);
  });

  it("cancel() drops the queue and the scheduled frame", () => {
    const m = manual();
    const batches: number[][] = [];
    const c = createCoalescer<number>((b) => batches.push(b), m.schedule);
    c.push(1);
    c.cancel();
    m.tick();
    expect(batches).toEqual([]);
    expect(c.size).toBe(0);
    c.push(9); // usable again
    m.tick();
    expect(batches).toEqual([[9]]);
  });

  it("an item pushed while the batch is delivered goes to the next frame", () => {
    const m = manual();
    const batches: number[][] = [];
    const c = createCoalescer<number>((b) => { batches.push(b); if (b[0] === 1) c.push(2); }, m.schedule);
    c.push(1);
    m.tick();
    expect(batches).toEqual([[1]]);
    m.tick();
    expect(batches).toEqual([[1], [2]]);
  });
});

describe("planBatch", () => {
  const ev = (session: string, seq: number) => ({ session, seq, event: `e${seq}` });
  const last = (m: Record<string, number>) => (id: string) => m[id] ?? 0;

  it("applies a contiguous run per session and keeps order", () => {
    const p = planBatch(last({ a: 4 }), [ev("a", 5), ev("a", 6), ev("a", 7)]);
    expect(p.apply.get("a")?.map((x) => x.seq)).toEqual([5, 6, 7]);
    expect(p.gaps).toEqual([]);
  });

  it("interleaved sessions are planned independently", () => {
    const p = planBatch(last({}), [ev("a", 1), ev("b", 1), ev("a", 2), ev("b", 2)]);
    expect(p.apply.get("a")?.map((x) => x.seq)).toEqual([1, 2]);
    expect(p.apply.get("b")?.map((x) => x.seq)).toEqual([1, 2]);
  });

  it("drops a duplicate and an old event", () => {
    const p = planBatch(last({ a: 5 }), [ev("a", 3), ev("a", 5), ev("a", 6), ev("a", 6)]);
    expect(p.apply.get("a")?.map((x) => x.seq)).toEqual([6]);
    expect(p.gaps).toEqual([]);
  });

  it("a hole reports a gap and stops that session at the hole, the others go on", () => {
    const p = planBatch(last({ a: 1, b: 1 }), [ev("a", 2), ev("a", 4), ev("a", 5), ev("b", 2)]);
    expect(p.apply.get("a")?.map((x) => x.seq)).toEqual([2]);
    expect(p.gaps).toEqual(["a"]);
    expect(p.apply.get("b")?.map((x) => x.seq)).toEqual([2]);
  });

  it("a session with no log yet starts at seq 1; a later first event is a gap", () => {
    expect(planBatch(last({}), [ev("n", 1)]).apply.get("n")).toHaveLength(1);
    const p = planBatch(last({}), [ev("n", 3)]);
    expect(p.apply.size).toBe(0);
    expect(p.gaps).toEqual(["n"]);
  });
});

describe("evicting a log with an event still queued", () => {
  /** A log table, a coalescer wired to planBatch the way the store does it, and what each batch applied or called a gap. */
  function rig() {
    const m = manual();
    const lastSeq = new Map([["s", 10]]);
    const applied: number[] = [];
    const gaps: string[] = [];
    const c = createCoalescer<Msg<string>>((batch) => {
      const p = planBatch((id) => lastSeq.get(id) ?? 0, batch);
      p.apply.forEach((evs, id) => { for (const e of evs) { applied.push(e.seq); lastSeq.set(id, e.seq); } });
      gaps.push(...p.gaps);
    }, m.schedule);
    return { c, lastSeq, applied, gaps };
  }
  it("the old order (evict, then flush) reads the queued exit as a gap and would refetch the transcript", () => {
    const r = rig();
    r.c.push({ session: "s", seq: 11, event: "exit" });
    r.lastSeq.delete("s"); // the sessions snapshot evicted the log
    r.c.flush();
    expect(r.gaps).toEqual(["s"]);
  });
  it("evictAfterFlush applies the queued exit first, so there is no gap", () => {
    const r = rig();
    r.c.push({ session: "s", seq: 11, event: "exit" });
    evictAfterFlush(["s"], () => r.c.flush(), (ids) => ids.forEach((id) => r.lastSeq.delete(id)));
    expect(r.applied).toEqual([11]);
    expect(r.gaps).toEqual([]);
    expect(r.lastSeq.has("s")).toBe(false);
  });
  it("flushes nothing when nothing is evicted", () => {
    let flushed = 0;
    evictAfterFlush([], () => flushed++, () => undefined);
    expect(flushed).toBe(0);
  });
});
