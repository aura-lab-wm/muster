// Which session logs a resync (a reconnect, the 15 s poll of the session list, the window showing again) replays.
import { isEnded } from "../format";
import type { SessionSummary } from "./types";

/**
 * Every running session whose log is held: events may have been missed while the socket was down, and a session run
 * by another process (an `muster run` in a terminal) gets its events only this way. And the open session when it has
 * ended, until one replay of it has caught up past its end: an ended session's transcript cannot grow, so after that
 * there is nothing more to ask for, every 15 s, until the socket drops (then the caller starts a new `done` and it is
 * replayed once more).
 * `done` holds the ended sessions whose replay caught up (see `replayTargets`); a running one is removed from it.
 * Choosing a session here is not replaying it: a replay that fails, or does not run, must leave it eligible.
 */
export function resyncTargets(list: Pick<SessionSummary, "id" | "status">[], selected: string | null, held: (id: string) => boolean, done: Set<string>): string[] {
  const out: string[] = [];
  for (const s of list) {
    if (!held(s.id)) continue;
    if (!isEnded(s)) {
      done.delete(s.id);
      out.push(s.id);
    } else if (s.id === selected && !done.has(s.id)) {
      out.push(s.id);
    }
  }
  return out;
}

/**
 * Replay the targets of a resync with `replay` (true: it caught up with the server's log; false: it did not run, because
 * another read of that log was on its way, or it failed). An ended session is recorded in `done` only when its replay
 * caught up, so a failed or skipped one is asked for again by the next resync (a failed replay after a reconnect used
 * to leave the final events missing until the next reconnect). The caller passes the set of its current connection:
 * a replay that catches up after the socket dropped is recorded in the old set, not in the one that replaced it.
 */
export function replayTargets(list: Pick<SessionSummary, "id" | "status">[], selected: string | null, held: (id: string) => boolean, done: Set<string>, replay: (id: string) => Promise<boolean>): Promise<void> {
  const ended = new Set(list.filter(isEnded).map((s) => s.id));
  const runs = resyncTargets(list, selected, held, done).map((id) =>
    replay(id).then((ok) => { if (ok && ended.has(id)) done.add(id); }, () => undefined),
  );
  return Promise.all(runs).then(() => undefined);
}
