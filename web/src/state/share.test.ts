import { describe, expect, it } from "vitest";
import { initSession, reduceAll, reduceEvent } from "./events";
import { shareState } from "./share";
import type { MusterEvent } from "../api/types";

const ev = (e: Partial<MusterEvent> & { type: string }, t: number): MusterEvent => ({ t, ...e }) as unknown as MusterEvent;

function played(n: number) {
  const evs: { seq: number; event: MusterEvent }[] = [];
  let seq = 0;
  let t = 0;
  for (let turn = 1; turn <= n; turn++) {
    evs.push({ seq: ++seq, event: ev({ type: "user_prompt", text: `p${turn}`, steer: false }, ++t) });
    evs.push({ seq: ++seq, event: ev({ type: "chunk", role: "agent", text: `reply ${turn}` }, ++t) });
    evs.push({ seq: ++seq, event: ev({ type: "tool_call", id: `c${turn}`, kind: "read", title: "cat", locations: ["a"], status: "ok" }, ++t) });
    evs.push({ seq: ++seq, event: ev({ type: "turn_end", stop_reason: "end_turn", duration_ms: 5 }, ++t) });
  }
  return { evs, seq, t };
}

describe("shareState", () => {
  it("keeps the previous object for every item and turn a new chunk did not touch", () => {
    const { evs, seq, t } = played(5);
    const prev = reduceAll("s", evs);
    const open = reduceEvent(prev, ev({ type: "user_prompt", text: "next", steer: false }, t + 1), seq + 1);
    const base = shareState(prev, open);
    const chunk = reduceEvent(base, ev({ type: "chunk", role: "agent", text: "hel" }, t + 2), seq + 2);
    const next = shareState(base, chunk);
    // every settled item and turn is the very same object as before the chunk
    const settled = base.items.length - 1;
    for (let i = 0; i < settled; i++) expect(next.items[i]).toBe(base.items[i]);
    for (let i = 0; i < 5; i++) expect(next.turns[i]).toBe(base.turns[i]);
    // the live one changed
    expect(next.items[next.items.length - 1]).not.toBe(base.items[base.items.length - 1]);
    expect(next.items[next.items.length - 1]).toMatchObject({ k: "agent", text: "hel" });
  });

  it("a chunk that adds text to the live item gives a new item with the new text, others shared", () => {
    const { evs, seq, t } = played(2);
    let s = reduceAll("s", evs);
    s = shareState(undefined, reduceEvent(s, ev({ type: "user_prompt", text: "go", steer: false }, t + 1), seq + 1));
    s = shareState(s, reduceEvent(s, ev({ type: "chunk", role: "agent", text: "a" }, t + 2), seq + 2));
    const before = s;
    const after = shareState(before, reduceEvent(before, ev({ type: "chunk", role: "agent", text: "b" }, t + 3), seq + 3));
    const live = after.items[after.items.length - 1];
    expect(live).toMatchObject({ k: "agent", text: "ab" });
    expect(live).not.toBe(before.items[before.items.length - 1]);
    expect(after.items[0]).toBe(before.items[0]);
  });

  it("reuses the whole items array when nothing visible changed", () => {
    const { evs } = played(3);
    const prev = reduceAll("s", evs);
    const again = shareState(prev, reduceEvent(prev, ev({ type: "raw" }, 99), 999));
    expect(again.items).toBe(prev.items);
    expect(again.turns).toBe(prev.turns);
  });

  it("a finished turn's row that gets output is a new row, the rest of the trace is shared", () => {
    const base = initSession("s");
    let s = reduceEvent(base, ev({ type: "user_prompt", text: "x", steer: false }, 1), 1);
    s = reduceEvent(s, ev({ type: "tool_call", id: "r1", kind: "read", title: "cat", locations: ["a"], status: "running" }, 2), 2);
    s = shareState(base, s);
    const n = shareState(s, reduceEvent(s, ev({ type: "tool_update", id: "r1", status: "ok", output_delta: "x" }, 3), 3));
    const trace = n.items.find((i) => i.k === "trace");
    expect(trace && trace.k === "trace" && trace.rows[0].output).toBe("x");
    expect(n.items[0]).toBe(s.items[0]);
  });
});
