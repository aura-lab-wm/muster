// The menu bar popover's view model: what the /menubar page lists, computed from the same store the
// main window uses. Pure functions, no React. The popover asks the desktop shell for things by
// navigating to the exact paths below (see apps/desktop/src/tray_logic.rs); in a plain browser
// the same buttons go to the app's own routes.
import type { Billing, PermOption, SessionStatus } from "../api/types";
import { isEnded, modelOf, pct, rowTitle } from "../format";
import type { SessionState } from "./events";
import { inboxOf, type Req } from "./inbox";
import type { SessionRow } from "./store";

export interface MbRequest {
  key: string;
  session: string;
  request: string;
  /** When the agent raised it: with the id, tells a reused id apart. */
  t: number;
  agent: string;
  /** The agent id, for its logo. */
  agentId: string;
  /** The session's first prompt (or its folder). */
  title: string;
  /** What the agent wants: the tool and its target, shown in code type. */
  tool: string;
  target: string;
  allowOnce: boolean;
  reject: { option: PermOption; label: string } | null;
}

export interface MbLive {
  id: string;
  agent: string;
  agentId: string;
  model: string;
  title: string;
  state: string;
  attn: boolean;
  /** Context used, percent, or null when the server reports none. */
  ctx: number | null;
  billing: Billing;
}

export interface MbModel {
  requests: MbRequest[];
  live: MbLive[];
  quit: string;
}

const STATE_WORD: Partial<Record<SessionStatus, string>> = { starting: "Starting", streaming: "Streaming", waiting: "Needs you", idle: "Idle" };

/** "Quit" with nothing live, else "Quit (stops 2 sessions)": quitting ends every live session. */
export function quitLabel(live: number): string {
  return live > 0 ? `Quit (stops ${live} session${live === 1 ? "" : "s"})` : "Quit";
}

/**
 * `inbox` is the open requests when the caller already has them (the popover selects them, so a streamed chunk that
 * opens no request does not rebuild the model); without it they are read from `logs`.
 */
export function menubarModel(sessions: SessionRow[], logs: Record<string, SessionState>, display: (agent: string) => string, inbox?: Req[]): MbModel {
  const byId = new Map(sessions.map((s) => [s.id, s]));
  const requests = (inbox ?? inboxOf(sessions, logs)).flatMap((r): MbRequest[] => {
    const s = byId.get(r.session);
    if (!s) return [];
    const opts = r.perm.options;
    const reject = opts.includes("reject_once")
      ? { option: "reject_once" as const, label: "Reject" }
      : opts.includes("reject_always")
        ? { option: "reject_always" as const, label: "Never allow" }
        : null;
    return [{ key: `${r.session}:${r.perm.id}`, session: r.session, request: r.perm.id, t: r.perm.t, agent: display(s.agent), agentId: s.agent, title: rowTitle(s), tool: r.perm.tool, target: r.perm.title, allowOnce: opts.includes("allow_once"), reject }];
  });
  const live = sessions
    .filter((s) => !isEnded(s))
    .map((s): MbLive => ({
      id: s.id, agent: display(s.agent), agentId: s.agent, model: modelOf(s), title: rowTitle(s), state: STATE_WORD[s.status] ?? s.status, attn: s.status === "waiting" || s.needs_you,
      ctx: s.context ? pct(s.context.used, s.context.size) : null, billing: s.billing,
    }));
  return { requests, live, quit: quitLabel(live.length) };
}

// ---- where the buttons go ---------------------------------------------------------------------
export type ShellKind = "desktop" | "browser";

/** The desktop app marks its popover page with this flag (a fixed initialization script, not IPC). */
export function shellKind(w: { __musterShell?: unknown }): ShellKind {
  return w.__musterShell === "desktop" ? "desktop" : "browser";
}

export const isCanonicalUuid = (s: string): boolean => /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(s);

export type OpenTarget = { session: string } | { view: "start" } | Record<string, never>;

/**
 * Where "Open ..." goes. In the desktop app, one of the exact shell paths (the shell refuses any other shape;
 * an id that is not a canonical UUID falls back to plain "open"). In a browser, the app's own route.
 */
export function openHref(kind: ShellKind, target: OpenTarget = {}): string {
  const session = "session" in target && isCanonicalUuid(target.session) ? target.session : null;
  const start = "view" in target && target.view === "start";
  if (kind === "desktop") return session ? `/desktop/open?session=${session}` : start ? "/desktop/open?view=start" : "/desktop/open";
  return session ? `/#/sessions/${session}` : start ? "/#/start" : "/";
}

/** Quit exists only in the desktop app: a browser tab has no app to quit. */
export function quitHref(kind: ShellKind): string | null {
  return kind === "desktop" ? "/desktop/quit" : null;
}
