import type { SharedWork } from "../api/types";
import type { SessionState } from "./events";

/** What the Changes section refetches on: it moves when a turn completes or a file diff arrives, not only at mount. */
export function changesKey(log: Pick<SessionState, "turns" | "open">): string {
  const done = log.turns.filter((t) => t.endT != null).length;
  const files = log.turns.reduce((a, t) => a + Object.keys(t.files).length, 0);
  return `${log.turns.length}:${done}:${log.open ?? "-"}:${files}`;
}

/**
 * Whether the Changes section would draw the same thing for both logs: the same turns (number, ended or not) and, per
 * turn, the same files with the same added/removed counts. A streamed text chunk changes none of these, so the section
 * stays still; a second edit to an already changed file changes its counts, so it draws again (`changesKey` alone,
 * which counts paths, would miss that).
 */
export function sameChanges(a: Pick<SessionState, "turns" | "open">, b: Pick<SessionState, "turns" | "open">): boolean {
  if (a.open !== b.open || a.turns.length !== b.turns.length) return false;
  for (let i = 0; i < a.turns.length; i++) {
    const x = a.turns[i];
    const y = b.turns[i];
    if (x === y) continue;
    if (x.n !== y.n || (x.endT == null) !== (y.endT == null)) return false;
    if (x.files === y.files) continue;
    const xk = Object.keys(x.files);
    if (xk.length !== Object.keys(y.files).length) return false;
    for (const k of xk) {
      const fx = x.files[k];
      const fy = y.files[k];
      if (!fy || fx.added !== fy.added || fx.removed !== fy.removed) return false;
    }
  }
  return true;
}

/** The newest turn that changed files, from the log's structured diffs or the snapshot record (a shell edit has no diff event). */
export function latestChanged<L extends { n: number }, S extends { n: number }>(logTurn: L | null, snapTurn: S | null): { from: "log"; turn: L } | { from: "snap"; turn: S } | null {
  if (logTurn && snapTurn) return snapTurn.n > logTurn.n ? { from: "snap", turn: snapTurn } : { from: "log", turn: logTurn };
  if (logTurn) return { from: "log", turn: logTurn };
  if (snapTurn) return { from: "snap", turn: snapTurn };
  return null;
}

export type FileStat = { added: number; removed: number };
export interface Undoable { n: number; files: Record<string, FileStat>; from: "log" | "snap" }

/**
 * The last turn that can be undone: the one the Changes panel shows. It reads the log's structured diffs and the
 * server's snapshot record together, so a turn that edited files through a shell command counts.
 */
export function lastUndoable(
  logTurns: { n: number; files: Record<string, FileStat> }[] | undefined,
  snapTurns: { n: number; files: { path: string; added: number; removed: number }[]; shared?: SharedWork[] }[] | undefined,
): Undoable | null {
  const logTurn = [...(logTurns ?? [])].reverse().find((t) => Object.keys(t.files).length) ?? null;
  const snapTurn = [...(snapTurns ?? [])].reverse().find((t) => t.files.length) ?? null;
  const latest = latestChanged(logTurn, snapTurn);
  if (!latest) return null;
  if (latest.from === "log") return { n: latest.turn.n, files: latest.turn.files, from: "log" };
  return { n: latest.turn.n, files: Object.fromEntries(latest.turn.files.map((f) => [f.path, { added: f.added, removed: f.removed }])), from: "snap" };
}

/** The toast after an undo: the turn, how many files, and the ref that redoes it. */
export function undoToast(u: Undoable, redoRef: string): string {
  const k = Object.keys(u.files).length;
  return `Undid turn ${String(u.n).padStart(2, "0")} (${k} file${k === 1 ? "" : "s"}). Redo ref ${redoRef}`;
}

/** What a failed read of the server's snapshot record means for undo: nothing is undone, and the toast says so. */
export const UNREADABLE_TOAST = "Couldn't read this session's changes; nothing was undone";

