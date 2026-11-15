// Stick-to-bottom for the transcript: follow the live end while the reader is there, stop the moment they
// scroll up, and let a "Jump to latest" button bring the following back.

export const NEAR_PX = 60;

export interface Metrics {
  scrollHeight: number;
  scrollTop: number;
  clientHeight: number;
}

export interface Stick {
  /** Following the live end: new content scrolls into view. */
  pinned: boolean;
  /** scrollTop at the last scroll event, to tell the direction of the next one. */
  top: number;
}

export const nearBottom = (m: Metrics, slack = NEAR_PX): boolean => m.scrollHeight - m.scrollTop - m.clientHeight <= slack;

export const initialStick = (): Stick => ({ pinned: true, top: 0 });

/**
 * The state after a scroll event.
 *  - Our own scroll to the bottom (`programmatic`) keeps following, however much the content grew before the
 *    event arrived (a busy frame can put hundreds of pixels between our scroll and its event).
 *  - The reader moving up, with a wheel, touch, key or scrollbar drag just before (`byUser`), stops it.
 *  - Reaching the bottom again, by any means, resumes it.
 *  - Anything else (layout settling, scroll anchoring) changes nothing.
 */
export function afterScroll(st: Stick, m: Metrics, o: { programmatic: boolean; byUser: boolean }): Stick {
  const top = m.scrollTop;
  if (o.programmatic && !o.byUser) return { pinned: st.pinned, top };
  if (nearBottom(m)) return { pinned: true, top };
  if (o.byUser && top < st.top - 1) return { pinned: false, top };
  return { pinned: st.pinned, top };
}

/** The "Jump to latest" button shows while not following. */
export const showJump = (st: Stick, hasContent: boolean): boolean => hasContent && !st.pinned;

export const INPUT_WINDOW_MS = 800;

/**
 * Whether a scroll event comes from the reader: a wheel, touch or key within the last moment, or a pointer that
 * is still held down (a scrollbar drag goes on for as long as the reader keeps the button down, however long
 * they pause, so a timestamp alone would forget it).
 */
export const scrolledByUser = (now: number, lastInput: number, dragging: boolean): boolean => dragging || now - lastInput < INPUT_WINDOW_MS;
