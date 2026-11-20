// The menu bar popover's view model: what the /menubar page lists, computed from the same store the
// main window uses. Pure functions, no React. The popover asks the desktop shell for things by
// navigating to the exact paths below (see apps/desktop/src/tray_logic.rs); in a plain browser
// the same buttons go to the app's own routes.
import type { Billing, LaunchAccount, MoneyDoc, PermOption, SessionStatus } from "../api/types";
import { BILLING_LABEL, folderOf, isEnded, minutesBetween, modelOf, pct, resetDate, rowTitle, tildePath, usd } from "../format";
import { liveOf, turnTokensPerSec, type SessionState } from "./events";
import { inboxOf, type Req } from "./inbox";
import type { SessionRow } from "./store";
import { weeklyFor, windowsFor } from "./weekly";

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
  /** The agent offers "always allow": the Always button and its shortcut exist only then. */
  always: boolean;
  reject: { option: PermOption; label: string } | null;
  /** The session's folder, `~/Projects/x`; null when the server did not say. */
  folder: string | null;
  /** When the agent raised it, in ms since the epoch (the session's start plus the event time). */
  raisedMs: number | null;
  /** The sentence's verb ("run") and object ("npm test"): see `askParts`. */
  verb: string;
  what: string;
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
  /** Tokens used and the window size, for "214k of 1M"; null when the server reports no context. */
  ctxUsed: number | null;
  ctxSize: number | null;
  billing: Billing;
  /** The session's folder, `~/Projects/x`; null when the server did not say. */
  folder: string | null;
  /** When it started, in ms since the epoch (NaN-free: 0 is never used, a bad time is null). */
  startMs: number | null;
  /** The session is streaming (its tokens per second can be read from the log). */
  streaming: boolean;
}

/** An ended session, for the quiet state. */
export interface MbRecent {
  id: string;
  agent: string;
  agentId: string;
  model: string;
  folder: string | null;
  /** ISO time it ended, else null. */
  endedAt: string | null;
  /** Minutes it ran, null when it has no end time. */
  ranMin: number | null;
  /** "$0.80" for a charged session, "Plan" for a plan one, null when the server gave no cost. */
  cost: string | null;
  failed: boolean;
}

/** A folder a session ran in, newest first, that a new session can start in. */
export interface MbFolder {
  cwd: string;
  /** The last folder name: "aura-ai". */
  name: string;
  /** The full path with the home folder as `~`. */
  path: string;
}

export interface MbModel {
  requests: MbRequest[];
  live: MbLive[];
  recent: MbRecent[];
  folders: MbFolder[];
  quit: string;
}

/** How many recent sessions and folders the quiet state lists (the keys ⌘1 to ⌘3 start in the folders). */
export const RECENT_SESSIONS = 3;
export const RECENT_FOLDERS = 3;

const startMsOf = (iso: string): number | null => {
  const t = Date.parse(iso);
  return Number.isFinite(t) ? t : null;
};

// ---- the request as a sentence ------------------------------------------------------------------

const has = (t: string, words: readonly string[]) => words.some((w) => t.includes(w));

/** One line of at most 140 characters: whitespace runs become one space. */
export function oneLine(text: string, max = 140): string {
  const flat = text.split(/\s+/).filter(Boolean).join(" ");
  const chars = [...flat];
  return chars.length <= max ? flat : `${chars.slice(0, max - 1).join("")}\u2026`;
}

/**
 * What an agent asks for, as a verb and an object: `bash` + `npm test` is "run" + "npm test". The tool name is the
 * agent's own text, so the verb is read from known words in it; an unknown tool reads "use <tool>". The desktop
 * notification says the same thing (`apps/desktop/src/notify_logic.rs`, `wants`).
 */
export function askParts(tool: string, title: string): { verb: string; what: string } {
  const t = tool.toLowerCase();
  const what = oneLine(title);
  const verb = has(t, ["bash", "shell", "run", "exec", "command", "terminal"]) ? "run"
    : has(t, ["edit", "write", "patch", "apply", "create", "delete"]) ? "edit"
    : has(t, ["read", "view", "open"]) ? "read"
    : has(t, ["fetch", "web", "http", "url"]) ? "fetch"
    : has(t, ["search", "grep", "glob", "find"]) ? "search"
    : "";
  if (verb) return { verb, what };
  const name = oneLine(tool);
  return { verb: name ? `use ${name}` : "do something", what };
}

