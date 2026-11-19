import { describe, expect, it, vi } from "vitest";
import type { AuraEvent } from "../api/types";
import { changesKey, latestChanged, lastUndoable, pickUndo, undoLast, undoToast, UNREADABLE_TOAST } from "./changes";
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

describe("lastUndoable", () => {
  const logT = (n: number, files: Record<string, { added: number; removed: number }>) => ({ n, files });
  const snapT = (n: number, paths: string[]) => ({ n, files: paths.map((path) => ({ path, added: 1, removed: 0 })) });
  it("structured-only", () => {
    const u = lastUndoable([logT(1, { "a.txt": { added: 2, removed: 1 } })], []);
    expect(u?.n).toBe(1); expect(u?.from).toBe("log"); expect(Object.keys(u!.files)).toEqual(["a.txt"]);
  });
  it("shell-only (no structured diff, snapshot has the files)", () => {
    const u = lastUndoable([logT(1, {})], [snapT(1, ["a.txt", "b.txt"])]);
    expect(u?.n).toBe(1); expect(u?.from).toBe("snap"); expect(Object.keys(u!.files)).toHaveLength(2);
    expect(undoToast(u!, "undo-1")).toBe("Undid turn 01 (2 files). Redo ref undo-1");
  });
  it("mixed: the newer turn wins, and a tie keeps the log's diffs", () => {
    expect(lastUndoable([logT(1, { "a": { added: 1, removed: 0 } })], [snapT(1, ["a"]), snapT(2, ["x"])])?.n).toBe(2);
    expect(lastUndoable([logT(2, { "a": { added: 1, removed: 0 } })], [snapT(2, ["a", "b"])])?.from).toBe("log");
  });
  it("none", () => {
    expect(lastUndoable([logT(1, {})], [snapT(1, [])])).toBeNull();
    expect(lastUndoable(undefined, undefined)).toBeNull();
  });
  it("toast uses the singular for one file", () => {
    expect(undoToast({ n: 7, files: { a: { added: 1, removed: 0 } }, from: "log" }, "r")).toBe("Undid turn 07 (1 file). Redo ref r");
  });
});

describe("undo when the snapshot record cannot be read", () => {
  const logT = (n: number, files: Record<string, { added: number; removed: number }>) => ({ n, files });
  const snapT = (n: number, paths: string[]) => ({ n, files: paths.map((path) => ({ path, added: 1, removed: 0 })) });
  const log = [logT(1, { "a.txt": { added: 2, removed: 1 } }), logT(2, {})];
  it("picks nothing, instead of the older log-only turn 1", () => {
    expect(pickUndo(log, null)).toEqual({ kind: "unreadable" });
    expect(lastUndoable(log, undefined)?.n).toBe(1); // the trap: the log alone names turn 1
  });
  it("undoLast never calls undo and says so", async () => {
    const undo = vi.fn(async () => ({ redo_ref: "r" }));
    const msg = await undoLast({ logTurns: log, readChanges: () => Promise.reject(new Error("503")), undo });
    expect(msg).toBe(UNREADABLE_TOAST);
    expect(undo).not.toHaveBeenCalled();
  });
  it("a good read still undoes the newest changed turn (the shell-only turn 2)", async () => {
    const undo = vi.fn(async () => ({ redo_ref: "r2" }));
    const msg = await undoLast({ logTurns: log, readChanges: async () => ({ turns: [snapT(1, ["a.txt"]), snapT(2, ["b.txt"])] }), undo });
    expect(undo).toHaveBeenCalledWith(2);
    expect(msg).toBe("Undid turn 02 (1 file). Redo ref r2");
  });
});

it("keeps Undo unavailable for a reported edit with no complete snapshot", () => {
  expect(pickUndo([{ n: 1, files: { "a.txt": { added: 1, removed: 0 } } }], [])).toEqual({ kind: "unreadable" });
});

it("places unavailable replay intervals and recording failures in the transcript", () => {
  const log = reduceAll("s", [
    { seq: 4, event: { session: "s", t: 0, type: "log_gap", from: 1, to: 4, dropped: 4 } },
    { seq: 5, event: { session: "s", t: 1, type: "recording_issue", store: "turns", turn: 1, message: "Could not save turn usage." } },
  ]);
  expect(log.lastSeq).toBe(5);
  expect(log.items.map(i => i.k === "note" && i.text)).toEqual(["Events 1–4 are unavailable.", "Could not save turn usage."]);
});
