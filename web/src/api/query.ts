// A small shared query cache for the read-only server documents (fleet, doctor, money, a session's detail, ...).
// One entry per key: the last answer is kept so a screen opened again paints it at once, a request already in flight
// is shared by every caller, an answer older than its freshness is asked for again in the background, and an answer
// with the same content as the one held keeps the held object (a poll that brings nothing new re-renders nothing).
// Only the newest request for a key may write it: a slow older one finishing late never replaces newer data.
import { useEffect, useRef, useState } from "react";
import { onSocketBack, pollsHeld, recoveryEpoch } from "./client";

export interface FetchOpts {
  /** An answer younger than this is served as is, with no request. 0 (the default) always asks. */
  staleMs?: number;
  /** Ask even when an answer is fresh or a request is in flight (an explicit reload). */
  force?: boolean;
  /** This is already the one retry of a read that failed after the socket came back. */
  retried?: boolean;
}

interface Entry {
  value?: unknown;
  /** When `value` was stored; 0 = never, or invalidated. */
  at: number;
  /** The request in flight, if any, and its generation. */
  p?: Promise<unknown>;
  gen: number;
  error?: string;
  subs: Set<() => void>;
}

export interface QueryCache {
  fetch<T>(key: string, fn: () => Promise<T>, opts?: FetchOpts): Promise<T>;
  peek<T>(key: string): T | undefined;
  /** Whether the held answer is younger than `staleMs`. */
  fresh(key: string, staleMs: number): boolean;
  /** Store an answer obtained elsewhere (it is shared like a fetched one). */
  set(key: string, value: unknown): void;
  /** Mark matching answers stale; those with a screen showing them are asked for again now. */
  invalidate(match: string | ((key: string) => boolean)): void;
  /** Called after the key's value or error changes. */
  subscribe(key: string, cb: () => void): () => void;
  /** Whether a request for the key is in flight. */
  loading(key: string): boolean;
  error(key: string): string | undefined;
  /** Ask again, once, every key a screen shows whose last read failed. */
  retryFailed(): void;
  /** Forget matching entries entirely (their screens keep what they show until they ask again). */
  drop(match: (key: string) => boolean): void;
  clear(): void;
}

/** The held object when the new one has the same content, so React sees no change. */
export function keepSame<T>(old: unknown, next: T): T {
  if (old === undefined || old === next) return next;
  try {
    return JSON.stringify(old) === JSON.stringify(next) ? (old as T) : next;
  } catch {
    return next;
  }
}

