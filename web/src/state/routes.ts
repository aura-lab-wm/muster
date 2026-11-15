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

/** The route documents of these agents, asked for again while the screen stays open so a route
 *  that reached its limit becomes selectable after the reset without a reload. */
export function useRouteDocs(names: string[]): Record<string, RoutesDoc> {
  const [docs, setDocs] = useState<Record<string, RoutesDoc>>({});
  const key = names.join("\n");
  useEffect(() => {
    let live = true;
    const pull = () => {
      for (const n of names) loadRoutes(n).then((d) => live && setDocs((x) => (x[n] === d ? x : { ...x, [n]: d }))).catch(() => undefined);
    };
    pull();
    const t = setInterval(pull, ROUTES_REFRESH_MS);
    return () => { live = false; clearInterval(t); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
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
