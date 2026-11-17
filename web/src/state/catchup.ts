// Replay what a session log is missing: page through `/events?since=` until the server has nothing
// newer. The server caps a page (`EVENTS_PAGE` events are asked for), so one request is not enough for a long session.
import { EVENTS_PAGE } from "../api/client";
import type { SeqEvent } from "../api/types";

export async function catchUpPages(
  fetchPage: (since: number) => Promise<{ events: SeqEvent[]; next: number; live?: boolean }>,
  getSeq: () => number,
  apply: (events: SeqEvent[]) => void,
  maxPages = 1000,
  pageSize = EVENTS_PAGE,
): Promise<number> {
  let pages = 0;
  for (; pages < maxPages; pages++) {
    const since = getSeq();
    const r = await fetchPage(since);
    if (!r.events.length) break;
    apply(r.events);
    if (getSeq() <= since) break; // nothing applied: do not loop on the same page
    // A session this server does not run gets no events between two pages that the next page would not also miss:
    // a page short of the size asked for is everything there was, so asking again only brings back an empty one.
    // A live session keeps paging (its events can arrive while a page is on its way).
    if (r.live === false && r.events.length < pageSize) { pages++; break; }
  }
  return pages;
}
