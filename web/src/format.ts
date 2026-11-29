import type { Billing, Health, Route, SessionStatus, SessionSummary } from "./api/types";

export function tokens(n: number | null | undefined): string {
  if (n == null) return "–";
  if (n >= 1_000_000) return `${+(n / 1_000_000).toFixed(n % 1_000_000 === 0 ? 0 : 1)}M`;
  if (n >= 10_000) return `${Math.round(n / 1000)}k`;
  if (n >= 1000) return `${+(n / 1000).toFixed(1)}k`;
  return String(n);
}

export function usd(n: number | null | undefined, est = false): string {
  if (n == null) return "–";
  const s = n === 0 ? "$0" : n < 0.01 ? `$${n.toFixed(3)}` : `$${n.toFixed(2)}`;
  return est ? `~${s}` : s;
}

export function pct(used: number, size: number | null | undefined): number {
  if (!size) return 0;
  return Math.min(100, Math.max(0, (used / size) * 100));
}

export function seconds(ms: number): string {
  if (ms < 100) return "0.1 s";
  if (ms < 60_000) return `${(ms / 1000).toFixed(ms < 10_000 ? 1 : 0)} s`;
  return `${Math.floor(ms / 60_000)}:${String(Math.floor((ms % 60_000) / 1000)).padStart(2, "0")}`;
}

export function clock(ms: number): string {
  const d = new Date(ms);
  return [d.getHours(), d.getMinutes(), d.getSeconds()].map((x) => String(x).padStart(2, "0")).join(":");
}

export function minutesSince(iso: string, now = Date.now()): number {
  return Math.max(0, Math.round((now - Date.parse(iso)) / 60_000));
}

/** A span of minutes in words: 3 -> "3 min", 445 -> "7 h 25 min", 120 -> "2 h", 3000 -> "2 d 2 h". */
export function durationMin(min: number): string {
  const m = Math.max(0, Math.round(min));
  if (m < 1) return "<1 min";
  if (m < 60) return `${m} min`;
  if (m < 2880) {
    const h = Math.floor(m / 60), r = m % 60;
    return r ? `${h} h ${r} min` : `${h} h`;
  }
  const d = Math.floor(m / 1440), h = Math.round((m % 1440) / 60);
  return h ? `${d} d ${h} h` : `${d} d`;
}

/** Whole minutes from `a` to `b` (ISO strings); null when either is missing or unreadable. */
export function minutesBetween(a: string | null | undefined, b: string | null | undefined): number | null {
  if (!a || !b) return null;
  const x = Date.parse(a), y = Date.parse(b);
  return Number.isFinite(x) && Number.isFinite(y) ? Math.max(0, Math.round((y - x) / 60_000)) : null;
}

/** How long ago, from minutes: "just now", "12 min ago", "7 h ago", "3 d ago". */
export function agoMin(min: number): string {
  const m = Math.max(0, min);
  if (m < 1) return "just now";
  if (m < 90) return `${Math.round(m)} min ago`;
  if (m < 2880) return `${Math.round(m / 60)} h ago`;
  return `${Math.round(m / 1440)} d ago`;
}

/** The age of an ISO time ("7 h ago"); "" when the time is missing or unreadable. */
export function ageOf(iso: string | null | undefined, now = Date.now()): string {
  const t = iso ? Date.parse(iso) : NaN;
  return Number.isFinite(t) ? agoMin((now - t) / 60_000) : "";
}

export function ago(s: number): string {
  if (s < 90) return `${Math.round(s)} s ago`;
  if (s < 5400) return `${Math.round(s / 60)} min ago`;
  return `${Math.round(s / 3600)} h ago`;
}

export const pad2 = (n: number) => String(n).padStart(2, "0");

export const BILLING_LABEL: Record<Billing, string> = {
  plan: "Plan", metered: "Metered", gpu: "GPU server", local: "This Mac", free: "Free", unpriced: "Unpriced",
};

