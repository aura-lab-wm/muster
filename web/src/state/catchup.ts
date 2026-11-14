// Replay what a session log is missing: page through `/events?since=` until the server has nothing
// newer. The server caps a page (5000 events), so one request is not enough for a long session.
import type { SeqEvent } from "../api/types";

export async function catchUpPages(
  fetchPage: (since: number) => Promise<{ events: SeqEvent[]; next: number }>,
  getSeq: () => number,
  apply: (events: SeqEvent[]) => void,
  maxPages = 1000,
): Promise<number> {
  let pages = 0;
  for (; pages < maxPages; pages++) {
    const since = getSeq();
    const r = await fetchPage(since);
    if (!r.events.length) break;
    apply(r.events);
    if (getSeq() <= since) break; // nothing applied: do not loop on the same page
  }
  return pages;
}
