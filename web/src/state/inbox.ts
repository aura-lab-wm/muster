// The needs-you inbox: every permission request still open in a live session, which one the bar shows,
// and the stepping between them. The bar and the approval shortcut both read the same choice.
import { useSyncExternalStore } from "react";
import { needsYou, type PendingPermission, type SessionState } from "./events";

export interface Req { session: string; perm: PendingPermission }
/** A chosen request: a whole session (its first open request) or one exact request. */
export type InboxSel = { session: string; perm?: string } | null;

/** Open requests of sessions the server still reports as needing you. A request left open in an ended session's log is history. */
export function inboxOf(sessions: { id: string; needs_you?: boolean }[], logs: Record<string, SessionState>): Req[] {
  const live = new Set(sessions.filter((s) => s.needs_you).map((s) => s.id));
  return needsYou(logs).filter((x) => live.has(x.session));
}

/** Whether two inbox lists hold the same requests (the same permission objects: an unchanged one keeps its identity in the logs). */
export const sameReqs = (a: Req[], b: Req[]): boolean => a === b || (a.length === b.length && a.every((x, i) => x.session === b[i].session && x.perm === b[i].perm));

/** The request to show: the exact one chosen, else the chosen session's first, else the oldest overall. */
export function pickShown(inbox: Req[], sel: InboxSel): { req: Req; index: number } | null {
  if (inbox.length === 0) return null;
  let index = -1;
  if (sel?.perm) index = inbox.findIndex((r) => r.session === sel.session && r.perm.id === sel.perm);
  if (index < 0 && sel) index = inbox.findIndex((r) => r.session === sel.session);
  if (index < 0) index = 0;
  return { req: inbox[index], index };
}

/** The request `dir` steps away from `index`, wrapping around. */
export function stepRequest(inbox: Req[], index: number, dir: 1 | -1): Req | null {
  if (inbox.length === 0) return null;
  return inbox[(index + dir + inbox.length) % inbox.length];
}

let sel: InboxSel = null;
const subs = new Set<() => void>();
export function selectRequest(next: InboxSel): void {
  sel = next;
  subs.forEach((f) => f());
}
/** A session navigation keeps an exact request already chosen by Previous/Next. */
export function selectSessionInbox(session: string): void {
  if (sel?.session !== session) selectRequest({ session });
}
export function useInboxSel(): InboxSel {
  return useSyncExternalStore((f) => { subs.add(f); return () => { subs.delete(f); }; }, () => sel);
}
