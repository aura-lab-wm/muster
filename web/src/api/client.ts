// The one module that talks to the server: REST under /api/v1, WebSocket at /ws.
// Same-origin cookies carry the session; every write carries `X-Aura: 1`.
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

async function req<T>(method: "GET" | "POST", path: string, body?: unknown): Promise<T> {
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
  const text = await res.text();
  return (text ? JSON.parse(text) : {}) as T;
}

const enc = encodeURIComponent;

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
  events: (id: string, since: number) =>
    req<{ events: unknown[]; next: number; live?: boolean }>("GET", `/sessions/${enc(id)}/events?since=${since}`).then(
      (d): { events: SeqEvent[]; next: number; live?: boolean } => ({ ...d, events: normalizeEvents(d.events) }),
    ),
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
      handlers.onState(true);
      handlers.onOpen();
    };
    ws.onmessage = (e) => {
      try {
        handlers.onMessage(JSON.parse(String(e.data)) as WsMessage);
      } catch {
        /* ignore a malformed frame */
      }
    };
    ws.onclose = () => {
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