/** `local` reads "This Mac" on macOS and "This computer" elsewhere (from /bootstrap.platform). */
export function billingLabel(b: Billing, platform?: string): string {
  if (b === "local" && platform && platform !== "macos" && platform !== "darwin") return "This computer";
  return BILLING_LABEL[b];
}

export function price(r: Pick<Route, "price" | "plan_use" | "billing">): string {
  if (r.price) {
    const f = (x: number) => (x >= 10 ? x.toFixed(0) : x >= 1 ? +x.toFixed(2) : x.toFixed(2));
    return `$${f(r.price.in_per_m)} / $${f(r.price.out_per_m)} per 1M`;
  }
  if (r.plan_use) return r.plan_use;
  if (r.billing === "gpu" || r.billing === "local") return "$0 · never capped";
  if (r.billing === "free") return "$0";
  return "No price listed";
}

export function driverLabel(d: string): string {
  if (d.startsWith("claude")) return "Stream driver";
  if (d.startsWith("codex")) return "App server";
  if (d === "acp") return "ACP";
  return d;
}

export const HEALTH_LABEL: Record<Health, string> = { ok: "Answering", cold: "Cold, loads on first message", down: "Not answering" };

export const STATUS_WORD: Record<SessionStatus, string> = {
  starting: "starting", streaming: "streaming", waiting: "waiting", idle: "idle", done: "done", error: "error", exited: "exited",
};

export const ENDED: ReadonlySet<SessionStatus> = new Set(["done", "error", "exited"]);
/** Live sessions: every one not ended (streaming, waiting or idle). */
export const liveCount = (rows: Pick<SessionSummary, "status">[]): number => rows.filter((s) => !isEnded(s)).length;
export const isEnded = (s: Pick<SessionSummary, "status">): boolean => ENDED.has(s.status);

export function sessionRight(s: SessionSummary): string {
  if (s.status === "waiting") return "waiting";
  if (s.status === "done" || s.status === "error" || s.status === "exited") return s.status;
  const c = s.cost;
  if (!c) return STATUS_WORD[s.status];
  return s.billing === "metered" ? usd(c.charged_usd) : usd(c.est_usd, true);
}

/** Plain agent name for display: "claude" -> "Claude Code" is only used where the agents list is unknown. */
export function titleCase(s: string): string {
  return s.slice(0, 1).toUpperCase() + s.slice(1);
}

/** `/bootstrap.home` is muster's state folder (`~/.muster`); the user's home is its parent. */
export function userHome(musterHome?: string | null): string | undefined {
  if (!musterHome) return undefined;
  return musterHome.replace(/[\\/]\.muster[\\/]?$/, "") || undefined;
}

/** `/Users/me/Projects/x` -> `~/Projects/x`. Only a whole path segment counts as the home folder. */
export function tildePath(p: string, home?: string | null): string {
  if (!home) return p;
  const h = home.replace(/[\\/]+$/, "");
  if (p === h) return "~";
  return p.startsWith(h + "/") || p.startsWith(h + "\\") ? `~${p.slice(h.length)}` : p;
}

/** `~/x` -> `/Users/me/x`; anything else is returned as typed. */
export function expandTilde(p: string, home?: string | null): string {
  if (!home) return p;
  if (p === "~") return home;
  return p.startsWith("~/") ? home.replace(/[\\/]+$/, "") + p.slice(1) : p;
}

/** Cut the middle of a long path so the last folders (the ones that matter) stay: `~/Pro…/muster`. */
export function middleEllipsis(s: string, max: number): string {
  if (s.length <= max || max < 8) return s;
  const keep = max - 1;
  const tail = Math.ceil(keep * 0.62);
  return `${s.slice(0, keep - tail)}…${s.slice(s.length - tail)}`;
}

/** The chrome's folder line: `~/Projects/muster · main`, shortened to fit. */
export function folderLine(cwd: string, home?: string | null, branch?: string | null, max = 56): string {
  const b = branch ? ` · ${branch}` : "";
  return middleEllipsis(tildePath(cwd, home), Math.max(16, max - b.length)) + b;
}

