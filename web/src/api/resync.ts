// Which session logs a resync (a reconnect, the 15 s poll of the session list, the window showing again) replays.
import { isEnded } from "../format";
import type { SessionSummary } from "./types";

/**
 * Every running session whose log is held: events may have been missed while the socket was down, and a session run
 * by another process (an `aura run` in a terminal) gets its events only this way. And the open session when it has
 * ended, once: an ended session's transcript cannot grow, so after one replay past its end there is nothing more to
 * ask for, every 15 s, until the socket drops (then `done` is cleared and it is replayed once more).
 * `done` holds the ended sessions already replayed; it is updated.
 */
export function resyncTargets(list: Pick<SessionSummary, "id" | "status">[], selected: string | null, held: (id: string) => boolean, done: Set<string>): string[] {
  const out: string[] = [];
  for (const s of list) {
    if (!held(s.id)) continue;
    if (!isEnded(s)) {
      done.delete(s.id);
      out.push(s.id);
    } else if (s.id === selected && !done.has(s.id)) {
      done.add(s.id);
      out.push(s.id);
    }
  }
  return out;
}
