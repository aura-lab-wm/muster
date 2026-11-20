// Answering a permission request is optimistic: the moment a button is pressed the request leaves the
// needs-you bar and the popover; if the request then fails it comes back with an error toast.
// `answerRequest` is the one place that does it (the bar, the popover and the shortcut all call it).
import { useSyncExternalStore } from "react";
import type { PermOption } from "../api/types";
import type { Req } from "./inbox";

/**
 * A request is keyed by its occurrence: the session, the id and the time it was raised. Ids are only unique per
 * session and an agent may reuse one on a later turn, so the id alone would hide that later request for good.
 */
export const requestKey = (session: string, request: string, t: number): string => `${session}\u0000${request}\u0000${t}`;

let gone: ReadonlySet<string> = new Set();
const subs = new Set<() => void>();
const set = (next: Set<string>) => { gone = next; subs.forEach((f) => f()); };

/** Whether any request is hidden now (nothing to retire when none is). */
export const hasHidden = (): boolean => gone.size > 0;

/** Hide a request id from every view of the inbox. */
export function hideRequest(session: string, request: string, t: number): void {
  const k = requestKey(session, request, t);
  if (!gone.has(k)) set(new Set([...gone, k]));
}
/** Bring a request back (its answer failed). */
export function showRequest(session: string, request: string, t: number): void {
  const k = requestKey(session, request, t);
  if (gone.has(k)) { const n = new Set(gone); n.delete(k); set(n); }
}
export const isHidden = (session: string, request: string, t: number): boolean => gone.has(requestKey(session, request, t));
/**
 * Retire the entries whose request is no longer open on the server (its decision arrived, or the session ended):
 * `open` holds the keys of every request the logs still show as pending. Nothing stays hidden past its request.
 */
export function retireResolved(open: ReadonlySet<string>): void {
  if (gone.size === 0) return;
  const keep = [...gone].filter((k) => open.has(k));
  if (keep.length !== gone.size) set(new Set(keep));
}
export function useHiddenRequests(): ReadonlySet<string> {
  return useSyncExternalStore((f) => { subs.add(f); return () => { subs.delete(f); }; }, () => gone);
}

/** The keys of every request the logs show as still pending. */
export function pendingKeys(logs: Record<string, { pending: { id: string; t: number }[] }>): Set<string> {
  const out = new Set<string>();
  for (const [session, st] of Object.entries(logs)) for (const p of st.pending) out.add(requestKey(session, p.id, p.t));
  return out;
}

/**
 * The sessions whose every open request has been answered and awaits the server's confirmation: their row reads
 * "Answering…" instead of "Needs you". A session with another request still open keeps its real state.
 */
export function answeringSessions(inbox: Req[], hidden: ReadonlySet<string>): ReadonlySet<string> {
  const out = new Set<string>();
  if (hidden.size === 0) return out;
  const open = new Set<string>();
  for (const r of inbox) if (!hidden.has(requestKey(r.session, r.perm.id, r.perm.t))) open.add(r.session);
  for (const r of inbox) if (!open.has(r.session)) out.add(r.session);
  return out;
}

/** The inbox without the requests answered a moment ago. Keeps identity when nothing is hidden. */
export function withoutHidden(inbox: Req[], hidden: ReadonlySet<string>): Req[] {
  return hidden.size === 0 || !inbox.some((r) => hidden.has(requestKey(r.session, r.perm.id, r.perm.t))) ? inbox : inbox.filter((r) => !hidden.has(requestKey(r.session, r.perm.id, r.perm.t)));
}

const errText = (e: unknown): string => (e instanceof Error ? e.message : String(e));

/**
 * Send the decision; the request is hidden first and restored, with `onError(message)`, when the call fails.
 * Resolves true when the server took the answer.
 */
export async function answerRequest(
  call: (session: string, request: string, opt: PermOption) => Promise<unknown>,
  session: string,
  request: string,
  t: number,
  opt: PermOption,
  onError: (message: string) => void,
): Promise<boolean> {
  hideRequest(session, request, t);
  try {
    await call(session, request, opt);
    return true;
  } catch (e) {
    showRequest(session, request, t);
    onError(errText(e));
    return false;
  }
}

/** The pending label for a decision: what the button says while its request is in flight. */
export function pendingWord(opt: PermOption): string {
  return opt === "allow_once" || opt === "allow_always" ? "Allowing…" : "Rejecting…";
}
