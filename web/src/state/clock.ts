// One shared wall clock for every "N s ago", "m:ss waiting" and "idle N min" on screen. Each of those used to run its
// own 1 s setInterval in a big component, so an idle open session re-rendered whole trees several times a second, each
// timer in its own task (its own React commit). Here one timer serves every reader: all readers of a period are told
// in the same task (one commit), the timer runs only while someone reads, and `useClockText` re-renders a reader only
// when the text it shows has really changed (a "5 min" label renders once a minute, not every second).
import { useCallback, useSyncExternalStore } from "react";

export interface Clock {
  /** The time of the last tick of `period` (stable between ticks, so it can be a React snapshot). */
  get(period: number): number;
  /** Be told on every tick of `period`; returns the unsubscribe. */
  subscribe(period: number, fn: () => void): () => void;
  /** Timers running now (0 or 1). */
  readonly timers: number;
}

type SetT = (fn: () => void, ms: number) => unknown;
type ClearT = (t: unknown) => void;

/** A clock over the given time source and timer functions (the defaults are the real ones; tests pass fakes). */
export function createClock(now: () => number = Date.now, setT: SetT = (f, ms) => setTimeout(f, ms), clearT: ClearT = (t) => clearTimeout(t as ReturnType<typeof setTimeout>)): Clock {
  const groups = new Map<number, { value: number; subs: Set<() => void> }>();
  let timer: unknown = null;
  let due = Infinity;

  const group = (period: number) => {
    let g = groups.get(period);
    if (!g) groups.set(period, (g = { value: now(), subs: new Set() }));
    return g;
  };
  // The next wall-clock boundary of any period someone reads (periods tick on multiples of themselves, so a 1 s and a
  // 60 s reader tick together on the minute).
  const nextDue = (t: number) => {
    let d = Infinity;
    for (const [p, g] of groups) if (g.subs.size) d = Math.min(d, t - (t % p) + p);
    return d;
  };
  const arm = () => {
    const t = now();
    const d = nextDue(t);
    if (d === due && timer !== null) return;
    if (timer !== null) clearT(timer);
    timer = null;
    due = d;
    if (d === Infinity) return;
    timer = setT(fire, Math.max(1, d - t + 2));
  };
  const fire = () => {
    timer = null;
    due = Infinity;
    const t = now();
    const told: (() => void)[] = [];
    for (const [p, g] of groups) {
      if (!g.subs.size) continue;
      // a period ticks when a boundary of it has passed since its last value
      if (Math.floor(t / p) !== Math.floor(g.value / p)) {
        g.value = t;
        g.subs.forEach((f) => told.push(f));
      }
    }
    arm();
    told.forEach((f) => f());
  };

  return {
    get: (period) => group(period).value,
    subscribe(period, fn) {
      const g = group(period);
      g.subs.add(fn);
      arm();
      return () => {
        g.subs.delete(fn);
        if (!g.subs.size) groups.delete(period);
        arm();
      };
    },
    get timers() {
      return timer === null ? 0 : 1;
    },
  };
}

export const clock = createClock();

const noSub = () => () => undefined;

/**
 * `text(now)`, kept current: the caller re-renders only when the returned string changes. `period` is how often it
 * may change (1000 for a seconds counter, 60_000 for a minutes one); with `on` false nothing ticks and `now` is the
 * render's own time.
 */
export function useClockText(text: (now: number) => string, period = 1000, on = true, c: Clock = clock): string {
  const sub = useCallback((f: () => void) => c.subscribe(period, f), [c, period]);
  return useSyncExternalStore(on ? sub : noSub, () => text(on ? c.get(period) : Date.now()));
}