export function createQueryCache(clock: () => number = () => Date.now()): QueryCache {
  const m = new Map<string, Entry>();
  // what an invalidated key with a screen on it is asked for again with
  const refetch = new Map<string, () => Promise<unknown>>();
  const entry = (key: string): Entry => {
    let e = m.get(key);
    if (!e) { e = { at: 0, gen: 0, subs: new Set() }; m.set(key, e); }
    return e;
  };
  const notify = (e: Entry) => { for (const cb of [...e.subs]) cb(); };
  const cache: QueryCache = {
    fetch<T>(key: string, fn: () => Promise<T>, opts: FetchOpts = {}): Promise<T> {
      const e = entry(key);
      if (!opts.force) {
        if (e.p) return e.p as Promise<T>;
        if (e.value !== undefined && e.at > 0 && clock() - e.at < (opts.staleMs ?? 0)) return Promise.resolve(e.value as T);
      }
      refetch.set(key, fn);
      const gen = ++e.gen;
      const epoch = recoveryEpoch();
      // A request that a newer one (or an answer stored with `set`) replaced settles as what replaced it: its caller
      // gets the key's newest outcome, never the answer the entry refused (a screen would paint turn 1 over turn 2).
      // A dropped entry has nothing newer: its own outcome stands.
      const replaced = (own: () => T): T | Promise<T> => {
        if (e.p !== undefined && e.p !== p) return e.p as Promise<T>; // the newer request, still on its way
        if (m.get(key) !== e) return own();
        if (e.error !== undefined) throw new Error(e.error); // the newer request failed
        return e.value !== undefined ? (e.value as T) : own();
      };
      const p: Promise<T> = fn().then(
        (v) => {
          if (e.gen !== gen) return replaced(() => v); // a newer request owns the entry
          e.value = keepSame(e.value, v);
          e.at = clock();
          e.error = undefined;
          return e.value as T;
        },
        (err: unknown) => {
          if (e.gen !== gen) return replaced(() => { throw err; });
          e.error = err instanceof Error ? err.message : String(err);
          // begun before the socket came back, failed after: asked again (with this key's own loader) while a screen
          // shows it. Once per recovery: the retry starts in the current recovery, so it is asked again only if the
          // socket comes back once more before it fails (never a loop within one recovery)
          if (recoveryEpoch() > epoch && e.subs.size > 0) {
            queueMicrotask(() => { if (m.get(key) === e && e.gen === gen) void cache.fetch(key, fn, { force: true, retried: true }).catch(() => undefined); });
          }
          throw err;
        },
      );
      e.p = p;
      const settle = () => { if (e.p === p) e.p = undefined; if (e.gen === gen) notify(e); };
      p.then(settle, settle);
      return p;
    },
    peek: <T,>(key: string) => m.get(key)?.value as T | undefined,
    fresh(key, staleMs) {
      const e = m.get(key);
      return !!e && e.value !== undefined && e.at > 0 && clock() - e.at < staleMs;
    },
    set(key, value) {
      const e = entry(key);
      e.gen++; // an older request still in flight must not overwrite this
      e.p = undefined;
      const v = keepSame(e.value, value);
      const changed = v !== e.value || e.error !== undefined;
      e.value = v;
      e.at = clock();
      e.error = undefined;
      if (changed) notify(e);
    },
    invalidate(match) {
      const hit = typeof match === "string" ? (k: string) => k === match : match;
      for (const [k, e] of m) {
        if (!hit(k)) continue;
        e.at = 0;
        const fn = refetch.get(k);
        if (e.subs.size > 0 && fn) void cache.fetch(k, fn, { force: true }).catch(() => undefined);
      }
    },
    retryFailed() {
      for (const [k, e] of m) {
        const fn = refetch.get(k);
        if (e.error !== undefined && !e.p && e.subs.size > 0 && fn) void cache.fetch(k, fn, { force: true }).catch(() => undefined);
      }
    },
    subscribe(key, cb) {
      const e = entry(key);
      e.subs.add(cb);
      return () => { e.subs.delete(cb); };
    },
    loading: (key) => !!m.get(key)?.p,
    error: (key) => m.get(key)?.error,
    drop(match) {
      for (const k of [...m.keys()]) if (match(k)) { const e = m.get(k)!; e.gen++; m.delete(k); refetch.delete(k); }
    },
    clear() { m.clear(); refetch.clear(); },
  };
  return cache;
}

/**
 * When the socket is back after it was lost, every key a screen shows whose last read failed is asked for again, once
 * (a reader without a poll, like Fleet, would otherwise keep its error until it is opened again). Returns the
 * unsubscribe.
 */
export function retryFailedOnReconnect(cache: QueryCache): () => void {
  return onSocketBack(() => cache.retryFailed());
}

/** The app's one cache. */
export const queries = createQueryCache();

/**
 * `setInterval` that does not run while the page is hidden (another tab, a minimised or covered desktop window). A
 * tick skipped while hidden runs as soon as the page shows again, so data is never older than one period on screen.
 */
export function visibleInterval(fn: () => void, ms: number, doc: Pick<Document, "visibilityState" | "addEventListener" | "removeEventListener"> | undefined = typeof document === "undefined" ? undefined : document): () => void {
  let missed = false;
  // a tick that falls while the window is hidden or the socket is lost runs when both are back
  const blocked = () => doc?.visibilityState === "hidden" || pollsHeld();
  const t = setInterval(() => { if (blocked()) missed = true; else fn(); }, ms);
  const onShow = () => { if (!blocked() && missed) { missed = false; fn(); } };
  doc?.addEventListener("visibilitychange", onShow);
  const offUp = onSocketBack(onShow);
  return () => { clearInterval(t); doc?.removeEventListener("visibilitychange", onShow); offUp(); };
}

