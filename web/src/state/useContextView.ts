// Contract C3: the Context window's data, LIVE. The view is read once (GET /sessions/:id/context), then kept current by
// the server's `context` pushes over the app's WebSocket (one per change, at most every 250 ms per session: the new or
// changed growth points and the rest of the document). No polling; a missed push (a gap in the point numbers), a
// reconnect or a server resync reads the document again. `refresh()` reads it again on demand.
import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import type { ContextPush, ContextView } from "../api/types";

/** The most growth points held (the server keeps 5000 per session; the page draws the latest of them). */
export const KEEP_POINTS = 5000;

// ---- the bus the store feeds from the WebSocket ------------------------------------------------------

/** A push, or `null`: the socket reconnected or the server lagged, so what was pushed meanwhile may be lost. */
type Listener = (m: ContextPush | null) => void;
const listeners = new Set<Listener>();

/** Called by the store for every `context` message (and with `null` on a reconnect or a resync). */
export function publishContext(m: ContextPush | null): void {
  listeners.forEach((l) => l(m));
}

/** Listen to the pushes; returns the unsubscribe. */
export function onContext(l: Listener): () => void {
  listeners.add(l);
  return () => { listeners.delete(l); };
}

// ---- merging a push into a view (pure) ---------------------------------------------------------------

/**
 * The view after a push: `stale` = not newer than the view (an echo, or out of order), `gap` = points were missed (the push
 * starts after the view's last point + 1): read the document again. Otherwise the pushed document with the series it
 * rebuilds: the view's points numbered below `from`, then the pushed ones (they replace any from `from` on).
 */
export function applyPush(view: ContextView, m: ContextPush): ContextView | "stale" | "gap" {
  if (typeof view.rev === "number" && m.rev <= view.rev) return "stale";
  const pts = view.series;
  const last = pts.length ? pts[pts.length - 1].n ?? 0 : 0;
  if (m.from > last + 1) return "gap";
  const kept = pts.filter((p) => (p.n ?? 0) < m.from);
  const series = kept.concat(m.points);
  return { ...view, ...m.view, series: series.length > KEEP_POINTS ? series.slice(-KEEP_POINTS) : series };
}

// ---- the feed (framework-free, so it is testable) ----------------------------------------------------

export interface FeedState {
  view: ContextView | null;
  error: string | null;
  /** A read is on its way while a view is already shown. */
  refreshing: boolean;
}

export interface Feed {
  /** Read the document again. */
  refresh: () => void;
  /** Stop: no read, push or state after this. */
  close: () => void;
}

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** One session's live view: `fetchView` reads the document, `subscribe` delivers the pushes, `onState` gets every change. */
export function createContextFeed(
  id: string,
  fetchView: (id: string) => Promise<ContextView>,
  subscribe: (l: Listener) => () => void,
  onState: (s: FeedState) => void,
): Feed {
  let view: ContextView | null = null;
  let error: string | null = null;
  let inflight = false;
  let again = false;
  let closed = false;
  /** A read after a reconnect takes whatever the server says (its revisions may have started over). */
  let trustNext = true;
  /** Pushes that came before the first read answered: applied on top of it. */
  let early: ContextPush[] = [];
  const emit = () => { if (!closed) onState({ view, error, refreshing: inflight && view !== null }); };

  const apply = (m: ContextPush): void => {
    if (!view) return;
    const r = applyPush(view, m);
    if (r === "stale") return;
    if (r === "gap") { load(); return; }
    view = r;
    error = null;
  };

  const load = (): void => {
    if (closed) return;
    if (inflight) { again = true; return; }
    inflight = true;
    emit();
    fetchView(id).then((v) => {
      if (closed) return;
      // a read never takes the view back to an older revision than the pushes already gave it
      if (trustNext || !view || typeof v.rev !== "number" || typeof view.rev !== "number" || v.rev >= view.rev) view = v;
      trustNext = false;
      error = null;
      const pending = early;
      early = [];
      pending.forEach(apply);
    }, (e: unknown) => {
      if (!closed) error = errText(e);
    }).finally(() => {
      inflight = false;
      emit();
      if (again && !closed) { again = false; load(); }
    });
  };

  const unsubscribe = subscribe((m) => {
    if (closed) return;
    if (m === null) { trustNext = true; load(); return; }
    if (m.session !== id) return;
    if (!view) { early.push(m); if (early.length > 64) early = early.slice(-64); return; }
    apply(m);
    emit();
  });
  load();
  return {
    refresh: load,
    close: () => { closed = true; unsubscribe(); },
  };
}

// ---- the hook ------------------------------------------------------------------------------------------

/** Contract C3: the Context page reads its data only through this. */
export function useContextView(id: string): { view: ContextView | null; error: string | null; refreshing: boolean; refresh: () => void } {
  const [st, setSt] = useState<FeedState>({ view: null, error: null, refreshing: false });
  const feed = useRef<Feed | null>(null);
  useEffect(() => {
    setSt({ view: null, error: null, refreshing: false });
    const f = createContextFeed(id, api.context, onContext, setSt);
    feed.current = f;
    return () => { f.close(); if (feed.current === f) feed.current = null; };
  }, [id]);
  const refresh = useCallback(() => feed.current?.refresh(), []);
  return { view: st.view, error: st.error, refreshing: st.refreshing, refresh };
}
