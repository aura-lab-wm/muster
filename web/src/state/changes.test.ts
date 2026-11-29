import { describe, expect, it, vi } from "vitest";
import type { MusterEvent } from "../api/types";
import { changesKey, latestChanged, lastUndoable, pickUndo, sameChanges, sharedNote, sharedToast, undoLast, undoToast, UNREADABLE_TOAST } from "./changes";
import { reduceAll } from "./events";

const run = (evs: MusterEvent[]) => reduceAll("s", evs.map((event, i) => ({ seq: i + 1, event })));

describe("changes refresh key", () => {
  it("moves at turn_end even when no structured file diff was emitted (a shell edit)", () => {
    const open = run([{ type: "user_prompt", t: 1, text: "edit" } as MusterEvent, { type: "chunk", t: 2, role: "agent", text: "ok" } as MusterEvent]);
    const done = run([{ type: "user_prompt", t: 1, text: "edit" } as MusterEvent, { type: "chunk", t: 2, role: "agent", text: "ok" } as MusterEvent, { type: "turn_end", t: 3, stop_reason: "end_turn", duration_ms: 2 } as MusterEvent]);
    expect(Object.keys(done.turns[0].files)).toHaveLength(0);
    expect(changesKey(open)).not.toBe(changesKey(done));
  });
});

describe("changes section comparator", () => {
  const base: MusterEvent[] = [
    { type: "user_prompt", t: 1, text: "edit" } as MusterEvent,
    { type: "tool_call", t: 2, id: "a", kind: "edit", title: "e", status: "running", locations: ["f.ts"] } as MusterEvent,
    { type: "tool_update", t: 3, id: "a", status: "ok", output_delta: null, diff: { path: "f.ts", old: "a\n", new: "b\n" } } as MusterEvent,
  ];
  const reEdit = { type: "tool_call", t: 4, id: "b", kind: "edit", title: "e", status: "running", locations: ["f.ts"] } as MusterEvent;
  const reEditDiff = { type: "tool_update", t: 5, id: "b", status: "ok", output_delta: null, diff: { path: "f.ts", old: "a\n", new: "b\nc\nd\n" } } as MusterEvent;

  it("draws again when an already changed file is edited again in the same turn", () => {
    const once = run(base);
    const twice = run([...base, reEdit, reEditDiff]);
    expect(Object.keys(twice.turns[0].files)).toEqual(["f.ts"]);
    expect(twice.turns[0].files["f.ts"]).not.toEqual(once.turns[0].files["f.ts"]);
    // the path count is the same, so the refetch key alone cannot tell these apart
    expect(changesKey(once)).toBe(changesKey(twice));
    expect(sameChanges(once, twice)).toBe(false);
  });

  it("stays still for a streamed text chunk, and moves at turn end", () => {
    const before = run(base);
    const chunk = run([...base, { type: "chunk", t: 6, role: "agent", text: "done" } as MusterEvent]);
    const ended = run([...base, { type: "turn_end", t: 7, stop_reason: "end_turn", duration_ms: 6 } as MusterEvent]);
    expect(chunk.turns[0]).not.toBe(before.turns[0]);
    expect(sameChanges(before, chunk)).toBe(true);
    expect(sameChanges(before, ended)).toBe(false);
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

describe("undo when another session worked in the same tree", () => {
  const snapT = (n: number, paths: string[]) => ({ n, files: paths.map((path) => ({ path, added: 1, removed: 0 })) });
  const codex = { session: "7f3a2b1c-9d4e-4f5a-8b6c-0d1e2f3a4b5c", agent: "codex", turns: [2], undos: [], during: true, unknown_end: false };
  it("says before the press whose changes the undo would revert", () => {
    expect(sharedNote(undefined)).toBeNull();
    expect(sharedNote([])).toBeNull();
    expect(sharedNote([codex], (a) => (a === "codex" ? "Codex" : a))).toBe(
      "Another session worked in this tree during this turn: Codex (turn 02). Undo puts the whole work tree back, so it reverts that session's changes too.",
    );
    const later = { ...codex, turns: [3, 4], undos: ["undo-1"], during: false };
    const unnamed = { session: "19c2ab34-0000-4000-8000-000000000000", agent: null, turns: [1], undos: [], during: false, unknown_end: true };
    expect(sharedNote([later, unnamed])).toBe(
      "Other sessions worked in this tree after this turn: codex (turns 03, 04, 1 undo), session 19c2ab34 (turn 01, not ended). Undo puts the whole work tree back, so it reverts their changes too.",
    );
  });
  it("says changed files only for an ended turn that ran after this one", () => {
    const after = { session: "7f3a2b1c-9d4e-4f5a-8b6c-0d1e2f3a4b5c", agent: "codex", turns: [4], undos: [], during: false, unknown_end: false };
    expect(sharedNote([after], (a) => (a === "codex" ? "Codex" : a))).toBe(
      "Another session changed files after this turn: Codex (turn 04). Undo puts the whole work tree back, so it reverts that session's changes too.",
    );
  });
  it("does not say a turn that has not ended changed files", () => {
    const running = { session: "a1b2c3d4-0000-4000-8000-000000000000", agent: "agy", turns: [1], undos: [], during: true, unknown_end: true };
    expect(sharedNote([running], (a) => (a === "agy" ? "Antigravity" : a))).toBe(
      "Another session worked in this tree during this turn: Antigravity (turn 01, not ended). Undo puts the whole work tree back, so it reverts that session's changes too.",
    );
  });
  it("Cmd-Z never reverts another session's work without asking", async () => {
    const undo = vi.fn(async () => ({ redo_ref: "r" }));
    const msg = await undoLast({ logTurns: [], readChanges: async () => ({ turns: [{ ...snapT(1, ["a.txt"]), shared: [codex] }] }), undo });
    expect(undo).not.toHaveBeenCalled();
    expect(msg).toBe(sharedToast(1));
    // a turn nobody else overlapped is undone as before
    const alone = await undoLast({ logTurns: [], readChanges: async () => ({ turns: [{ ...snapT(1, ["a.txt"]), shared: [] }] }), undo });
    expect(undo).toHaveBeenCalledWith(1);
    expect(alone).toBe("Undid turn 01 (1 file). Redo ref r");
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
