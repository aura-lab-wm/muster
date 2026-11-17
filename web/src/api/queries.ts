// The app's read-only documents in the shared query cache (see query.ts): how fresh each must be, what a hover or the
// keyboard focus fetches ahead of a click, and which server messages make which documents stale.
import { useEffect } from "react";
import { isEnded } from "../format";
import { loadRoutes, invalidateRoutes } from "../state/routes";
import { api, onWsMessage, prefetchEvents } from "./client";
import { queries, useQuery, type QueryState } from "./query";
import type { AccountsDoc, DoctorDoc, FleetRow, MoneyDoc, SessionDetail, SessionSummary, WsMessage } from "./types";

/** An answer younger than this is shown with no request; an older one is shown while it is asked for again. */
export const FRESH = {
  doctor: 15_000,
  fleet: 15_000,
  money: 10_000,
  accounts: 60_000,
  /** a session's detail (its turn's end makes it stale at once): a fetch ahead from the pointer is used, not repeated */
  session: 5_000,
} as const;

export const KEY = {
  doctor: "doctor",
  fleet: "fleet",
  money: (since: "today" | "7d") => `money:${since}`,
  accounts: "accounts",
  session: (id: string) => `session:${id}`,
} as const;

const noop = () => undefined;

export const fetchFleet = () => queries.fetch(KEY.fleet, () => api.fleet(), { staleMs: FRESH.fleet });
export const fetchDoctor = () => queries.fetch(KEY.doctor, () => api.doctor(), { staleMs: FRESH.doctor });
export const fetchMoney = (since: "today" | "7d", force = false) => queries.fetch(KEY.money(since), () => api.money(since), { staleMs: FRESH.money, force });
export const fetchAccounts = () => queries.fetch(KEY.accounts, () => api.accounts(), { staleMs: FRESH.accounts });
export const fetchSession = (id: string, staleMs: number = FRESH.session) => queries.fetch(KEY.session(id), () => api.session(id), { staleMs });

export const useFleet = (): QueryState<FleetRow[]> => useQuery(KEY.fleet, () => api.fleet(), { staleMs: FRESH.fleet });
export const useMoney = (since: "today" | "7d"): QueryState<MoneyDoc> => useQuery(KEY.money(since), () => api.money(since), { staleMs: FRESH.money });
/** `load` decides the request (Doctor's "Run the check again" asks with refresh); it is called only when one is due. */
export const useDoctor = (load: () => Promise<DoctorDoc> = () => api.doctor()): QueryState<DoctorDoc> => useQuery(KEY.doctor, load, { staleMs: FRESH.doctor });
/** A session's detail; null id = none. Several panels of one session share one request and one answer. */
export const useSession = (id: string | null | undefined): QueryState<SessionDetail> => useQuery(id ? KEY.session(id) : null, () => api.session(id as string), { staleMs: FRESH.session });

/**
 * The store's poll of today's money and the accounts, through the cache, so the Money screen and the top bar share one
 * answer: the Money screen opens on what the bar already has, and a refresh of either reaches both.
 * Accounts change only when a login changes, so they are asked for at most once a minute.
 */
export function refreshMoneyDocs(onMoney: (d: MoneyDoc) => void, onAccounts: (d: AccountsDoc) => void): void {
  fetchMoney("today", true).then(onMoney, noop);
  fetchAccounts().then(onAccounts, noop);
}

/** Follow the cached money and accounts (another screen's read, or a turn's end, brings a newer one). */
export function watchMoneyDocs(onMoney: (d: MoneyDoc) => void, onAccounts: (d: AccountsDoc) => void): () => void {
  const a = queries.subscribe(KEY.money("today"), () => { const d = queries.peek<MoneyDoc>(KEY.money("today")); if (d) onMoney(d); });
  const b = queries.subscribe(KEY.accounts, () => { const d = queries.peek<AccountsDoc>(KEY.accounts); if (d) onAccounts(d); });
  return () => { a(); b(); };
}

/** How long after a session's end its changes record may still be completed (the end-of-turn snapshot can land a
 *  moment after the turn's end). After that, a record with fewer turns than the log never catches up. */
export const CHANGES_SETTLE_MS = 20_000;
/** Re-reads of a changes record that is behind the log, at most. */
export const CHANGES_RETRIES = 8;

/**
 * Whether the Changes panel should read the record again: it is behind the log, it has not been asked too often, and
 * the session is running or ended only moments ago. A session that ended long ago cannot gain a snapshot, so its
 * record is read once, not nine times in twelve seconds every time it is opened.
 */
