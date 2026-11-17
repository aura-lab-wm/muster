// Contract C3: the Context page's only data hook. This is today's fetch logic moved out of screens/Context.tsx
// unchanged (fetch on open, on focus, and debounced on every usage / context_usage event of the session); the live
// push version (ctx-live) replaces this file with the same signature.
import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import type { ContextView } from "../api/types";
import { useStore } from "./store";

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

export function useContextView(id: string): { view: ContextView | null; error: string | null; refreshing: boolean; refresh: () => void } {
  const { logs, say } = useStore();
  const log = logs[id];
  const watch = (log?.counts.usage ?? 0) + (log?.counts.context_usage ?? 0);
  const [view, setView] = useState<ContextView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const inflight = useRef(false);
  const again = useRef(false);
  const load = useCallback(async () => {
    if (inflight.current) { again.current = true; return; }
    inflight.current = true;
    try {
      const v = await api.context(id);
      setView(v); setError(null);
    } catch (e) { setError(errText(e)); }
    finally {
      inflight.current = false;
      if (again.current) { again.current = false; void load(); }
    }
  }, [id]);
  useEffect(() => { void load(); }, [load]);
  useEffect(() => {
    const on = () => { if (document.visibilityState === "visible") void load(); };
    window.addEventListener("focus", on);
    document.addEventListener("visibilitychange", on);
    return () => { window.removeEventListener("focus", on); document.removeEventListener("visibilitychange", on); };
  }, [load]);
  const first = useRef(true);
  useEffect(() => {
    if (first.current) { first.current = false; return; }
    const t = setTimeout(() => void load(), 350);
    return () => clearTimeout(t);
  }, [watch, load]);
  const busy = useRef(false);
  const refresh = useCallback(() => {
    if (busy.current) return;
    busy.current = true;
    setRefreshing(true);
    api.contextRefresh(id)
      .then(() => { window.setTimeout(() => void load(), 1200); })
      .catch((e) => say(errText(e)))
      .finally(() => window.setTimeout(() => { busy.current = false; setRefreshing(false); }, 800));
  }, [id, load, say]);
  return { view, error, refreshing, refresh };
}
