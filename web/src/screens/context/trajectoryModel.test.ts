import { describe, expect, it } from "vitest";
import type { MusterEvent, ContextChange } from "../../api/types";
import { normalizeEvents } from "../../api/normalize";
import real from "../../api/fixtures/events-real.json";
import { reduceAll } from "../../state/events";
import { eventTiming, selectedTrajectoryRow, trajectoryEvents, trajectorySpan } from "./trajectoryModel";

const event = (t: number, fields: Partial<MusterEvent>): MusterEvent => ({ session: "s", t, ...fields } as MusterEvent);
const play = (events: MusterEvent[]) => reduceAll("s", events.map((event, i) => ({ event, seq: i + 1 })));

describe("turn trajectory", () => {
  it("uses the replay's event clock for messages, steps and total time", () => {
    const log = reduceAll("s", normalizeEvents(real.events));
    const turn = log.turns[0];
    const rows = trajectoryEvents(log, turn, false);
    const span = trajectorySpan(turn, rows, log.lastT);
    expect(span).toBe(205); // the agent's reported execution time is only 2 ms
    expect(rows.map(r => r.seq)).toEqual([2, 3, 5, 11, 15]);
    expect(eventTiming(rows[2], turn, span)).toMatchObject({ offset: 203, duration: 2 });
    expect(rows[3].detail).toMatchObject({ kind: "tool", invocation: "ls -la", output: "total 0", patches: [{ path: "/work/a.txt" }] });
  });

  it("starts at the first prompt even when a baseline usage report opened the reducer's first turn", () => {
    const log = play([
      event(10, { type: "usage", context_used: 300, context_size: 1000 }),
      event(8010, { type: "user_prompt", text: "go" }),
      event(8020, { type: "turn_end", duration_ms: 7, stop_reason: "done" }),
    ]);
    const turn = log.turns[0];
    const rows = trajectoryEvents(log, turn, false);
    expect(trajectorySpan(turn, rows, log.lastT)).toBe(10);
    expect(eventTiming(rows[0], turn, 10).offset).toBe(0);
  });

  it("keeps equal-time compactions in recording order and inside their own turn", () => {
    const log = play([
      event(10, { type: "user_prompt", text: "a" }),
      event(10, { type: "compaction", before: null, after: null }),
      event(10, { type: "chunk", role: "agent", text: "ok" }),
      event(20, { type: "turn_end", duration_ms: 10, stop_reason: "done" }),
      event(40, { type: "user_prompt", text: "b" }),
      event(45, { type: "user_prompt", text: "more", steer: true }),
    ]);
    expect(trajectoryEvents(log, log.turns[0], false).map(r => r.title)).toEqual(["Prompt received", "Compaction notice", "Assistant response"]);
    const steer = trajectoryEvents(log, log.turns[1], true)[1];
    expect(steer.title).toBe("Steering message");
    expect(eventTiming(steer, log.turns[1], 5)).toMatchObject({ left: 100, width: 0, offset: 5 });
  });

  it("reconciles reported, legacy, recovered and observed boundaries by their stable history IDs", () => {
    const log = play([
      event(10, { type: "user_prompt", text: "go" }),
      event(20, { type: "compaction", before: null, after: null }),
      event(20, { type: "compaction", before: null, after: null }),
    ]);
    const base: ContextChange = { id: 7, t: 20, turn: 1, kind: "compaction", trigger: null, before: null, after: null,
      before_source: null, after_source: null, removed: [], retained: [], summarized: [], sections: [] };
    const rows = trajectoryEvents(log, log.turns[0], true, [
      { ...base, seq: 2, completion_unknown: true }, { ...base, id: 8, seq: 3 }, { ...base, id: 9, t: 21 },
      { ...base, id: 10, t: 22, kind: "clearing" }, { ...base, id: 11, t: 23, kind: "decrease" },
      { ...base, id: 12, turn: 2 },
    ]);
    expect(rows.map(r => [r.key, r.title])).toEqual([
      ["item-1", "Prompt received"], ["change-7", "Compaction notice"], ["change-8", "Compact context"],
      ["change-9", "Compact context"], ["change-10", "Targeted clearing"], ["change-11", "Context decrease"],
    ]);
    expect(rows[1].seq).toBe(2);
    expect(rows[2].seq).toBe(3);
    expect(rows[1].detail).toMatchObject({ change: { completion_unknown: true } });
    const manual = { session: "s", turn: 1, visit: 1, key: rows[2].key };
    expect(selectedTrajectoryRow(rows, "s", 1, 1, manual, 7, true)?.key).toBe("change-8");
    expect(selectedTrajectoryRow(rows, "s", 1, 2, manual, 7, true)?.key).toBe("change-7");
    expect(selectedTrajectoryRow(rows, "s", 1, 2, { ...manual, visit: 2 }, 7, true)?.key).toBe("change-8");
  });

  it("shows progress through the latest live observation and keeps an unreported tool end unknown", () => {
    const start = [
      event(30, { type: "user_prompt", text: "go" }),
      event(90, { type: "tool_call", id: "1", kind: "run", title: "echo hi", tool: "shell", locations: [], status: "running" }),
      event(120, { type: "tool_update", id: "1", status: "running", output_delta: "hi", diff: null }),
    ];
    const open = play(start);
    const row = trajectoryEvents(open, open.turns[0], true)[1];
    expect(row).toMatchObject({ timing: "open", status: "running", label: "shell" });
    expect(eventTiming(row, open.turns[0], 90).duration).toBe(30);
    for (const last of [event(190, { type: "turn_end", duration_ms: 50, stop_reason: "done" }), event(190, { type: "exited", code: 1, signal: null })]) {
      const log = play([...start, last]);
      const stopped = trajectoryEvents(log, log.turns[0], false)[1];
      expect(stopped.timing).toBe("unreported");
      expect(eventTiming(stopped, log.turns[0], 160).duration).toBeNull();
    }
  });

  it("retains each file in a multi-file edit and separates later tool updates from a turn's elapsed time", () => {
    const log = play([
      event(200, { type: "user_prompt", text: "edit" }),
      event(201, { type: "tool_call", id: "1", kind: "edit", title: "patch", locations: [], status: "running" }),
      event(202, { type: "tool_update", id: "1", status: "running", output_delta: "", diff: { path: "a", old: null, new: "one" } }),
      event(203, { type: "tool_update", id: "1", status: "ok", output_delta: "done", diff: { path: "b", old: null, new: "two" } }),
      event(204, { type: "turn_end", duration_ms: 123, stop_reason: "done" }),
      event(208, { type: "compaction", before: 4, after: 2 }),
      event(1000, { type: "user_prompt", text: "again" }),
    ]);
    const turn = log.turns[0];
    const rows = trajectoryEvents(log, turn, false);
    expect(rows[1].detail).toMatchObject({ patches: [{ path: "a" }, { path: "b" }], output: "done" });
    expect(trajectorySpan(turn, rows, log.lastT)).toBe(8);
    expect(eventTiming(rows[2], turn, 8)).toMatchObject({ left: 100, offset: 8 });
  });
});