export function changesRetryDue(behind: boolean, tick: number, endedAt: string | null | undefined, now: number = Date.now()): boolean {
  if (!behind || tick >= CHANGES_RETRIES) return false;
  if (!endedAt) return true;
  const end = Date.parse(endedAt);
  return !Number.isFinite(end) || now - end < CHANGES_SETTLE_MS;
}

// ---- what a server message makes stale ------------------------------------------------------------------------------------

/** The agent of each session and whether it has ended, from the latest session lists. */
const agentOf = new Map<string, string>();
const endedSet = new Set<string>();

export interface Stale {
  keys: string[];
  /** agents whose route documents (plan use) are stale */
  routes: string[];
}

/**
 * What a socket message makes stale. A turn's end moves the money spent, the session's own detail and the plan use of
 * its agent's routes; a session starting or ending moves the fleet (sessions in 7 days, last route); a rate-limit
 * report moves the plan use. Everything else (text streaming in, tool calls) changes none of these documents.
 */
export function staleFor(m: WsMessage, agent: (session: string) => string | undefined = (s) => agentOf.get(s)): Stale {
  if (m.type !== "event") return { keys: [], routes: [] };
  const t = m.event.type;
  const a = agent(m.session);
  const out: Stale = { keys: [], routes: [] };
  if (t === "turn_end" || t === "exited") out.keys.push(KEY.session(m.session), KEY.money("today"), KEY.money("7d"));
  if (t === "session_started" || t === "exited") out.keys.push(KEY.fleet);
  if ((t === "turn_end" || t === "rate_limit") && a) out.routes.push(a);
  return out;
}

function learn(sessions: Pick<SessionSummary, "id" | "agent" | "status">[]): void {
  for (const s of sessions) {
    agentOf.set(s.id, s.agent);
    if (isEnded(s)) endedSet.add(s.id); else endedSet.delete(s.id);
  }
}

let pendingKeys = new Set<string>();
let pendingRoutes = new Set<string>();
let flushT: ReturnType<typeof setTimeout> | undefined;
/** Invalidations are gathered for this long, so a burst of turns ends (several sessions) asks once per document. */
export const INVALIDATE_DELAY_MS = 400;

function flush(): void {
  flushT = undefined;
  const keys = pendingKeys;
  const routes = pendingRoutes;
  pendingKeys = new Set();
  pendingRoutes = new Set();
  if (keys.size) queries.invalidate((k) => keys.has(k));
  for (const a of routes) invalidateRoutes(a);
}

function onMessage(m: WsMessage): void {
  if (m.type === "sessions") {
    learn(m.sessions);
    return;
  }
  const st = staleFor(m);
  if (!st.keys.length && !st.routes.length) return;
  st.keys.forEach((k) => pendingKeys.add(k));
  st.routes.forEach((a) => pendingRoutes.add(a));
  if (!flushT) flushT = setTimeout(flush, INVALIDATE_DELAY_MS);
}

onWsMessage(onMessage);

// ---- fetch ahead: a pointer on (or keyboard focus reaching) a link fetches what its screen will ask for --------------------

export interface AheadCtx {
  /** The agents' names (their routes feed Start and Routes). */
  agents: string[];
  /** A session's agent, when known. */
  agentOf: (session: string) => string | undefined;
  /** Whether a session has ended (only an ended one's transcript is fetched ahead: a running one's is always held). */
  ended: (session: string) => boolean;
}

export type Ahead =
  | { kind: "fleet" } | { kind: "doctor" } | { kind: "money"; since: "today" | "7d" }
  | { kind: "routes"; agent: string } | { kind: "session"; id: string } | { kind: "events"; id: string };

