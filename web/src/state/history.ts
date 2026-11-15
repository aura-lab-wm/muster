// Which session logs the page holds. A running session keeps its log (events arrive over the
// socket and the Needs you inbox reads it). An ended session's transcript is fetched only when it
// is opened, and the ones opened before stay in a small least-recently-used set; everything else
// is dropped, so opening the page with 50 recorded sessions fetches none of them and a long
// afternoon of browsing holds a handful, not all.
import { isEnded } from "../format";
import type { SessionSummary } from "../api/types";

/** Ended sessions kept besides the open one. */
export const KEEP_ENDED = 3;
/** Transcript requests in flight at once. */
export const MAX_FETCHES = 3;

export interface Plan {
  /** Sessions whose log is missing and wanted: fetch these. */
  fetch: string[];
  /** Sessions whose log is held and no longer wanted: drop these. */
  drop: string[];
}

/**
 * What to fetch and what to drop, given the session list, the one selected, the order the ended
 * ones were opened in (`recent`, newest first) and the logs held now (`have`).
 */
export function planHistory(
  sessions: Pick<SessionSummary, "id" | "status">[],
  selected: string | null,
  recent: string[],
  have: Iterable<string>,
  keep = KEEP_ENDED,
): Plan {
  const wanted = new Set<string>();
  for (const s of sessions) if (!isEnded(s)) wanted.add(s.id);
  if (selected) wanted.add(selected);
  for (const id of recent.slice(0, keep + 1)) wanted.add(id);
  const known = new Set(sessions.map((s) => s.id));
  const held = new Set(have);
  return {
    fetch: [...wanted].filter((id) => known.has(id) && !held.has(id)),
    drop: [...held].filter((id) => !wanted.has(id)),
  };
}

/** `recent` after `id` was opened: it moves to the front; the list stays short. */
export function touchRecent(recent: string[], id: string | null, keep = KEEP_ENDED): string[] {
  if (!id) return recent;
  return [id, ...recent.filter((x) => x !== id)].slice(0, keep + 1);
}

/** Runs at most `n` tasks at once; the rest wait their turn, in order. */
export function limiter(n: number): <T>(task: () => Promise<T>) => Promise<T> {
  let running = 0;
  const waiting: (() => void)[] = [];
  const next = () => {
    running--;
    waiting.shift()?.();
  };
  return async <T,>(task: () => Promise<T>): Promise<T> => {
    if (running >= n) await new Promise<void>((go) => waiting.push(go));
    running++;
    try {
      return await task();
    } finally {
      next();
    }
  };
}
