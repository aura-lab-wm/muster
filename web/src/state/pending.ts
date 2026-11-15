// One in-flight guard per action key: the buttons that start an async request show their pending label
// and cannot be pressed twice. `createPending` is the pure part (tested); `usePending` binds it to React.
import { useCallback, useMemo, useRef, useState } from "react";

export interface Pending {
  /** True when `key` is in flight. */
  has(key: string): boolean;
  /** Mark `key` in flight; false when it already was (the caller must not start a second request). */
  begin(key: string): boolean;
  end(key: string): void;
  /** Every key in flight, for the state snapshot. */
  keys(): string[];
}

export function createPending(): Pending {
  const live = new Set<string>();
  return {
    has: (k) => live.has(k),
    begin: (k) => (live.has(k) ? false : (live.add(k), true)),
    end: (k) => void live.delete(k),
    keys: () => [...live],
  };
}

/**
 * `run(key, fn)` runs `fn` unless `key` is already in flight, and clears the key when it settles (a throw
 * clears it too and is rethrown). `busy(key)` is true meanwhile, so a button can disable itself and swap its label.
 */
export function usePending() {
  const guard = useRef<Pending | null>(null);
  if (!guard.current) guard.current = createPending();
  const [, setKeys] = useState<string[]>([]);
  const busy = useCallback((key?: string) => (key === undefined ? guard.current!.keys().length > 0 : guard.current!.has(key)), []);
  const run = useCallback(async <T,>(key: string, fn: () => Promise<T>): Promise<T | undefined> => {
    const g = guard.current!;
    if (!g.begin(key)) return undefined;
    setKeys(g.keys());
    try {
      return await fn();
    } finally {
      g.end(key);
      setKeys(g.keys());
    }
  }, []);
  // one stable object, so it can sit in a dependency list; the owner re-renders when a key starts or ends
  return useMemo(() => ({ busy, run }), [busy, run]);
}