/** What opening `href` will ask for, so it can be asked for first. */
export function aheadFor(href: string, ctx: AheadCtx): Ahead[] {
  const parts = href.replace(/^.*#\/?/, "").split("?")[0].split("/").filter(Boolean);
  const routes = (names: string[]): Ahead[] => names.map((agent) => ({ kind: "routes", agent }));
  switch (parts[0]) {
    case "fleet": return [{ kind: "fleet" }];
    case "doctor": return [{ kind: "doctor" }];
    case "money": return [{ kind: "money", since: "today" }];
    case "routes": return routes(ctx.agents);
    case "start": return [{ kind: "doctor" }, ...routes(ctx.agents)];
    case "sessions": {
      const id = parts[1];
      if (!id) return [];
      const a = ctx.agentOf(id);
      return [{ kind: "session", id }, ...(ctx.ended(id) ? [{ kind: "events", id } as Ahead] : []), ...(a ? routes([a]) : [])];
    }
    default: return [];
  }
}

function run(a: Ahead): void {
  switch (a.kind) {
    case "fleet": void fetchFleet().catch(noop); return;
    case "doctor": void fetchDoctor().catch(noop); return;
    case "money": void queries.fetch(KEY.money(a.since), () => api.money(a.since), { staleMs: FRESH.money }).catch(noop); return;
    case "routes": void loadRoutes(a.agent).catch(noop); return;
    // the detail the session screen paints first; at most once in 5 s however often the pointer passes
    case "session": void fetchSession(a.id, 5_000).catch(noop); return;
    case "events": prefetchEvents(a.id); return;
  }
}

/** The agents' names, kept from the last agents list read (Start and Routes ask for each one's routes). */
let agentNames: string[] = [];
export function setAgentNames(names: string[]): void {
  agentNames = names;
}

/** Fetch ahead for a link the pointer is on or the keyboard focus reached. */
export function fetchAhead(href: string): void {
  for (const a of aheadFor(href, { agents: agentNames, agentOf: (s) => agentOf.get(s), ended: (s) => endedSet.has(s) })) run(a);
}

/** The links that are fetched ahead: the screen navigation and the session rows. */
const AHEAD_LINKS = 'a[href^="#/"]';

/**
 * Fetch ahead for every in-app link under the pointer or the keyboard focus. One delegated listener, so no screen or
 * component needs to know; a pointer that only passes over a link for less than `HOVER_MS` asks for nothing.
 */
export const HOVER_MS = 60;
export function useFetchAhead(agents: string[], sessions: Pick<SessionSummary, "id" | "agent" | "status">[]): void {
  const names = agents.join("\n");
  useEffect(() => { setAgentNames(names ? names.split("\n") : []); }, [names]);
  useEffect(() => { learn(sessions); }, [sessions]);
  useEffect(() => {
    let t: ReturnType<typeof setTimeout> | undefined;
    let over: string | null = null;
    const linkOf = (e: Event) => ((e.target as Element | null)?.closest?.(AHEAD_LINKS) as HTMLAnchorElement | null)?.getAttribute("href") ?? null;
    const onOver = (e: Event) => {
      const h = linkOf(e);
      if (h === over) return;
      over = h;
      clearTimeout(t);
      if (h) t = setTimeout(() => fetchAhead(h), HOVER_MS);
    };
    const onFocus = (e: Event) => { const h = linkOf(e); if (h) fetchAhead(h); };
    document.addEventListener("pointerover", onOver);
    document.addEventListener("focusin", onFocus);
    return () => { clearTimeout(t); document.removeEventListener("pointerover", onOver); document.removeEventListener("focusin", onFocus); };
  }, []);
}

/** How long after the agents list arrives (and the browser is idle) the warm-up runs. */
export const WARM_DELAY_MS = 1500;
let warmed = false;

/** What the screens a click away ask for first: Start (the most opened screen, reached by a button or Cmd-T, so never
 *  hovered as a link) needs the checks and every agent's routes; Routes the same routes; Fleet the fleet. */
export function warmAhead(): void {
  warmed = true;
  void fetchDoctor().catch(noop);
  void fetchFleet().catch(noop);
  for (const a of agentNames) void loadRoutes(a).catch(noop);
}

/**
 * Once per page, after the first screen has what it needs and the browser has nothing else to do, fetch ahead what
 * the other screens open with, so their first visit paints from the cache. Skipped while the page is hidden; it runs
 * when the page shows.
 */
export function useWarmAhead(agents: string[]): void {
  const ready = agents.length > 0;
  useEffect(() => {
    if (!ready || warmed) return undefined;
    const w = window as Window & { requestIdleCallback?: (cb: () => void, o?: { timeout: number }) => number; cancelIdleCallback?: (n: number) => void };
    let idle: number | undefined;
    const go = () => {
      if (warmed) return;
      if (document.visibilityState === "hidden") { document.addEventListener("visibilitychange", go, { once: true }); return; }
      warmAhead();
    };
    const t = setTimeout(() => { if (w.requestIdleCallback) idle = w.requestIdleCallback(go, { timeout: 2000 }); else go(); }, WARM_DELAY_MS);
    return () => { clearTimeout(t); if (idle !== undefined) w.cancelIdleCallback?.(idle); document.removeEventListener("visibilitychange", go); };
  }, [ready]);
}
