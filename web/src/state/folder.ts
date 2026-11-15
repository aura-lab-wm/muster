import { useSyncExternalStore } from "react";

// The folder the Start screen is about to start a session in, so the chrome can show it.
let current: string | null = null;
const subs = new Set<() => void>();

export function setStartFolder(v: string | null): void {
  if (v === current) return;
  current = v;
  subs.forEach((f) => f());
}

export function useStartFolder(): string | null {
  return useSyncExternalStore(
    (f) => { subs.add(f); return () => { subs.delete(f); }; },
    () => current,
  );
}
