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

export function shortPath(p: string, home?: string): string {
  return home && p.startsWith(home) ? `~${p.slice(home.length)}` : p;
}

export function agentDisplay(name: string, display?: string): string {
  return display && display.length ? display : titleCase(name);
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