const STATE_WORD: Partial<Record<SessionStatus, string>> = { starting: "Starting", streaming: "Streaming", waiting: "Needs you", idle: "Idle" };

/** "Quit" with nothing live, else "Quit (stops 2 sessions)": quitting ends every live session. */
export function quitLabel(live: number): string {
  return live > 0 ? `Quit (stops ${live} session${live === 1 ? "" : "s"})` : "Quit";
}

/** The money line under the header: charged today, split by who charged it. null when nothing was charged. */
export function spendBreakdown(money: Pick<MoneyDoc, "charged"> | null | undefined, display: (agent: string) => string, max = 3): { total: string; parts: { name: string; amount: string }[] } | null {
  const c = money?.charged;
  if (!c || !(c.total_usd > 0)) return null;
  const parts = Object.entries(c.by_agent ?? {})
    .filter(([, v]) => v > 0)
    .sort((a, b) => b[1] - a[1])
    .slice(0, max)
    .map(([a, v]) => ({ name: display(a), amount: usd(v) }));
  return { total: usd(c.total_usd), parts };
}

/**
 * `inbox` is the open requests when the caller already has them (the popover selects them, so a streamed chunk that
 * opens no request does not rebuild the model); without it they are read from `logs`. `home` is the user's home
 * folder, so folders read `~/Projects/x`.
 */
export function menubarModel(sessions: SessionRow[], logs: Record<string, SessionState>, display: (agent: string) => string, inbox?: Req[], home?: string | null): MbModel {
  const byId = new Map(sessions.map((s) => [s.id, s]));
  const folderFor = (s: SessionRow): string | null => (s.cwd ? tildePath(s.cwd, home) : null);
  const requests = (inbox ?? inboxOf(sessions, logs)).flatMap((r): MbRequest[] => {
    const s = byId.get(r.session);
    if (!s) return [];
    const opts = r.perm.options;
    const reject = opts.includes("reject_once")
      ? { option: "reject_once" as const, label: "Reject" }
      : opts.includes("reject_always")
        ? { option: "reject_always" as const, label: "Never allow" }
        : null;
    const start = startMsOf(s.started_at);
    const { verb, what } = askParts(r.perm.tool, r.perm.title);
    return [{
      key: `${r.session}:${r.perm.id}`, session: r.session, request: r.perm.id, t: r.perm.t, agent: display(s.agent), agentId: s.agent, title: rowTitle(s),
      tool: r.perm.tool, target: r.perm.title, allowOnce: opts.includes("allow_once"), always: opts.includes("allow_always"), reject,
      folder: folderFor(s), raisedMs: start == null ? null : start + r.perm.t, verb, what,
    }];
  });
  const live = sessions
    .filter((s) => !isEnded(s))
    .map((s): MbLive => ({
      id: s.id, agent: display(s.agent), agentId: s.agent, model: modelOf(s), title: rowTitle(s), state: STATE_WORD[s.status] ?? s.status, attn: s.status === "waiting" || s.needs_you,
      ctx: s.context ? pct(s.context.used, s.context.size) : null, ctxUsed: s.context?.used ?? null, ctxSize: s.context?.size ?? null, billing: s.billing,
      folder: folderFor(s), startMs: startMsOf(s.started_at), streaming: s.status === "streaming",
    }));
  const recent = sessions
    .filter(isEnded)
    .sort((a, b) => Date.parse(b.ended_at ?? b.started_at) - Date.parse(a.ended_at ?? a.started_at))
    .slice(0, RECENT_SESSIONS)
    .map((s): MbRecent => ({
      id: s.id, agent: display(s.agent), agentId: s.agent, model: modelOf(s), folder: folderFor(s), endedAt: s.ended_at ?? null,
      ranMin: minutesBetween(s.started_at, s.ended_at), cost: costWord(s), failed: s.status === "error",
    }));
  return { requests, live, recent, folders: recentFolders(sessions, home), quit: quitLabel(live.length) };
}

