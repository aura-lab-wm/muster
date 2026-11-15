import { useEffect, useRef, useState } from "react";
import type { Toast } from "../state/store";
import { EXIT_MS, exitDelay, reducedMotion } from "./overlay";

export const MAX_TOASTS = 3;
export const TOAST_MS = 4200;

export interface Shown extends Toast { out?: boolean }

/** Add a toast to the stack: newest last, never more than `max` (the oldest goes first), the same id never twice. */
export function pushToast(list: Shown[], t: Toast, max = MAX_TOASTS): Shown[] {
  if (list.some((x) => x.id === t.id)) return list;
  return [...list, { id: t.id, text: t.text }].slice(-max);
}

/**
 * The toasts, stacked: the store holds one at a time, so each new one is added here and lives on its own timer.
 * The oldest sits lowest and a newer one appears above it (base.css), so nothing already on screen moves.
 */
export function ToastStack({ toast }: { toast: Toast | null }) {
  const [list, setList] = useState<Shown[]>([]);
  const timers = useRef(new Map<number, number[]>());
  useEffect(() => {
    if (!toast) return;
    const id = toast.id;
    if (timers.current.has(id)) return;
    setList((l) => pushToast(l, toast));
    const drop = () => setList((l) => l.filter((x) => x.id !== id));
    const fade = window.setTimeout(() => {
      setList((l) => l.map((x) => (x.id === id ? { ...x, out: true } : x)));
      timers.current.set(id, [window.setTimeout(drop, exitDelay(reducedMotion()) || 0)]);
    }, TOAST_MS - EXIT_MS);
    timers.current.set(id, [fade]);
  }, [toast]);
  useEffect(() => () => { timers.current.forEach((ts) => ts.forEach(clearTimeout)); timers.current.clear(); }, []);
  if (list.length === 0) return null;
  return (
    <div className="toasts">
      {list.map((t) => <div key={t.id} className={`toast${t.out ? " out" : ""}`} role="status">{t.text}</div>)}
    </div>
  );
}
