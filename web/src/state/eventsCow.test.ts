// The reducer clones on write: an event copies only the tail it touches, and a state it was given is never edited.
import { describe, expect, it } from "vitest";
import type { MusterEvent } from "../api/types";
import { applyBatch, initSession, reduceAll, reduceEvent } from "./events";
import { shareState } from "./share";

const E = (e: Record<string, unknown>): MusterEvent => e as unknown as MusterEvent;
let clock = 0;
const ev = (e: Record<string, unknown>): MusterEvent => E({ t: (clock += 10), ...e });

/** Every kind of event the reducer handles, over two turns, with a note that carries an older turn number. */
function script(): MusterEvent[] {
  clock = 0;
  return [
    ev({ type: "session_started", agent: "claude", build: "b", route: "r", model_reported: "claude-opus-5", capabilities: {} }),
    ev({ type: "user_prompt", text: "one" }),
    ev({ type: "chunk", role: "thought", text: "hmm " }),
    ev({ type: "chunk", role: "thought", text: "ok" }),
    ev({ type: "message_end", role: "thought" }),
    ev({ type: "chunk", role: "agent", text: "Hello " }),
    ev({ type: "chunk", role: "agent", text: "world" }),
    ev({ type: "message_end", role: "agent" }),
    ev({ type: "tool_input", bytes: 120 }),
    ev({ type: "tool_call", id: "a", kind: "run", title: "ls", tool: "Bash", locations: [], status: "running" }),
    ev({ type: "tool_update", id: "a", status: "ok", output_delta: "x" }),
    ev({ type: "tool_call", id: "b", kind: "edit", title: "edit", tool: "Edit", locations: ["f.ts"], status: "running" }),
    ev({ type: "tool_update", id: "b", status: "ok", diff: { path: "f.ts", old: "a\n", new: "b\n" } }),
    ev({ type: "plan", entries: [{ content: "x", status: "pending" }] }),
    ev({ type: "usage", output: 50, input: 10, context_used: 1000, context_size: 10000, cache_read: 5 }),
    ev({ type: "rate_limit", window: "5h", used_pct: 5, resets_at: null }),
    ev({ type: "permission_request", id: "p1", tool: "run", title: "t", options: ["allow_once"] }),
    ev({ type: "permission_decided", id: "p1", option: "allow_once", by: "user" }),
    ev({ type: "context_usage", snapshot: { autocompact_threshold: 80, autocompact_enabled: true, max: 100 } }),
    ev({ type: "compaction", before: 900, after: 100 }),
    ev({ type: "turn_end", duration_ms: 10, stop_reason: "end_turn" }),
    ev({ type: "user_prompt", text: "two" }),
    ev({ type: "chunk", role: "agent", text: "second " }),
    ev({ type: "tool_call", id: "c", kind: "run", title: "pwd", tool: "Bash", locations: [], status: "running" }),
    // a recording issue about the FIRST turn lands among the second turn's items
    ev({ type: "recording_issue", store: "x", turn: 1, message: "late" }),
    ev({ type: "tool_call", id: "d", kind: "run", title: "date", tool: "Bash", locations: [], status: "running" }),
    ev({ type: "notice", level: "info", message: "n" }),
    ev({ type: "error", kind: "k", message: "boom", retryable: false }),
    ev({ type: "log_gap", dropped: 2 }),
    ev({ type: "context_version", n: 2, summary: "s", applied_via: "resume", restored_from: null }),
    ev({ type: "usage", output: 90, context_used: 1200 }),
    ev({ type: "turn_end", duration_ms: 5, stop_reason: "end_turn" }),
    ev({ type: "exited", code: 0, signal: null }),
  ];
}

function deepFreeze<T>(x: T, seen = new Set<unknown>()): T {
  if (x === null || typeof x !== "object" || seen.has(x)) return x;
  seen.add(x);
  for (const v of Object.values(x as object)) deepFreeze(v, seen);
  return Object.freeze(x);
}

const seqd = (evs: MusterEvent[], from = 1) => evs.map((event, i) => ({ seq: from + i, event }));