/** What an ended session cost, in a word: the charged amount when something was charged, else its billing ("Plan"); null with no cost. */
export function costWord(s: Pick<SessionRow, "billing" | "cost">): string | null {
  if (!s.cost) return null;
  if (s.cost.charged_usd > 0) return usd(s.cost.charged_usd);
  return BILLING_LABEL[s.billing] ?? null;
}

/** The folders sessions ran in, most recently started first, each once. Sessions with no folder are skipped. */
export function recentFolders(sessions: Pick<SessionRow, "cwd" | "started_at">[], home?: string | null, max = RECENT_FOLDERS): MbFolder[] {
  const seen = new Set<string>();
  const out: MbFolder[] = [];
  const newest = [...sessions].sort((a, b) => Date.parse(b.started_at) - Date.parse(a.started_at));
  for (const s of newest) {
    const cwd = s.cwd?.replace(/[\\/]+$/, "");
    if (!cwd || seen.has(cwd)) continue;
    seen.add(cwd);
    out.push({ cwd, name: folderOf(cwd) || cwd, path: tildePath(cwd, home) });
    if (out.length >= max) break;
  }
  return out;
}

/** "44 tok/s" (with "≈" while the count is an estimate) for the session's last turn; "" when there is no speed to show yet. */
export function tokRateText(log: SessionState | undefined): string {
  const turn = log?.turns[log.turns.length - 1];
  if (!log || !turn) return "";
  const rate = turnTokensPerSec(turn, log.lastT, log);
  return rate == null ? "" : `${liveOf(log, turn).estimated ? "\u2248" : ""}${Math.round(rate)} tok/s`;
}

// ---- the plan window under the header ----------------------------------------------------------

export interface PlanMeter {
  /** "Anthropic plan". */
  label: string;
  /** The all-models weekly use in percent; null when the account has no reading. */
  pct: number | null;
  stale: boolean;
  /** "resets Sun"; null when the reading has no reset time. */
  reset: string | null;
  /** Set when there is no reading for the account: "not reported for AuraLAB (Team)". */
  note: string | null;
}

const WEEKDAY = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTH = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** "resets in 3 h" within a day, "resets Sun" within the week, "resets Nov 30" beyond; "" for a time already past. */
export function resetWord(at: Date | null, now = Date.now()): string | null {
  if (!at) return null;
  const ms = at.getTime() - now;
  if (ms <= 0) return null;
  if (ms < 3_600_000) return `resets in ${Math.max(1, Math.round(ms / 60_000))} min`;
  if (ms < 86_400_000) return `resets in ${Math.round(ms / 3_600_000)} h`;
  if (ms < 7 * 86_400_000) return `resets ${WEEKDAY[at.getDay()]}`;
  return `resets ${MONTH[at.getMonth()]} ${at.getDate()}`;
}

/** The all-models weekly window (same test as `state/weekly.ts`): the server's id `week`, else a bare week name. */
const isWeek = (w: { window: string; window_id?: string }): boolean => (w.window_id ? w.window_id === "week" : /^(week(ly)?|7[\s-]?d(ay)?s?)$/i.test(w.window.trim()));

/**
 * The plan window the header meters: the all-models weekly use of the plan the current session's agent runs on, for the
 * account it launched with (never another provider's or another account's reading). null when that agent has no plan
 * window at all (a metered or local route): the popover then shows no meter.
 */
export function planMeter(money: Pick<MoneyDoc, "plan_windows"> | null | undefined, agent: string | null | undefined, launch?: LaunchAccount | null, now = Date.now()): PlanMeter | null {
  const wins = money?.plan_windows ?? [];
  const w = weeklyFor(wins, agent, launch);
  if (!w) return null;
  const label = `${w.provider} plan`;
  if (w.pct == null) return { label, pct: null, stale: false, reset: null, note: w.notReportedFor ? `not reported for ${w.notReportedFor}` : "not reported" };
  const win = windowsFor(wins, agent, launch).find(isWeek);
  return { label, pct: w.pct, stale: w.stale, reset: resetWord(resetDate(win?.resets_at), now), note: null };
}

// ---- where the buttons go ---------------------------------------------------------------------
export type ShellKind = "desktop" | "browser";