export function shortPath(p: string, home?: string): string {
  return tildePath(p, home);
}

/** Where a route runs, as a heading: `Anthropic plan` -> `Anthropic`; gateway rows keep their name. */
export function whereName(r: Pick<Route, "where" | "group">): string {
  const w = r.where || r.group || "Other";
  return w.endsWith(" plan") ? w.slice(0, -5) : w;
}

/** `Nov 19, 9:00` in the viewer's zone. */
export function resetText(epoch: number | null | undefined): string {
  if (epoch == null) return "";
  const d = new Date(epoch * 1000);
  return `${d.toLocaleString("en-US", { month: "short", day: "numeric" })}, ${d.getHours()}:${pad2(d.getMinutes())}`;
}

/** The second line of a route row: the limit when one is reached, else why it is down, else where it runs. */
export function routeNote(r: Route): string {
  if (r.limit) {
    const w = r.limit.window.toLowerCase().startsWith("5") ? "5-hour" : "weekly";
    return `${w} limit reached${r.limit.resets_at ? ` · resets ${resetText(r.limit.resets_at)}` : ""}`;
  }
  return r.disabled ?? (r.health !== "ok" && r.note ? r.note : r.where_note ?? r.where);
}

/** `Claude Code {version}, as shipped` -> `Claude Code 2.1.325, as shipped`. */
export function buildText(description: string | undefined, version: string | null | undefined): string {
  return (description ?? "").replace("{version}", version ?? "").replace(/\s+,/g, ",").replace(/\s{2,}/g, " ").trim();
}

/** The agents' product names, for when the agents list could not be read: a screen then still says "Antigravity",
 *  not the raw id "agy". */
const KNOWN_AGENTS: Record<string, string> = {
  claude: "Claude Code", codex: "Codex", grok: "Grok", agy: "Antigravity", qwen: "Qwen Code", kimi: "Kimi Code", dsh: "DSH", copilot: "Copilot", muse: "Muse",
};

export function agentDisplay(name: string, display?: string | null): string {
  return display && display.length ? display : KNOWN_AGENTS[name] ?? titleCase(name);
}

/** An agent's display name from the agents list, else its product name: never the raw id. */
export function displayOf(agents: { name: string; display?: string | null }[], id: string): string {
  return agentDisplay(id, agents.find((a) => a.name === id)?.display);
}

export function modelName(label: string, model?: string): string {
  return model ?? label;
}

/** A reset time from the server: epoch seconds (a number), or an ISO string. */
export function resetDate(r: string | number | null | undefined): Date | null {
  if (r == null) return null;
  const d = new Date(typeof r === "number" && r < 1e12 ? r * 1000 : r);
  return Number.isNaN(d.getTime()) ? null : d;
}

/** The header line of a session: `ENDED 7 H AGO · 1 TURN · RAN 3 MIN` for an ended one, else its state. */
export function sessionHeadline(
  s: Pick<SessionSummary, "status" | "started_at"> & { ended_at?: string | null },
  turns: number,
  now = Date.now(),
): string {
  const n = `${turns} turn${turns === 1 ? "" : "s"}`;
  const ran = minutesBetween(s.started_at, s.ended_at);
  if (isEnded(s)) {
    const age = ageOf(s.ended_at, now);
    const head = s.status === "error" ? "Ended with an error" : "Ended";
    return [age ? `${head} ${age}` : head, n, ran != null ? `Ran ${durationMin(ran)}` : null].filter(Boolean).join(" · ");
  }
  const up = minutesBetween(s.started_at, new Date(now).toISOString());
  const state = s.status === "streaming" ? "Streaming" : s.status === "waiting" ? "Needs you" : s.status === "idle" ? "Idle" : "Starting";
  if (s.status === "waiting") return `${state} · turn ${pad2(turns)}`;
  return [state, `turn ${pad2(turns)}`, up != null ? durationMin(up) : null].filter(Boolean).join(" · ");
}