describe("copy-on-write reduction", () => {
  it("never edits the state it is given: every event reduces a deeply frozen state", () => {
    let s = initSession("s");
    script().forEach((e, i) => {
      deepFreeze(s);
      s = reduceEvent(s, e, i + 1); // a write into the frozen previous state throws
    });
    expect(s.lastSeq).toBe(script().length);
  });

  it("a batch gives the state one event at a time gives, and leaves the one it started from alone", () => {
    const evs = seqd(script());
    let one = initSession("s");
    for (const e of evs) one = reduceEvent(one, e.event, e.seq);
    expect(applyBatch(initSession("s"), evs)).toEqual(one);
    // any split of the log into batches
    for (const cut of [1, 5, 13, 24, 25, 26, 30]) {
      const a = applyBatch(deepFreeze(applyBatch(initSession("s"), evs.slice(0, cut))), evs.slice(cut));
      expect(a).toEqual(one);
    }
    expect(reduceAll("s", evs)).toEqual(one);
  });

  it("closes the rows of a turn that sit behind a note carrying an older turn number", () => {
    const s = reduceAll("s", seqd(script()).slice(0, 26)); // up to and including tool "d", the note is before it
    const second = s.items.filter((i) => i.k === "trace" && i.turn === 2).flatMap((i) => (i.k === "trace" ? i.rows : []));
    // rows of turn 2 are counted across the note: c is 1, d is 2
    expect(second.map((r) => [r.id, r.n])).toEqual([["c", 1], ["d", 2]]);
    const end = reduceEvent(s, ev({ type: "turn_end", duration_ms: 1, stop_reason: "end_turn" }), 27);
    const closed = end.items.filter((i) => i.k === "trace" && i.turn === 2).flatMap((i) => (i.k === "trace" ? i.rows : []));
    expect(closed.every((r) => r.endMs !== null && r.status === "ok")).toBe(true);
  });

  it("a streamed chunk copies only the tail: earlier items, rows and turns are the held objects", () => {
    const base = reduceAll("s", seqd(script()).slice(0, 25));
    const next = reduceEvent(base, ev({ type: "chunk", role: "agent", text: "more" }), 26);
    const last = base.items.length - 1;
    // the items before the streaming one (and its turn-1 neighbours) are untouched
    for (let i = 0; i < last; i++) expect(next.items[i]).toBe(base.items[i]);
    expect(next.turns[0]).toBe(base.turns[0]);
    expect(next.turns[1]).not.toBe(base.turns[1]);
    expect(base.turns[1].live).not.toBe(next.turns[1].live);
  });

  it("a point of the speed spark is replaced, not edited: the earlier state keeps what it showed", () => {
    let s = reduceAll("s", seqd([ev({ type: "user_prompt", text: "p" })]));
    s = reduceEvent(s, E({ type: "chunk", role: "agent", text: "aaaa aaaa", t: 5000 }), 2);
    const before = s.turns[0].samples.map((p) => ({ ...p }));
    const same = reduceEvent(s, E({ type: "chunk", role: "agent", text: " bbbb bbbb bbbb bbbb", t: 5000 }), 3);
    expect(s.turns[0].samples).toEqual(before);
    expect(same.turns[0].samples[same.turns[0].samples.length - 1].out).toBeGreaterThan(before[before.length - 1].out);
  });

  it("an equal reduction keeps the held items and turns (shareState)", () => {
    const prev = reduceAll("s", seqd(script()));
    const again = shareState(prev, applyBatch(prev, [{ seq: prev.lastSeq + 1, event: ev({ type: "raw" }) }]));
    expect(again.items).toBe(prev.items);
    expect(again.turns).toBe(prev.turns);
  });
});


describe("replaying a long transcript", () => {
  it("stays linear: tens of thousands of events with hundreds of turns take milliseconds, not seconds", () => {
    clock = 0;
    const evs: MusterEvent[] = [ev({ type: "session_started", agent: "claude", build: "b", route: "r", model_reported: "m", capabilities: {} })];
    for (let k = 0; k < 800; k++) {
      evs.push(ev({ type: "user_prompt", text: `p${k}` }));
      for (let i = 0; i < 30; i++) {
        evs.push(ev({ type: "chunk", role: "agent", text: "w " }));
        evs.push(ev({ type: "tool_call", id: `c${k}-${i}`, kind: "read", title: "r", tool: "Read", locations: [], status: "running" }));
        evs.push(ev({ type: "tool_update", id: `c${k}-${i}`, status: "ok", output_delta: "o" }));
      }
      evs.push(ev({ type: "turn_end", duration_ms: 1, stop_reason: "end_turn" }));
    }
    const t0 = performance.now();
    const s = reduceAll("s", seqd(evs));
    const ms = performance.now() - t0;
    expect(s.turns).toHaveLength(800);
    expect(s.items.filter((i) => i.k === "trace")).toHaveLength(800 * 30);
    expect(ms).toBeLessThan(400); // about 10 ms here; scanning every item for every tool call took over a second
  });
});