export interface QueryState<T> {
  data: T | null;
  error: string | null;
  /** An earlier answer is on screen and a newer one is on its way. */
  refreshing: boolean;
  /** Counts the answers (and failures) this screen has received: it moves even when an answer brings the same content,
   *  which keeps the same `data` object. */
  answers: number;
  reload: () => void;
}

/**
 * One cached document on screen. The held answer (from an earlier visit, a prefetch or another screen) is the first
 * paint; it is asked for again when older than `staleMs`, and every `refreshMs` while the page is visible. A null key
 * shows nothing and asks for nothing.
 */
export function useQuery<T>(key: string | null, fn: () => Promise<T>, opts: { staleMs?: number; refreshMs?: number; cache?: QueryCache } = {}): QueryState<T> {
  const cache = opts.cache ?? queries;
  const fnRef = useRef(fn);
  fnRef.current = fn;
  const read = () => (key === null ? null : (cache.peek<T>(key) ?? null));
  const [data, setData] = useState<T | null>(read);
  const [error, setError] = useState<string | null>(null);
  const [fresh, setFresh] = useState(() => key !== null && cache.fresh(key, opts.staleMs ?? 0));
  const [n, setN] = useState(0);
  const [answers, setAnswers] = useState(0);
  const asked = useRef(0);
  const staleMs = opts.staleMs ?? 0;
  const refreshMs = opts.refreshMs ?? 0;
  useEffect(() => {
    if (key === null) { setData(null); setError(null); setFresh(false); return undefined; }
    let live = true;
    // this key's own loader, bound now: the cache keeps it to ask the key again (an invalidation, a reconnect), so it
    // must never follow the screen onto another key (seven days' money was stored as today's)
    const loader = fnRef.current;
    setData(cache.peek<T>(key) ?? null);
    // What the screen shows is what the cache holds for the key (its newest answer, and its error once no newer request
    // is on its way), never the answer of one request: a request an invalidation replaced can finish last, and the
    // cache keeps the newer answer while that request's own one would have put turn 1 back on screen.
    const show = (failed?: string) => {
      const v = cache.peek<T>(key);
      const busy = cache.loading(key);
      if (v !== undefined) { setData(v); setFresh(!busy); }
      const err = cache.error(key) || failed;
      if (err && !busy) setError(err);
      else if (v !== undefined) setError(null);
    };
    // only this screen's latest ask reports (an older one's outcome is the cache's, which `show` already has)
    let last = 0;
    const ask = (force: boolean, s = staleMs) => {
      if (!cache.fresh(key, s) || force) setFresh(false);
      const mine = ++last;
      const done = (failed?: string) => {
        if (!live || mine !== last) return;
        show(failed);
        setAnswers((x) => x + 1);
      };
      cache.fetch(key, loader, { staleMs: s, force }).then(
        () => done(),
        (e: Error) => done(e.message || "The request failed."),
      );
    };
    // another screen (or an invalidation) brought a newer answer for this key
    const off = cache.subscribe(key, () => { if (live) show(); });
    // a reload always asks; a mount or a new key shares a request in flight and a fresh answer
    ask(n !== asked.current);
    asked.current = n;
    // a poll asks unless another screen brought an answer within the last half period
    const stop = refreshMs > 0 ? visibleInterval(() => ask(false, Math.min(staleMs, refreshMs / 2)), refreshMs) : undefined;
    return () => { live = false; off(); stop?.(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, n, staleMs, refreshMs, cache]);
  return { data, error, refreshing: data !== null && !fresh && error === null, answers, reload: () => setN((x) => x + 1) };
}
