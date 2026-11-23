import { useEffect, useRef, useState } from "react";
import type { Toast } from "../state/store";
import { EXIT_MS, exitDelay, reducedMotion } from "./overlay";

export const MAX_TOASTS = 3;
export const TOAST_MS = 4200;

/**
 * One toast on screen. `id` is its stable key (the first toast that made it); `stamp` is the id of the latest
 * notification folded into it, and `n` how many there were.
 */
export interface Shown extends Toast { out?: boolean; n: number; stamp: number }

/**
 * Add a toast to the stack: newest last, never more than `max` (the oldest goes first), the same notification
 * never twice. A message identical to one already shown is merged into it (count up, no new row) instead of stacking.
 */
export function pushToast(list: Shown[], t: Toast, max = MAX_TOASTS): Shown[] {
  if (list.some((x) => x.stamp === t.id)) return list;
  const same = list.find((x) => x.text === t.text);
  if (same) return list.map((x) => (x === same ? { id: x.id, text: x.text, n: x.n + 1, stamp: t.id } : x));
  return [...list, { id: t.id, text: t.text, n: 1, stamp: t.id }].slice(-max);
}

/** One timer per toast; an entry exists only while its timer is pending, so nothing accumulates over a long session. */
export class ToastTimers {
  private m = new Map<number, ReturnType<typeof setTimeout>>();
  /** (Re)start the toast's timer: `fn` runs after `ms` and the entry is gone by then. */
  set(key: number, ms: number, fn: () => void): void {
    this.clear(key);
    this.m.set(key, setTimeout(() => { this.m.delete(key); fn(); }, ms));
  }
  clear(key: number): void { const t = this.m.get(key); if (t !== undefined) clearTimeout(t); this.m.delete(key); }
  /** Cancel and forget the timers of every toast no longer on screen (evicted ones). */
  keep(keys: Iterable<number>): void { const k = new Set(keys); for (const key of [...this.m.keys()]) if (!k.has(key)) this.clear(key); }
  clearAll(): void { for (const key of [...this.m.keys()]) this.clear(key); }
  get size(): number { return this.m.size; }
}

/**
 * The toasts, stacked: the store holds one at a time, so each new one is added here and lives on its own timer.
 * The oldest sits lowest and a newer one appears above it (base.css), so nothing already on screen moves.
 * An identical message refreshes the toast it joins. A timer entry is removed when its toast expires or is evicted.
 */
export function ToastStack({ toast }: { toast: Toast | null }) {
  const [list, setList] = useState<Shown[]>([]);
  const listRef = useRef<Shown[]>([]);
  const timers = useRef(new ToastTimers()).current;
  const seen = useRef<number | null>(null);
  const put = (next: Shown[]) => { listRef.current = next; setList(next); };
  const arm = (key: number) => timers.set(key, TOAST_MS - EXIT_MS, () => {
    put(listRef.current.map((x) => (x.id === key ? { ...x, out: true } : x)));
    timers.set(key, exitDelay(reducedMotion()) || 0, () => put(listRef.current.filter((x) => x.id !== key)));
  });
  useEffect(() => {
    if (!toast || toast.id === seen.current) return;
    seen.current = toast.id;
    const next = pushToast(listRef.current, toast);
    if (next === listRef.current) return;
    put(next);
    timers.keep(next.map((x) => x.id)); // evicted toasts lose their timers
    const joined = next.find((x) => x.stamp === toast.id);
    if (joined) arm(joined.id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [toast]);
  useEffect(() => () => timers.clearAll(), [timers]);
  if (list.length === 0) return null;
  return (
    <div className="toasts">
      {list.map((t) => <div key={t.id} className={`toast${t.out ? " out" : ""}`} role="status"><span className="toast-dot" aria-hidden="true" /><span>{t.text}{t.n > 1 && <span className="toast-n" aria-label={`${t.n} times`}> ×{t.n}</span>}</span></div>)}
    </div>
  );
}
