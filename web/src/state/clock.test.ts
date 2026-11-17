import { describe, expect, it } from "vitest";
import { createClock } from "./clock";

/** A fake time source and timer queue: `run(ms)` moves time on and fires what fell due, in order. */
function fake(start = 1_000_000) {
  let t = start;
  let q: { at: number; fn: () => void; id: number }[] = [];
  let ids = 0;
  const setT = (fn: () => void, ms: number) => { const id = ++ids; q.push({ at: t + ms, fn, id }); return id; };
  const clearT = (id: unknown) => { q = q.filter((x) => x.id !== id); };
  const run = (ms: number) => {
    const end = t + ms;
    for (;;) {
      q.sort((a, b) => a.at - b.at);
      const next = q[0];
      if (!next || next.at > end) break;
      q.shift();
      t = next.at;
      next.fn();
    }
    t = end;
  };
  return { now: () => t, setT, clearT, run, pending: () => q.length };
}

describe("shared clock", () => {
  it("runs one timer for any number of readers, and none without readers", () => {
    const f = fake();
    const c = createClock(f.now, f.setT, f.clearT);
    expect(c.timers).toBe(0);
    const offs = Array.from({ length: 30 }, () => c.subscribe(1000, () => undefined));
    expect(f.pending()).toBe(1);
    offs.push(c.subscribe(60_000, () => undefined));
    expect(f.pending()).toBe(1);
    offs.forEach((o) => o());
    expect(f.pending()).toBe(0);
    expect(c.timers).toBe(0);
  });

  it("tells every reader of a period in the same tick, once per boundary", () => {
    const f = fake(1_000_250);
    const c = createClock(f.now, f.setT, f.clearT);
    const calls: string[] = [];
    c.subscribe(1000, () => calls.push(`a${f.now()}`));
    c.subscribe(1000, () => calls.push(`b${f.now()}`));
    f.run(3000);
    // boundaries at 1_001_000, 1_002_000, 1_003_000 (+2 ms slack): both readers each time, together
    expect(calls).toEqual(["a1001002", "b1001002", "a1002002", "b1002002", "a1003002", "b1003002"]);
    expect(c.get(1000)).toBe(1_003_002);
  });

  it("ticks a minute reader on the minute only, in the same task as the second readers", () => {
    const f = fake(59_990_000);
    let task = 0;
    const c = createClock(f.now, (fn, ms) => f.setT(() => { task++; fn(); }, ms), f.clearT);
    const sec: number[] = [], min: number[] = [];
    c.subscribe(1000, () => sec.push(task));
    c.subscribe(60_000, () => min.push(task));
    f.run(130_100); // to 60_120_100
    expect(min.length).toBe(3); // 60_000_000, 60_060_000, 60_120_000
    expect(sec.length).toBe(130); // 59_991_000 .. 60_120_000
    expect(task).toBe(130); // one timer callback per second, the minute ones included
    for (const t of min) expect(sec).toContain(t); // told in the same task as that second's readers
  });

  it("a minute-only reader wakes once a minute, not every second", () => {
    const f = fake(0);
    let n = 0;
    let fired = 0;
    const setT = (fn: () => void, ms: number) => f.setT(() => { fired++; fn(); }, ms);
    const c2 = createClock(f.now, setT, f.clearT);
    c2.subscribe(60_000, () => n++);
    f.run(10 * 60_000 + 10);
    expect(n).toBe(10);
    expect(fired).toBe(10);
  });

  it("the value is stable between ticks (a React snapshot)", () => {
    const f = fake(5_000_500);
    const c = createClock(f.now, f.setT, f.clearT);
    const off = c.subscribe(1000, () => undefined);
    const v = c.get(1000);
    f.run(400);
    expect(c.get(1000)).toBe(v);
    f.run(200);
    expect(c.get(1000)).not.toBe(v);
    off();
  });
});
