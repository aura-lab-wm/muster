// Contract C3: the Context window's data, LIVE. The view is read once (GET /sessions/:id/context), then kept current by
// the server's `context` pushes over the app's WebSocket (one per change, at most every 250 ms per session: the new or
// changed growth points and the rest of the document). No polling; a missed push (a gap in the point numbers), a
// reconnect or a server resync reads the document again. `refresh()` reads it again on demand.
import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../api/client";
import { keepSame } from "../api/query";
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
  // Nothing before `from` changes, so with no point to add the held array stays: the chart and the inventory below
  // it see the same series and do not redraw for a push that only moved a counter.
  const series = m.from > last ? (m.points.length ? pts.concat(m.points) : pts) : pts.filter((p) => (p.n ?? 0) < m.from).concat(m.points);
  const next: ContextView = { ...view, ...m.view, series: series.length > KEEP_POINTS ? series.slice(-KEEP_POINTS) : series };
  // A pushed section that reads the same as the one held is the held object: a push that moved one number does not
  // hand every screen below a "new" origins, versions or breakdown to compare.
  for (const k of Object.keys(m.view) as (keyof ContextView)[]) {
    const held = view[k], pushed = next[k];
    if (held !== pushed && typeof pushed === "object" && pushed !== null) (next as unknown as Record<string, unknown>)[k] = keepSame(held, pushed);
  }
  return next;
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

/** The longest wait before a read asked for by a push, after reads that failed. */
export const RETRY_MAX_MS = 30_000;

/** The wait before a push asks for a read again after `failures` reads in a row failed: 1 s, 2 s, 4 s, ... at most RETRY_MAX_MS. */
export function retryDelay(failures: number): number {
  return Math.min(RETRY_MAX_MS, 1000 * 2 ** Math.max(0, Math.min(failures - 1, 15)));
}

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
  /** Reads in a row that failed (0 after one answers). */
  let failures = 0;
  /** A push for this session came since the last read began: the session is live and the server answers. */
  let pushed = false;
  /** The read a push asked for while no view is held, waiting out `retryDelay(failures)`. */
  let retry: ReturnType<typeof setTimeout> | undefined;
  /** The last state handed out: a push that is not newer changes nothing, so it must not wake the page. */
  let sent: FeedState | null = null;
  const emit = () => {
    if (closed) return;
    const refreshing = inflight && view !== null;
    if (sent && sent.view === view && sent.error === error && sent.refreshing === refreshing) return;
    sent = { view, error, refreshing };
    onState(sent);
  };

  /**
   * With no view held (the first read failed), a push is the only sign the page could have one now: it asks for a read,
   * after a wait that grows with each failure (bounded), and only while pushes keep coming. Without this, one failed
   * read and then valid pushes left the page empty for good: the pushes waited for a view no read would ever bring.
   */
  const askAgain = (): void => {
    if (closed || view || inflight || retry !== undefined || !pushed) return;
    retry = setTimeout(() => { retry = undefined; load(); }, retryDelay(failures));
  };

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
    clearTimeout(retry);
    retry = undefined;
    inflight = true;
    pushed = false;
    emit();
    fetchView(id).then((v) => {
      if (closed) return;
      // a read never takes the view back to an older revision than the pushes already gave it
      if (trustNext || !view || typeof v.rev !== "number" || typeof view.rev !== "number" || v.rev >= view.rev) view = v;
      trustNext = false;
      error = null;
      failures = 0;
      const pending = early;
      early = [];
      pending.forEach(apply);
    }, (e: unknown) => {
      if (closed) return;
      error = errText(e);
      failures++;
    }).finally(() => {
      inflight = false;
      emit();
      if (again && !closed) { again = false; load(); return; }
      askAgain(); // a push came while this read failed
    });
  };

  const unsubscribe = subscribe((m) => {
    if (closed) return;
    if (m === null) { trustNext = true; load(); return; }
    if (m.session !== id) return;
    if (!view) {
      early.push(m);
      if (early.length > 64) early = early.slice(-64);
      pushed = true;
      askAgain();
      return;
    }
    apply(m);
    emit();
  });
  load();
  return {
    refresh: load,
    close: () => { closed = true; clearTimeout(retry); retry = undefined; unsubscribe(); },
  };
}

// ---- the hook ------------------------------------------------------------------------------------------

/** Contract C3: the Context page reads its data only through this. */
export function useContextView(id: string): { view: ContextView | null; error: string | null; refreshing: boolean; refresh: () => void } {
  const [st, setSt] = useState<FeedState>({ view: null, error: null, refreshing: false });
  const feed = useRef<Feed | null>(null);
  useEffect(() => {
    setSt((old) => (old.view === null && old.error === null && !old.refreshing ? old : { view: null, error: null, refreshing: false }));
    const f = createContextFeed(id, api.context, onContext, setSt);
    feed.current = f;
    return () => { f.close(); if (feed.current === f) feed.current = null; };
  }, [id]);
  const refresh = useCallback(() => feed.current?.refresh(), []);
  return { view: st.view, error: st.error, refreshing: st.refreshing, refresh };
}
