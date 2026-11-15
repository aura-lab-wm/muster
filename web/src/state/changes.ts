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
