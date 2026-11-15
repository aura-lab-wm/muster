import type { SessionState } from "./events";

/** What the Changes section refetches on: it moves when a turn completes or a file diff arrives, not only at mount. */
export function changesKey(log: Pick<SessionState, "turns" | "open">): string {
  const done = log.turns.filter((t) => t.endT != null).length;
  const files = log.turns.reduce((a, t) => a + Object.keys(t.files).length, 0);
  return `${log.turns.length}:${done}:${log.open ?? "-"}:${files}`;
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
  snapTurns: { n: number; files: { path: string; added: number; removed: number }[] }[] | undefined,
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
