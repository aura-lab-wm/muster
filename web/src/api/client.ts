// The one module that talks to the server: REST under /api/v1, WebSocket at /ws.
// Same-origin cookies carry the session; every write carries `X-Aura: 1`.
import { KEEP_ENDED } from "../state/history";
import { normalizeEvents } from "./normalize";
import type {
  AccountsDoc, AgentsDoc, Billing, Bootstrap, ChangesDoc, ContextView, DoctorDoc, FleetRow, Health, MoneyDoc, NewSession, PermOption,
  Route, RoutesDoc, SeqEvent, SessionDetail, SessionSummary, StatusLineView, WsMessage,
} from "./types";

const BASE = "api/v1";

export class ApiError extends Error {
  constructor(public status: number, message: string) {
    super(message);
  }
}

// A GET already in flight for the same path is shared by every caller that asks before it returns, so a screen and
// its panels asking for one document at mount send one request. Shared only until something may have changed: any
// write, and any message from the server (an event, a session list), start fresh requests.
const inflight = new Map<string, Promise<unknown>>();

/** Requests begun before this call are no longer shared with later callers. */
export function forgetInflight(): void {
  inflight.clear();
}

// ---- the server's reachability: the socket says when it goes and when it is back ----------------------------------

let serverUp = true;
const upListeners = new Set<() => void>();
/** The socket's word on the server (the socket is the one connection that notices it go and come back). While it is
 *  gone, no GET is sent to it (a page left on a stopped server fired polls at it: ERR_CONNECTION_REFUSED); readers that
 *  wait for it (polls) run when it is back. */
export function setServerUp(up: boolean): void {
  const was = serverUp;
  serverUp = up;
  if (up && !was) for (const l of [...upListeners]) { try { l(); } catch { /* a listener never breaks the socket */ } }
}
export const isServerUp = (): boolean => serverUp;
/** Called each time the server is back; returns the unsubscribe. */
export function onServerUp(l: () => void): () => void {
  upListeners.add(l);
  return () => { upListeners.delete(l); };
}

function req<T>(method: "GET" | "POST", path: string, body?: unknown): Promise<T> {
  if (method === "GET" && !serverUp) return Promise.reject(new ApiError(0, "The aura server is not reachable (it is read again when it is back)"));
  if (method !== "GET") {
    forgetInflight();
    const p = send<T>(method, path, body);
    p.then(forgetInflight, forgetInflight);
    return p;
  }
  const have = inflight.get(path);
  if (have) return have as Promise<T>;
  const p = send<T>(method, path, body);
  inflight.set(path, p);
  const done = () => { if (inflight.get(path) === p) inflight.delete(path); };
  p.then(done, done);
  return p;
}

