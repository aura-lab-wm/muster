// The one module that talks to the server: REST under /api/v1, WebSocket at /ws.
// Same-origin cookies carry the session; every write carries `X-Muster: 1`.
import { KEEP_ENDED } from "../state/history";
import { parseServerTimingDur, recordApiTiming } from "../state/perfMonitor";
import { normalizeEvents } from "./normalize";
import type {
  AccountsDoc, AgentsDoc, Billing, Bootstrap, CacheInspectorDoc, CacheSimDoc, CacheSimRequest, ChangesDoc, ContextChangesReport, ContextEditDoc, ContextItemDoc, ContextPending, ContextPreview, ContextVersionRow, ContextView, DoctorDoc, FleetRow, Health, MoneyDoc, NewSession, PatcherActionReq, PatcherAuditDoc, PatcherDiffDoc, PatcherOverviewDoc, PatcherPromptsDoc, PatcherSnapshotsDoc, PerfBenchDoc, PerfBenchRunResponse, PerfLiveDoc, PermOption,
  Route, RoutesDoc, SavedProject, SeqEvent, SessionDetail, SessionSummary, SetupStateDoc, StatusLineView, UpdateStatusDoc, WsMessage,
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

// ---- the socket's word, for the POLLS only ------------------------------------------------------------------------
// A one-shot read is never held: HTTP may answer while the socket cannot (the server refuses a 17th socket with 429).
// Only the periodic polls (sessions, money, routes, query refresh intervals, the re-read on coming back to the window)
// skip while the socket of the CURRENT connection, after it had opened, is lost: a page left on a stopped server fired
// its polls at it (ERR_CONNECTION_REFUSED on Windows CI). A poll so skipped runs once when that connection is back.

let lost = false;
const backListeners = new Set<() => void>();
/** The current connection's socket was open and is lost (its reconnects have not answered yet). */
export const pollsHeld = (): boolean => lost;
/** Called each time the current connection's socket is back after it was lost; returns the unsubscribe. */
export function onSocketBack(l: () => void): () => void {
  backListeners.add(l);
  return () => { backListeners.delete(l); };
}
let recoveries = 0;
/** How many times the current page's socket came back after it was lost: a read begun before the latest recovery that
 *  fails after it is asked again once (it may have failed only because the server was gone when it left). */
export const recoveryEpoch = (): number => recoveries;
function setLost(v: boolean): void {
  const was = lost;
  lost = v;
  if (was && !v) {
    recoveries++;
    for (const l of [...backListeners]) { try { l(); } catch { /* a listener never breaks the socket */ } }
  }
}
/** Tests: back to a fresh page's state. */
export function resetSocketState(): void { lost = false; generation++; }
/** Which socket owns the state: each socket opened takes the next number; a socket that is not the newest one, or that
 *  belongs to a closed connection, changes nothing (a disposed socket's late close cannot hold the newer one's polls). */
let generation = 0;

function req<T>(method: "GET" | "POST", path: string, body?: unknown): Promise<T> {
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
  if (method !== "GET") headers["X-Muster"] = "1";
  if (body !== undefined) headers["Content-Type"] = "application/json";
  const t0 = typeof performance !== "undefined" ? performance.now() : Date.now();
  const res = await fetch(`${BASE}${path}`, {
    method,
    headers,
    credentials: "same-origin",
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const elapsed = (typeof performance !== "undefined" ? performance.now() : Date.now()) - t0;
  const serverMs = parseServerTimingDur(res.headers?.get?.("Server-Timing") ?? null);
  recordApiTiming(path, elapsed, serverMs);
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
export interface EventsPage { events: SeqEvent[]; next: number; live?: boolean; recorded?: boolean }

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

// ---- route normalisation: the contract shape, or the raw `muster routes --json` shape -------------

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
  projects: () => req<{ projects: SavedProject[] }>("GET", "/projects"),
  addProject: (path: string, name?: string) => {
    const trimmed = name?.trim();
    return req<{ project: SavedProject; projects: SavedProject[] }>(
      "POST",
      "/projects",
      trimmed ? { path, name: trimmed } : { path },
    );
  },
  removeProject: (path: string) =>
    req<{ removed: boolean; projects: SavedProject[] }>("POST", "/projects/remove", { path }),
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
  /** `queued`: the agent cannot be steered mid-turn, so the message waits for the next turn. */
  steer: (id: string, text: string) => req<{ ok: boolean; queued?: boolean }>("POST", `/sessions/${enc(id)}/steer`, { text }),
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
  compactions: (id: string) => req<ContextChangesReport>("GET", `/sessions/${enc(id)}/context/compactions`),
  contextRefresh: (id: string) => req<{ ok?: boolean }>("POST", `/sessions/${enc(id)}/context/refresh`),
  /** Context edits with versions: what can change, the versions, one layer, a preview, apply, bring a version back. */
  contextEdit: (id: string) => req<ContextEditDoc>("GET", `/sessions/${enc(id)}/context/edit`),
  contextItem: (id: string, kind: string, name = "") => req<ContextItemDoc>("GET", `/sessions/${enc(id)}/context/item?kind=${enc(kind)}&name=${enc(name)}`),
  contextPreview: (id: string, p: ContextPending) => req<ContextPreview>("POST", `/sessions/${enc(id)}/context/preview`, p),
  contextApply: (id: string, p: ContextPending) => req<{ ok: boolean; version: ContextVersionRow; confirming?: boolean }>("POST", `/sessions/${enc(id)}/context/apply`, p),
  contextReconcile: (id: string) => req<{ ok: boolean; version: ContextVersionRow; confirming?: boolean }>("POST", `/sessions/${enc(id)}/context/reconcile`, {}),
  contextRestore: (id: string, n: number) => req<{ ok: boolean; version: ContextVersionRow }>("POST", `/sessions/${enc(id)}/context/restore`, { n }),
  contextCache: (id: string) => req<CacheInspectorDoc>("GET", `/sessions/${enc(id)}/context/cache`),
  simulateCache: (id: string, body: CacheSimRequest) => req<CacheSimDoc>("POST", `/sessions/${enc(id)}/context/cache/simulate`, body),
  patcherOverview: () => req<PatcherOverviewDoc>("GET", "/patcher/overview"),
  patcherPrompts: (agent: string) => req<PatcherPromptsDoc>("GET", `/patcher/prompts?agent=${enc(agent)}`),
  patcherDiff: (agent: string, target: string, base?: "pristine" | "lobotomized"): Promise<PatcherDiffDoc> =>
    req<PatcherDiffDoc>("GET", `/patcher/diff?agent=${enc(agent)}&target=${enc(target)}${base ? `&base=${enc(base)}` : ""}`),
  patcherAudit: (agent: string): Promise<PatcherAuditDoc> => req<PatcherAuditDoc>("GET", `/patcher/audit?agent=${enc(agent)}`),
  patcherSnapshots: (agent: string): Promise<PatcherSnapshotsDoc> => req<PatcherSnapshotsDoc>("GET", `/patcher/snapshots?agent=${enc(agent)}`),
  patcherAction: (body: PatcherActionReq) => req<PatcherPromptsDoc>("POST", "/patcher/action", body),
  perfBenchmarks: (limit?: number): Promise<PerfBenchDoc> =>
    req<PerfBenchDoc>(
      "GET",
      limit === undefined || !Number.isFinite(limit) ? "/perf/benchmarks" : `/perf/benchmarks?limit=${Math.trunc(limit)}`,
    ),
  runPerfBenchmarks: (body?: { runs?: number; label?: string }): Promise<PerfBenchRunResponse> =>
    req<PerfBenchRunResponse>("POST", "/perf/benchmarks/run", body ?? {}),
  perfLive: (): Promise<PerfLiveDoc> => req<PerfLiveDoc>("GET", "/perf/live"),
  /** Only the width goes to the server; the command is never sent. */
  statusline: (id: string, cols: number) => req<StatusLineView>("GET", `/sessions/${enc(id)}/statusline?cols=${Math.trunc(cols)}`),
  /** `confirm`: the turn's `confirm` keys from `/changes`, when the user agreed to revert other sessions' work too. */
  undo: (id: string, turn: number, confirm?: string[]) =>
    req<{ ok: boolean; redo_ref: string; restored?: number; removed?: number }>("POST", `/sessions/${enc(id)}/undo`, confirm?.length ? { turn, confirm } : { turn }),
  setupState: () => req<SetupStateDoc>("GET", "/setup/state"),
  completeSetup: (body: { completed?: boolean; default_cwd?: string; default_agent?: string | null; permission?: "bypass" | "ask" }) =>
    req<SetupStateDoc>("POST", "/setup/complete", body),
  connectAccount: (provider: string, api_key: string) => req<SetupStateDoc>("POST", "/accounts/connect", { provider, api_key }),
  disconnectAccount: (provider: string) => req<SetupStateDoc>("POST", "/accounts/disconnect", { provider }),
  updateStatus: () => req<UpdateStatusDoc>("GET", "/updates/status"),
  checkUpdates: () => req<UpdateStatusDoc>("POST", "/updates/check", {}),
  setUpdatePrefs: (body: { channel?: "stable" | "beta"; auto_check?: boolean }) => req<UpdateStatusDoc>("POST", "/updates/prefs", body),
  applyUpdate: () => req<UpdateStatusDoc>("POST", "/updates/apply", {}),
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
    const me = ++generation;
    const sock = new WebSocket(url);
    ws = sock;
    let opened = false;
    /** This socket still owns the state: the newest one, of a connection not closed. */
    const mine = () => !closed && me === generation;
    sock.onopen = () => {
      if (!mine()) return;
      opened = true;
      delay = 500;
      setLost(false);
      handlers.onState(true);
      handlers.onOpen();
    };
    sock.onmessage = (e) => {
      if (!mine()) return;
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
    sock.onclose = () => {
      if (!mine()) return;
      // lost only when it had opened: a socket the server refused (429) or that never got through says nothing about
      // HTTP; after a loss the state stays lost until a reconnect opens
      if (opened) setLost(true);
      handlers.onState(false);
      timer = setTimeout(open, delay);
      delay = Math.min(delay * 2, 8000);
    };
    sock.onerror = () => sock.close();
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