/** The desktop app marks its popover page with this flag (a fixed initialization script, not IPC). */
export function shellKind(w: { __auraShell?: unknown }): ShellKind {
  return w.__auraShell === "desktop" ? "desktop" : "browser";
}

export const isCanonicalUuid = (s: string): boolean => /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(s);

export type OpenTarget = { session: string } | { view: "start"; cwd?: string } | Record<string, never>;

/**
 * A folder the Start screen may be asked to show, decided exactly as the desktop shell's `is_start_folder`
 * (apps/desktop/src/tray_logic.rs) decides it: absolute, at most 1000 UTF-8 bytes, no control character (C0, DEL, C1) and
 * no U+FFFD, no `..` step. Both are tested on the same cases (apps/desktop/src/start_folder_cases.json).
 */
const START_FOLDER_MAX_BYTES = 1000;
const utf8 = new TextEncoder();
// eslint-disable-next-line no-control-regex
const HIDDEN_IN_FOLDER = /[\u0000-\u001f\u007f-\u009f\ufffd]/;
// a lone surrogate has no UTF-8 form (it would be sent as U+FFFD), and the shell never receives one
const LONE_SURROGATE = /[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/;
export const isStartFolder = (p: string): boolean =>
  p.startsWith("/") && utf8.encode(p).length <= START_FOLDER_MAX_BYTES && !HIDDEN_IN_FOLDER.test(p) && !LONE_SURROGATE.test(p) && !p.split("/").includes("..");

/** `encodeURIComponent`, plus the five characters it leaves alone, so the value holds only unreserved characters and `%XX`. */
const encodeStrict = (v: string): string => encodeURIComponent(v).replace(/[!'()*]/g, (c) => `%${c.charCodeAt(0).toString(16).toUpperCase()}`);

/**
 * Where "Open ..." goes. In the desktop app, one of the exact shell paths (the shell refuses any other shape;
 * an id that is not a canonical UUID falls back to plain "open"). In a browser, the app's own route.
 */
export function openHref(kind: ShellKind, target: OpenTarget = {}): string {
  const session = "session" in target && isCanonicalUuid(target.session) ? target.session : null;
  const start = "view" in target && target.view === "start";
  const cwd = start && "cwd" in target && target.cwd && isStartFolder(target.cwd) ? target.cwd : null;
  if (kind === "desktop") return session ? `/desktop/open?session=${session}` : cwd ? `/desktop/open?view=start&cwd=${encodeStrict(cwd)}` : start ? "/desktop/open?view=start" : "/desktop/open";
  return session ? `/#/sessions/${session}` : cwd ? `/#/start?cwd=${encodeStrict(cwd)}` : start ? "/#/start" : "/";
}

// ---- the keyboard ------------------------------------------------------------------------------

export interface PopKey { key: string; metaKey: boolean; ctrlKey: boolean; altKey: boolean; shiftKey: boolean }
export type PopIntent = { t: "allow" } | { t: "always" } | { t: "reject" } | { t: "new" } | { t: "open" } | { t: "folder"; n: number };

/**
 * What a key press does in the popover, or null to leave it alone: ⌘↩ allows the first request once, ⌘⌥↩ allows it
 * always, ⌘⌫ rejects it, ⌘T starts a session, ⌘O opens the app, ⌘1 to ⌘9 start one in that recent folder (n is
 * 1-based). The caller drops an intent that has nothing to act on (no such request, no such answer, no such folder).
 */
export function popoverKey(e: PopKey): PopIntent | null {
  if (!(e.metaKey || e.ctrlKey) || e.shiftKey) return null;
  if (e.key === "Enter") return e.altKey ? { t: "always" } : { t: "allow" };
  if (e.altKey) return null;
  if (e.key === "Backspace") return { t: "reject" };
  const k = e.key.toLowerCase();
  if (k === "t") return { t: "new" };
  if (k === "o") return { t: "open" };
  return /^[1-9]$/.test(e.key) ? { t: "folder", n: Number(e.key) } : null;
}

/** Quit exists only in the desktop app: a browser tab has no app to quit. */
export function quitHref(kind: ShellKind): string | null {
  return kind === "desktop" ? "/desktop/quit" : null;
}
