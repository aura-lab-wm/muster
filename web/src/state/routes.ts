import { useEffect, useState } from "react";
import { api } from "../api/client";
import { queries, visibleInterval } from "../api/query";
import type { RoutesDoc } from "../api/types";

/**
 * A route document carries each route's plan use and limit. Plan use moves after a turn (a turn's end makes that
 * agent's documents stale at once, see `api/queries.ts`) and a limit lifts at its reset time (checked on every read),
 * so a held document is good for a minute otherwise.
 */
export const ROUTES_TTL_MS = 60_000;
/** How often a mounted screen checks its documents (a fresh one costs no request). */
export const ROUTES_REFRESH_MS = 20_000;

const keyOf = (agent: string, build?: string | null) => `routes:${agent}${build ? `|${build}` : ""}`;

/** A limit it shows has passed its reset time: the document must be read again whatever its age. */
function resetPassed(d: RoutesDoc | undefined, now: number): boolean {
  return !!d?.routes.some((r) => r.limit?.resets_at != null && r.limit.resets_at * 1000 <= now);
}

/** The routes of an agent; with `build`, the plan use read for the account that build would launch with. */
export function loadRoutes(agent: string, build?: string | null): Promise<RoutesDoc> {
  const k = keyOf(agent, build);
  // a request still in flight is the answer to every caller: a slow one is never asked twice
  const force = !queries.loading(k) && resetPassed(queries.peek<RoutesDoc>(k), Date.now());
  return queries.fetch(k, () => api.routes(agent, build), { staleMs: ROUTES_TTL_MS, force });
}

/** The document held for an agent (and build), if any: what a screen paints before it asks again. */
export function peekRoutes(agent: string, build?: string | null): RoutesDoc | undefined {
  return queries.peek<RoutesDoc>(keyOf(agent, build));
}

/** Every held document of these agents (all builds) is stale: the next read asks the server. */
export function invalidateRoutes(agent?: string): void {
  queries.invalidate((k) => k.startsWith("routes:") && (agent === undefined || k === keyOf(agent) || k.startsWith(`${keyOf(agent)}|`)));
}

/** Forget every held document (tests). */
export function clearRoutesCache(): void {
  queries.drop((k) => k.startsWith("routes:"));
}

/**
 * The build a screen should ask the routes of: none when it is the agent's first build, because the server answers a
 * request with no build for that one, so the plain document already is that build's (and one request serves both).
 */
export function routesBuild(builds: { name: string }[] | undefined, build: string | null | undefined): string | null {
  if (!build) return null;
  return builds?.[0]?.name === build ? null : build;
}

export function useRoutes(agent: string | null | undefined): RoutesDoc | null {
  const [doc, setDoc] = useState<RoutesDoc | null>(() => (agent ? peekRoutes(agent) ?? null : null));
  useEffect(() => {
    let live = true;
    setDoc(agent ? peekRoutes(agent) ?? null : null);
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

/** The held documents of these agents: a screen opened again paints them while it asks again. */
function held(names: string[]): Record<string, RoutesDoc> {
  const out: Record<string, RoutesDoc> = {};
  for (const n of names) { const d = peekRoutes(n); if (d) out[n] = d; }
  return out;
}

/** A newer document for any of these agents (another screen's read, or a turn's end) reaches this one too. */
function follow(names: string[], onDoc: (name: string, d: RoutesDoc) => void): () => void {
  const offs = names.map((n) => queries.subscribe(keyOf(n), () => { const d = peekRoutes(n); if (d) onDoc(n, d); }));
  return () => offs.forEach((off) => off());
}

/** The route documents of these agents, asked for again while the screen stays open and visible, so a route
 *  that reached its limit becomes selectable after the reset without a reload. */
export function useRouteDocs(names: string[], first?: string | null): Record<string, RoutesDoc> {
  const [docs, setDocs] = useState<Record<string, RoutesDoc>>(() => held(names));
  const key = names.join("\n");
  useEffect(() => {
    let live = true;
    const put = (n: string, d: RoutesDoc) => live && setDocs((x) => (x[n] === d ? x : { ...x, [n]: d }));
    setDocs((x) => { const h = held(names); return names.every((n) => x[n] === h[n]) && Object.keys(x).length === Object.keys(h).length ? x : h; });
    const pull = () => void pullRoutes(names, first, put);
    pull();
    const off = follow(names, put);
    const stop = visibleInterval(pull, ROUTES_REFRESH_MS);
    return () => { live = false; off(); stop(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, first]);
  return docs;
}

/** The routes of one agent for one build, asked for again while mounted and visible. Null until the first answer. */
export function useBuildRoutes(agent: string | null | undefined, build: string | null | undefined): RoutesDoc | null {
  const [doc, setDoc] = useState<RoutesDoc | null>(() => (agent && build ? peekRoutes(agent, build) ?? null : null));
  useEffect(() => {
    let live = true;
    setDoc(agent && build ? peekRoutes(agent, build) ?? null : null);
    if (!agent || !build) return undefined;
    const pull = () => { loadRoutes(agent, build).then((d) => live && setDoc((x) => (x === d ? x : d))).catch(() => undefined); };
    pull();
    const stop = visibleInterval(pull, ROUTES_REFRESH_MS);
    return () => { live = false; stop(); };
  }, [agent, build]);
  return doc;
}

/** True once every agent's routes have been answered (a document, or a failure): before that a screen that lays
 *  out all of them shows its loading state, so columns and filters land once instead of moving as each arrives. */
export function routesSettled(names: string[], have: (name: string) => boolean): boolean {
  return names.length > 0 && names.every(have);
}

/** Like `useRouteDocs`, with `settled`: every agent has answered, with its routes or a failure. Documents held from
 *  an earlier visit count as answered, so a second visit lays the screen out at once and refreshes it in place. */
export function useRouteDocsSettled(names: string[]): { docs: Record<string, RoutesDoc>; settled: boolean } {
  const [docs, setDocs] = useState<Record<string, RoutesDoc>>(() => held(names));
  const [failed, setFailed] = useState<Record<string, true>>({});
  const key = names.join("\n");
  useEffect(() => {
    let live = true;
    const put = (n: string, d: RoutesDoc) => {
      if (!live) return;
      setDocs((x) => (x[n] === d ? x : { ...x, [n]: d }));
      setFailed((f) => { if (!f[n]) return f; const g = { ...f }; delete g[n]; return g; });
    };
    setDocs((x) => { const h = held(names); return names.every((n) => x[n] === h[n]) && Object.keys(x).length === Object.keys(h).length ? x : h; });
    const pull = () => void pullRoutes(names, null, put, (n) => live && setFailed((f) => (f[n] ? f : { ...f, [n]: true })));
    pull();
    const off = follow(names, put);
    const stop = visibleInterval(pull, ROUTES_REFRESH_MS);
    return () => { live = false; off(); stop(); };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key]);
  return { docs, settled: routesSettled(names, (n) => !!docs[n] || !!failed[n]) };
}