async function send<T>(method: "GET" | "POST", path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (method !== "GET") headers["X-Aura"] = "1";
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const res = await fetch(`${BASE}${path}`, {
    method,
    headers,
    credentials: "same-origin",
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  if (!res.ok) {
    let msg = res.statusText;
    try {
      const j = (await res.json()) as { error?: string; message?: string; reason?: string };
      msg = j.error ?? j.message ?? j.reason ?? msg;
    } catch {
      /* keep statusText */
    }
    throw new ApiError(res.status, msg);
  }
  // a 202 can come with no body
  try { return (await res.json()) as T; } catch { return {} as T; }
}

const enc = encodeURIComponent;

// ---- session events: pages, and the first page fetched ahead on hover -------------------------------------------------------

/** Events asked for per page. A page of an ended session shorter than this is the whole rest of its transcript. */
export const EVENTS_PAGE = 5000;
export interface EventsPage { events: SeqEvent[]; next: number; live?: boolean }

function eventsPage(id: string, since: number): Promise<EventsPage> {
  return req<{ events: unknown[]; next: number; live?: boolean }>("GET", `/sessions/${enc(id)}/events?since=${since}&limit=${EVENTS_PAGE}`).then(
    (d): EventsPage => ({ ...d, events: normalizeEvents(d.events) }),
  );
}

/** A prefetched first page is used by the next read of that session within this time, once. */
const PREFETCH_MS = 15_000;
const prefetched = new Map<string, { p: Promise<EventsPage>; at: number }>();
/** Sessions whose whole transcript was read lately, newest first: the page most likely still holds them. */
let read: string[] = [];
const markRead = (id: string) => { read = [id, ...read.filter((x) => x !== id)].slice(0, KEEP_ENDED + 1); };

/**
 * Fetch a session's first page of events ahead of its opening (the pointer is on its row). Skipped when that session
 * was read lately (its log is most likely still held) or a prefetch is already waiting.
 */
/** Drop prefetched pages nobody used in time (a page can hold thousands of events). */
function pruneAhead(now: number): void {
  for (const [k, v] of prefetched) if (now - v.at >= PREFETCH_MS) prefetched.delete(k);
}

export function prefetchEvents(id: string): void {
  const now = Date.now();
  pruneAhead(now);
  const have = prefetched.get(id);
  if (read.includes(id) || (have && Date.now() - have.at < PREFETCH_MS)) return;
  const p = eventsPage(id, 0);
  prefetched.set(id, { p, at: Date.now() });
  p.catch(() => { if (prefetched.get(id)?.p === p) prefetched.delete(id); });
}

/** For tests: forget prefetches and reads. */
export function resetEventsPrefetch(): void {
  prefetched.clear();
  read = [];
}

// ---- route normalisation: the contract shape, or the raw `aura routes --json` shape -------------

interface RawRoute {
  id: string;
  label?: string;
  model?: string;
  where?: string;
  group?: string | null;
  billing?: string;
  kind?: string;
  cost_per_token?: { in: number | null; out: number | null } | null;
  price?: { in_per_m: number; out_per_m: number } | null;
  ctx?: number | null;
  context?: number | null;
  health?: Health;
  plan_use?: string | null;
  note?: string;
  price_note?: string | null;
  disabled?: string | null;
  vision?: boolean | null;
  reasoning?: boolean | null;
  where_note?: string;
  limit?: { window: string; resets_at: number | null } | null;
}

function billingOf(r: RawRoute): Billing {
  switch (r.billing) {
    case "plan": case "metered": case "unpriced": case "free": case "gpu": case "local":
      return r.billing;
    case "subscription": return "plan";
    // the gateway's `cloud` (Ollama cloud) bills per token and lists a cost of 0: unpriced, not free
    case "cloud": return "unpriced";
    default: return "unpriced";
  }
}

export function normalizeRoute(r: RawRoute): Route {
  const billing = billingOf(r);
  // an unpriced route has no rate: a 0 in the catalogue means "not listed", never "$0.00"
  const price = billing === "unpriced" ? null : r.price ?? (r.cost_per_token && r.cost_per_token.in != null && r.cost_per_token.out != null
    ? { in_per_m: r.cost_per_token.in * 1e6, out_per_m: r.cost_per_token.out * 1e6 }
    : null);
  return {
    id: r.id,
    label: r.label ?? r.id,
    model: r.model ?? r.id,
    where: r.where ?? "",
    group: r.group ?? null,
    billing,
    price,
    plan_use: r.plan_use ?? null,
    context: r.context ?? r.ctx ?? null,
    health: r.health ?? "ok",
    note: r.note || r.price_note || "",
    disabled: r.disabled ?? null,
    kind: r.kind,
    vision: r.vision ?? null,
    reasoning: r.reasoning ?? null,
    where_note: r.where_note,
    limit: r.limit ?? null,
  };
}

type RawRoutesDoc = { agent: string; account?: RoutesDoc["account"]; routes: RawRoute[]; installed?: boolean; display?: string; gateway?: { models: number; error: string | null } | null };

export function normalizeRoutes(d: RawRoutesDoc): RoutesDoc {
  return { agent: d.agent, account: d.account ?? null, routes: d.routes.map(normalizeRoute), installed: d.installed, display: d.display, gateway: d.gateway };
}

export const api = {
  bootstrap: () => req<Bootstrap>("GET", "/bootstrap"),
  agents: () => req<AgentsDoc | AgentsDoc["agents"]>("GET", "/agents").then((d) => (Array.isArray(d) ? d : d.agents)),
  routes: (agent: string, build?: string | null) => req<RawRoutesDoc>("GET", `/routes?agent=${enc(agent)}${build ? `&build=${enc(build)}` : ""}`).then(normalizeRoutes),
  accounts: () => req<AccountsDoc>("GET", "/accounts"),
  // `refresh`: read each agent's model list again first ("Run the check again")
  doctor: (refresh = false) => req<DoctorDoc>("GET", refresh ? "/doctor?refresh=true" : "/doctor"),
  fleet: () => req<FleetRow[]>("GET", "/fleet"),
  money: (since: "today" | "7d") => req<MoneyDoc>("GET", `/money?since=${since}`),
  sessions: () => req<SessionSummary[]>("GET", "/sessions"),
  session: (id: string) => req<SessionDetail>("GET", `/sessions/${enc(id)}`),
  /** A page of a session's events after `since`; the first page may come from a hover prefetch (see prefetchEvents). */
  events: (id: string, since: number): Promise<EventsPage> => {
    const pre = prefetched.get(id);
    if (pre) prefetched.delete(id);
    pruneAhead(Date.now());
    if (since === 0) markRead(id);
    return pre && since === 0 && Date.now() - pre.at < PREFETCH_MS ? pre.p : eventsPage(id, since);
  },
  createSession: (b: NewSession) => req<{ id: string }>("POST", "/sessions", b),
  prompt: (id: string, text: string) => req<{ turn: number | null }>("POST", `/sessions/${enc(id)}/prompt`, { text }),
  steer: (id: string, text: string) => req<{ ok: boolean }>("POST", `/sessions/${enc(id)}/steer`, { text }),
  cancel: (id: string) => req<{ ok: boolean }>("POST", `/sessions/${enc(id)}/cancel`),
  permission: (id: string, request_id: string, option: PermOption) =>
    req<{ ok: boolean }>("POST", `/sessions/${enc(id)}/permission`, { request_id, option }),
  setModel: (id: string, model: string) => req<{ ok: boolean }>("POST", `/sessions/${enc(id)}/model`, { model }),
  close: (id: string) => req<{ ok: boolean }>("POST", `/sessions/${enc(id)}/close`),
  changes: (id: string) => req<ChangesDoc>("GET", `/sessions/${enc(id)}/changes`),
  diff: (id: string, turn: number, path: string) =>
    req<{ unified: string }>("GET", `/sessions/${enc(id)}/diff?turn=${turn}&path=${enc(path)}`),
  context: (id: string) => req<ContextView>("GET", `/sessions/${enc(id)}/context`),
  /** Ask a live Claude session for a fresh breakdown (202; the answer arrives as a context_usage event). */
  contextRefresh: (id: string) => req<{ ok?: boolean }>("POST", `/sessions/${enc(id)}/context/refresh`),
  /** Only the width goes to the server; the command is never sent. */
  statusline: (id: string, cols: number) => req<StatusLineView>("GET", `/sessions/${enc(id)}/statusline?cols=${Math.trunc(cols)}`),
  undo: (id: string, turn: number) => req<{ ok: boolean; redo_ref: string; restored?: number; removed?: number }>("POST", `/sessions/${enc(id)}/undo`, { turn }),
};

// ---- WebSocket ------------------------------------------------------------------------------

export interface Socket {
  close(): void;
}

const taps = new Set<(m: WsMessage) => void>();

/** Every message of the app's socket, before the store sees it (the query cache invalidates on it). */
export function onWsMessage(fn: (m: WsMessage) => void): () => void {
  taps.add(fn);
  return () => { taps.delete(fn); };
}

/** Opens /ws (same origin) and reconnects with backoff. `onOpen` fires on every (re)connect so the
 *  caller can replay missed events with `api.events(id, since)`. */
export function connectWs(handlers: {
  onMessage: (m: WsMessage) => void;
  onOpen: () => void;
  onState: (up: boolean) => void;
}): Socket {
  let ws: WebSocket | null = null;
  let closed = false;
  let delay = 500;
  let timer: ReturnType<typeof setTimeout> | undefined;

  const open = () => {
    const url = new URL("ws", document.baseURI);
    url.protocol = url.protocol === "https:" ? "wss:" : "ws:";
    ws = new WebSocket(url);
    ws.onopen = () => {
      delay = 500;
      setServerUp(true);
      handlers.onState(true);
      handlers.onOpen();
    };
    ws.onmessage = (e) => {
      let m: WsMessage;
      try {
        m = JSON.parse(String(e.data)) as WsMessage;
      } catch {
        return; /* ignore a malformed frame */
      }
      // the server says something changed: a GET begun before this message is not shared any more
      forgetInflight();
      for (const tap of [...taps]) {
        try { tap(m); } catch { /* a tap never breaks the socket */ }
      }
      try {
        handlers.onMessage(m);
      } catch {
        /* as before: a frame the store cannot apply is dropped */
      }
    };
    ws.onclose = () => {
      setServerUp(false);
      handlers.onState(false);
      if (closed) return;
      timer = setTimeout(open, delay);
      delay = Math.min(delay * 2, 8000);
    };
    ws.onerror = () => ws?.close();
  };
  open();
  return {
    close() {
      closed = true;
      if (timer) clearTimeout(timer);
      ws?.close();
    },
  };
}
