import { describe, expect, it } from "vitest";
import type { AuraEvent } from "../api/types";
import { changesKey, latestChanged } from "./changes";
import { reduceAll } from "./events";

const run = (evs: AuraEvent[]) => reduceAll("s", evs.map((event, i) => ({ seq: i + 1, event })));

describe("changes refresh key", () => {
  it("moves at turn_end even when no structured file diff was emitted (a shell edit)", () => {
    const open = run([{ type: "user_prompt", t: 1, text: "edit" } as AuraEvent, { type: "chunk", t: 2, role: "agent", text: "ok" } as AuraEvent]);
    const done = run([{ type: "user_prompt", t: 1, text: "edit" } as AuraEvent, { type: "chunk", t: 2, role: "agent", text: "ok" } as AuraEvent, { type: "turn_end", t: 3, stop_reason: "end_turn", duration_ms: 2 } as AuraEvent]);
    expect(Object.keys(done.turns[0].files)).toHaveLength(0);
    expect(changesKey(open)).not.toBe(changesKey(done));
  });
});

describe("latest changed turn", () => {
  it("prefers the newer of the log's diff turn and the snapshot record's turn", () => {
    expect(latestChanged({ n: 1 }, { n: 2 })?.from).toBe("snap");
    expect(latestChanged({ n: 2 }, { n: 2 })?.from).toBe("log");
    expect(latestChanged({ n: 1 }, null)?.from).toBe("log");
    expect(latestChanged(null, { n: 3 })?.turn.n).toBe(3);
    expect(latestChanged(null, null)).toBeNull();
  });
});
