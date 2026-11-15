// Answering a permission request is optimistic: the moment a button is pressed the request leaves the
// needs-you bar and the popover; if the request then fails it comes back with an error toast.
// `answerRequest` is the one place that does it (the bar, the popover and the shortcut all call it).
import { useSyncExternalStore } from "react";
import type { PermOption } from "../api/types";
import type { Req } from "./inbox";

/** Request ids are per session (two sessions can both have a request "1"), so a request is keyed by both. */
export const requestKey = (session: string, request: string): string => `${session}\u0000${request}`;

let gone: ReadonlySet<string> = new Set();
const subs = new Set<() => void>();
const set = (next: Set<string>) => { gone = next; subs.forEach((f) => f()); };

/** Hide a request id from every view of the inbox. */
export function hideRequest(session: string, request: string): void {
  const k = requestKey(session, request);
  if (!gone.has(k)) set(new Set([...gone, k]));
}
/** Bring a request back (its answer failed). */
export function showRequest(session: string, request: string): void {
  const k = requestKey(session, request);
  if (gone.has(k)) { const n = new Set(gone); n.delete(k); set(n); }
}
export const isHidden = (session: string, request: string): boolean => gone.has(requestKey(session, request));
export function useHiddenRequests(): ReadonlySet<string> {
  return useSyncExternalStore((f) => { subs.add(f); return () => { subs.delete(f); }; }, () => gone);
}

/** The inbox without the requests answered a moment ago. Keeps identity when nothing is hidden. */
export function withoutHidden(inbox: Req[], hidden: ReadonlySet<string>): Req[] {
  return hidden.size === 0 || !inbox.some((r) => hidden.has(requestKey(r.session, r.perm.id))) ? inbox : inbox.filter((r) => !hidden.has(requestKey(r.session, r.perm.id)));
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
  opt: PermOption,
  onError: (message: string) => void,
): Promise<boolean> {
  hideRequest(session, request);
  try {
    await call(session, request, opt);
    return true;
  } catch (e) {
    showRequest(session, request);
    onError(errText(e));
    return false;
  }
}

/** The pending label for a decision: what the button says while its request is in flight. */
export function pendingWord(opt: PermOption): string {
  return opt === "allow_once" || opt === "allow_always" ? "Allowing…" : "Rejecting…";
}