/** The Start screen link that opens a new session like this one (the contract with improve/names). */
export function startAgainHref(s: { agent: string; build: string; route: string; cwd?: string | null }): string {
  const q = [`agent=${encodeURIComponent(s.agent)}`, `build=${encodeURIComponent(s.build)}`];
  if (s.route && s.route !== "default") q.push(`route=${encodeURIComponent(s.route)}`);
  if (s.cwd) q.push(`cwd=${encodeURIComponent(s.cwd)}`);
  return `#/start?${q.join("&")}`;
}

/** The last folder name of a path. */
export function folderOf(cwd: string | undefined): string {
  const parts = (cwd ?? "").split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? "";
}

/** One line that tells two sessions on the same route apart: the first prompt, else the folder. */
export function rowTitle(s: { title?: string | null; cwd?: string }): string {
  if (s.title) return s.title;
  const f = folderOf(s.cwd);
  return f ? `No prompt recorded · in ${f}` : "No prompt recorded";
}

/** "Opus 5.5" from the session label ("Claude Code · Opus 5.5 · Anthropic plan"), else the route id. */
export function modelOf(s: { label: string; route: string }): string {
  const parts = s.label.split("·").map((x) => x.trim());
  return parts.length >= 2 ? parts[1] : s.route.replace(/^claude-/, "");
}

/** "1 build", "5 builds": the count with its noun, singular for one. */
export function counted(n: number, noun: string): string {
  return `${n} ${noun}${n === 1 ? "" : "s"}`;
}

/** A session's state in words, for lists and the palette; never the raw status id ("done", "exited"). */
export function stateText(s: SessionStatus): string {
  switch (s) {
    case "done": case "exited": return "Ended";
    case "error": return "Ended with an error";
    case "waiting": return "Needs you";
    case "streaming": return "Streaming";
    case "idle": return "Idle";
    case "starting": return "Starting";
  }
  return s;
}

/** The board's caption: how many routes the filters show, out of all of them, and across how many agents. */
export function routesNote(shown: number, total: number, agents: number): string {
  const of = shown === total ? "" : ` of ${total}`;
  return `${shown}${of} ${total === 1 ? "route" : "routes"} across ${counted(agents, "agent")}, grouped by where ${shown === 1 ? "it runs" : "they run"}.`;
}

/** The context size beside a model's name, or null when there is none or the name already says it ("Opus 5.5 · 1M"). */
export function sizeTag(model: string, size: number | null | undefined): string | null {
  if (!size) return null;
  const t = tokens(size);
  return new RegExp(`(^|[^0-9.])${t.replace(".", "\\.")}$`, "i").test(model.trim()) ? null : t;
}

/** An agent's message as drawn: without the blank lines it starts with or the whitespace it ends with (an empty gap
 *  on screen); the indentation of its first line and everything inside are kept. */
export function messageText(text: string): string {
  const head = text.replace(/^(?:[ \t]*\r?\n)+/, "");
  // The tail is found by scanning back from the end: `/\s+$/` retries from every whitespace run in the text, and this runs on
  // the whole of a streaming reply at each render.
  let end = head.length;
  while (end > 0 && WS.test(head[end - 1])) end--;
  return end === head.length ? head : head.slice(0, end);
}
const WS = /\s/;

/** A plan route's note under a header that already says "for <account>": the account is not repeated on every row
 *  ("not reported for Antonio (Ultra)" -> "Not reported"), so the note fits its column. Anything else is unchanged. */
export function planNote(text: string, account: string | null | undefined): string {
  if (!account) return text;
  const tail = ` for ${account}`;
  if (!text.endsWith(tail) || text.length === tail.length) return text;
  const t = text.slice(0, -tail.length).trim();
  return t.charAt(0).toUpperCase() + t.slice(1);
}

/** A session in the palette: agent, model and its first prompt, so four "Grok · grok-4.7" rows can be told apart. */
export function paletteLabel(agentName: string, s: { label: string; route: string; title?: string | null }): string {
  const model = s.label.split("·")[1]?.trim() ?? s.route;
  return `${agentName} · ${model}${s.title ? ` · ${s.title}` : ""}`;
}
