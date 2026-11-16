import { useEffect, useState } from "react";
import { api } from "../api/client";
import type { RoutesDoc } from "../api/types";

/** A route document carries each route's plan use and limit, which change as windows fill and reset. */
export const ROUTES_TTL_MS = 15_000;
/** How often a mounted screen asks again. */
export const ROUTES_REFRESH_MS = 20_000;

interface Entry { p: Promise<RoutesDoc>; at: number; doc?: RoutesDoc }
const cache = new Map<string, Entry>();

/** Stale after the TTL, or once any limit it shows has passed its reset time. */
function stale(e: Entry, now: number): boolean {
  // a request still in flight is the answer to every caller: a slow one is never asked twice
  if (!e.doc) return false;
  if (now - e.at >= ROUTES_TTL_MS) return true;
  return !!e.doc?.routes.some((r) => r.limit?.resets_at != null && r.limit.resets_at * 1000 <= now);
}

/** The routes of an agent; with `build`, the plan use read for the account that build would launch with. */
export function loadRoutes(agent: string, build?: string | null): Promise<RoutesDoc> {
  const now = Date.now();
  const k = build ? `${agent}|${build}` : agent;
  let e = cache.get(k);
  if (!e || stale(e, now)) {
    const p = api.routes(agent, build);
    const entry: Entry = { p, at: now };
    p.then((d) => { entry.doc = d; }, () => { if (cache.get(k) === entry) cache.delete(k); });
    cache.set(k, entry);
    e = entry;
  }
  return e.p;
}

export function clearRoutesCache(): void {
  cache.clear();
}

export function useRoutes(agent: string | null | undefined): RoutesDoc | null {
  const [doc, setDoc] = useState<RoutesDoc | null>(null);
  useEffect(() => {
    let live = true;
    setDoc(null);
    if (agent) loadRoutes(agent).then((d) => live && setDoc(d)).catch(() => undefined);
    return () => { live = false; };
  }, [agent]);
  return doc;
}

/**
 * Ask for these agents' routes, the `first` agent's before all the others, so the screen can show
 * the agent in front of the operator as soon as its routes arrive instead of after every agent's.
 * Every request goes through [`loadRoutes`], so an agent is never asked for twice at once.
 */
export function pullRoutes(names: string[], first: string | null | undefined, onDoc: (name: string, d: RoutesDoc) => void, onFail?: (name: string) => void): Promise<void> {
  const one = (n: string) => loadRoutes(n).then((d) => onDoc(n, d), () => onFail?.(n));
  const lead = first && names.includes(first) ? first : null;
  const rest = names.filter((n) => n !== lead);
  const others = () => Promise.all(rest.map(one)).then(() => undefined);
  return lead ? one(lead).then(others) : others();
}

/** The route documents of these agents, asked for again while the screen stays open so a route
 *  that reached its limit becomes selectable after the reset without a reload. */
export function useRouteDocs(names: string[], first?: string | null): Record<string, RoutesDoc> {
  const [docs, setDocs] = useState<Record<string, RoutesDoc>>({});
  const key = names.join("\n");
  useEffect(() => {
    let live = true;
    const pull = () => void pullRoutes(names, first, (n, d) => live && setDocs((x) => (x[n] === d ? x : { ...x, [n]: d })));
    pull();
    const t = setInterval(pull, ROUTES_REFRESH_MS);
    return () => { live = false; clearInterval(t); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, first]);
  return docs;
}

/** The routes of one agent for one build, asked for again while mounted. Null until the first answer. */
export function useBuildRoutes(agent: string | null | undefined, build: string | null | undefined): RoutesDoc | null {
  const [doc, setDoc] = useState<RoutesDoc | null>(null);
  useEffect(() => {
    let live = true;
    setDoc(null);
    if (!agent || !build) return undefined;
    const pull = () => { loadRoutes(agent, build).then((d) => live && setDoc((x) => (x === d ? x : d))).catch(() => undefined); };
    pull();
    const t = setInterval(pull, ROUTES_REFRESH_MS);
    return () => { live = false; clearInterval(t); };
  }, [agent, build]);
  return doc;
}

/** True once every agent's routes have been answered (a document, or a failure): before that a screen that lays
 *  out all of them shows its loading state, so columns and filters land once instead of moving as each arrives. */
export function routesSettled(names: string[], have: (name: string) => boolean): boolean {
  return names.length > 0 && names.every(have);
}

/** Like `useRouteDocs`, with `settled`: every agent has answered, with its routes or a failure. */
export function useRouteDocsSettled(names: string[]): { docs: Record<string, RoutesDoc>; settled: boolean } {
  const [docs, setDocs] = useState<Record<string, RoutesDoc>>({});
  const [failed, setFailed] = useState<Record<string, true>>({});
  const key = names.join("\n");
  useEffect(() => {
    let live = true;
    const pull = () => void pullRoutes(names, null,
      (n, d) => { if (!live) return; setDocs((x) => (x[n] === d ? x : { ...x, [n]: d })); setFailed((f) => { if (!f[n]) return f; const g = { ...f }; delete g[n]; return g; }); },
      (n) => live && setFailed((f) => (f[n] ? f : { ...f, [n]: true })));
    pull();
    const t = setInterval(pull, ROUTES_REFRESH_MS);
    return () => { live = false; clearInterval(t); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  return { docs, settled: routesSettled(names, (n) => !!docs[n] || !!failed[n]) };
}
