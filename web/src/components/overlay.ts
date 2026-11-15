// Shared behaviour of everything that floats over the app: the palette, the Changes dialog and the menus.
// Esc closes the topmost one only, focus goes back to what opened it, and closing plays a short exit.
import { useCallback, useEffect, useRef, useState } from "react";

const stack: string[] = [];
let seq = 0;

/** Register an overlay as the topmost; the returned function removes it. */
export function pushOverlay(id: string): () => void {
  stack.push(id);
  return () => { const i = stack.lastIndexOf(id); if (i >= 0) stack.splice(i, 1); };
}
export const isTopOverlay = (id: string): boolean => stack.length > 0 && stack[stack.length - 1] === id;
export const overlayCount = (): number => stack.length;

/** Esc closes the topmost overlay only: the others keep listening but stay quiet, and the app's own Esc (stop the turn) never sees it. */
export function useEscape(active: boolean, close: () => void): void {
  const closeRef = useRef(close);
  closeRef.current = close;
  useEffect(() => {
    if (!active) return;
    const id = `ov${++seq}`;
    const pop = pushOverlay(id);
    const k = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !isTopOverlay(id)) return;
      e.preventDefault();
      e.stopPropagation();
      closeRef.current();
    };
    window.addEventListener("keydown", k, true);
    return () => { window.removeEventListener("keydown", k, true); pop(); };
  }, [active]);
}

/** On unmount, put focus back on the element that had it when this mounted (if it is still on the page). */
export function useReturnFocus(): void {
  useEffect(() => {
    const was = document.activeElement as HTMLElement | null;
    return () => { if (was && was !== document.body && was.isConnected) was.focus?.({ preventScroll: true }); };
  }, []);
}

export const EXIT_MS = 150;
export const reducedMotion = (): boolean => typeof window !== "undefined" && !!window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
/** How long an exit plays: none under reduced motion. */
export const exitDelay = (reduced: boolean): number => (reduced ? 0 : EXIT_MS);

/** `[leaving, close]`: close() plays the exit (a class on the scrim) and then calls `done` once. */
export function useLeave(done: () => void): [boolean, () => void] {
  const [leaving, setLeaving] = useState(false);
  const fired = useRef(false);
  const doneRef = useRef(done);
  doneRef.current = done;
  const close = useCallback(() => {
    if (fired.current) return;
    fired.current = true;
    const ms = exitDelay(reducedMotion());
    if (ms === 0) { doneRef.current(); return; }
    setLeaving(true);
    setTimeout(() => doneRef.current(), ms);
  }, []);
  return [leaving, close];
}

/**
 * Keep the last non-null `value` for an exit's length after it turns null, so the thing can fade out:
 * `{ value, leaving }`. Under reduced motion it goes at once.
 */
export function useExit<T>(value: T | null): { value: T | null; leaving: boolean } {
  const last = useRef<T | null>(null);
  const [, bump] = useState(0);
  const has = value !== null;
  useEffect(() => {
    if (has || last.current === null) return;
    const ms = exitDelay(reducedMotion());
    if (ms === 0) { last.current = null; bump((n) => n + 1); return; }
    const t = setTimeout(() => { last.current = null; bump((n) => n + 1); }, ms);
    return () => clearTimeout(t);
  }, [has]);
  if (value !== null) { last.current = value; return { value, leaving: false }; }
  return { value: last.current, leaving: last.current !== null };
}

/** A synchronous one-shot: the returned function runs `fn` the first time and never again (a second Enter during an exit). */
export function oneShot(): (fn: () => void) => boolean {
  let used = false;
  return (fn) => { if (used) return false; used = true; fn(); return true; };
}