export type UndoPick = { kind: "ok"; undoable: Undoable } | { kind: "none" } | { kind: "unreadable" };

/**
 * One selector for every undo entry point (Cmd-Z, the palette, the Changes panel). The log's diffs alone are not
 * enough: a shell-only turn 2 has none, so on its own the log would name turn 1 and undo would revert both turns.
 * A failed snapshot read (`snapTurns` null) therefore picks nothing.
 */
export function pickUndo(
  logTurns: Parameters<typeof lastUndoable>[0],
  snapTurns: Parameters<typeof lastUndoable>[1] | null,
): UndoPick {
  if (snapTurns === null) return { kind: "unreadable" };
  const u = lastUndoable(logTurns, snapTurns);
  if (!u) return { kind: "none" };
  if (!snapTurns?.some((t) => t.n === u.n && t.files.length)) return { kind: "unreadable" };
  return { kind: "ok", undoable: u };
}

const pad = (n: number) => String(n).padStart(2, "0");

/**
 * What undoing a turn would also revert, in one sentence shown beside its Undo button before it is pressed (null:
 * nothing). Undo puts the whole work tree back, so another session's turns that ran during this turn, or after it, are
 * reverted too. `name` gives an agent's display name.
 */
export function sharedNote(shared: SharedWork[] | undefined, name: (agent: string) => string = (a) => a): string | null {
  if (!shared?.length) return null;
  const who = shared.map((s) => {
    const parts: string[] = [];
    // a turn with no recorded end (still running, or its process stopped) may not have changed anything yet
    if (s.turns.length) parts.push(`turn${s.turns.length === 1 ? "" : "s"} ${s.turns.map(pad).join(", ")}${s.unknown_end ? ", not ended" : ""}`);
    if (s.undos.length) parts.push(`${s.undos.length} undo${s.undos.length === 1 ? "" : "s"}`);
    return `${s.agent ? name(s.agent) : `session ${s.session.slice(0, 8)}`} (${parts.join(", ")})`;
  });
  const one = shared.length === 1;
  const when = shared.some((s) => s.during) ? "during this turn" : "after this turn";
  // A turn counts when the tree differs between its start and end snapshots, or when it has not ended. A turn
  // that ran beside this one shares its snapshots' tree, so what it changed cannot be told from what this turn
  // changed: only a turn that ran after this one, and ended, is known to have changed files itself.
  const did = shared.some((s) => s.unknown_end || s.during) ? "worked in this tree" : "changed files";
  return `${one ? "Another session" : "Other sessions"} ${did} ${when}: ${who.join(", ")}. Undo puts the whole work tree back, so it reverts ${one ? "that session's" : "their"} changes too.`;
}

/** The toast when the last turn's undo would revert another session's work: nothing is undone without asking. */
export function sharedToast(n: number): string {
  return `Turn ${pad(n)} was not undone: it would also revert another session's changes. Open Changes to confirm`;
}

/** Undo the last turn with file changes and return the toast. A failed read undoes nothing, and neither does a turn
 *  whose undo would revert another session's work (the Changes panel asks first). */
export async function undoLast(o: {
  logTurns: Parameters<typeof lastUndoable>[0];
  readChanges: () => Promise<{ turns: NonNullable<Parameters<typeof lastUndoable>[1]> }>;
  undo: (n: number) => Promise<{ redo_ref: string }>;
}): Promise<string> {
  const doc = await o.readChanges().catch(() => null);
  const pick = pickUndo(o.logTurns, doc ? doc.turns : null);
  if (pick.kind === "unreadable") return UNREADABLE_TOAST;
  if (pick.kind === "none") return "No turn with file changes to undo";
  if (doc?.turns.find((t) => t.n === pick.undoable.n)?.shared?.length) return sharedToast(pick.undoable.n);
  const r = await o.undo(pick.undoable.n);
  return undoToast(pick.undoable, r.redo_ref);
}
