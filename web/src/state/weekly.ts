import type { LaunchAccount } from "../api/types";
import { usd } from "../format";
import { chargedToday } from "./charged";

export interface PlanWin {
  provider: string; provider_label?: string; window: string; window_id?: string; label?: string;
  used_pct: number; age_s?: number | null; stale?: boolean;
  /** The account the reading was taken for. */
  account?: { key: string; label: string } | null;
}
export const STALE_AFTER_S = 15 * 60;

const PROVIDER_ID: Record<string, string> = {
  claude: "anthropic", dsh: "anthropic", codex: "openai", grok: "xai", kimi: "moonshot", copilot: "github", qwen: "alibaba",
  agy: "google", muse: "meta",
};
const norm = (s: string | undefined) => (s ?? "").trim().toLowerCase();

/** Providers whose plan windows are read per account (the server does the same). */
const ACCOUNT_AWARE = new Set(["anthropic", "openai"]);

/**
 * Windows that belong to a provider, matched by its id ("anthropic") or its label ("Anthropic").
 * `launch` is the account a launch of this agent would use: `undefined` means it is not known yet (no filter);
 * otherwise, for a provider whose windows are per account, only readings taken for that account count. A reading
 * of another account, or of none, is never this launch's plan use.
 */
export function windowsFor<T extends PlanWin>(wins: T[], agent: string | null | undefined, launch?: LaunchAccount | null): T[] {
  const id = agent ? PROVIDER_ID[agent] : undefined;
  if (!id) return [];
  const mine = wins.filter((w) => norm(w.provider) === id || norm(w.provider_label) === id);
  if (launch === undefined || !ACCOUNT_AWARE.has(id)) return mine;
  const key = launch?.account?.key ?? null;
  return key == null ? [] : mine.filter((w) => w.account?.key === key);
}

/**
 * The plan windows a SESSION's Money panel shows: the readings of the account the session launched
 * with. A session whose account is not known (null/undefined) shows no per-account percentage at all,
 * never the figures of whoever else is signed in.
 */
export function sessionWindows<T extends PlanWin>(wins: T[], agent: string | null | undefined, account: LaunchAccount | null | undefined): T[] {
  return windowsFor(wins, agent, account ?? null);
}

/** The all-models weekly window: the server's id `week`, else a bare "week"/"weekly"/"7 day" name with no model scope. */
const isAllModelsWeek = (w: PlanWin): boolean => (w.window_id ? w.window_id === "week" : /^(week(ly)?|7[\s-]?d(ay)?s?)$/i.test(w.window.trim()));

export interface Weekly {
  /** The all-models weekly use of the launch account's plan; null when that account has no reading. */
  pct: number | null;
  stale: boolean;
  provider: string;
  /** Who the figure is for (`AuraLAB (Team)`). */
  account: string | null;
  /** Set when the account has no reading: "not reported for <account>". */
  notReportedFor: string | null;
}

/**
 * The weekly figure for the top bar: the provider plan's unscoped weekly window for the account a launch of this agent
 * would use, never a scoped one, never another provider's and never another account's. Null when the agent has no plan
 * windows at all. `stale` once its reading is older than 15 minutes.
 */
export function weeklyFor<T extends PlanWin>(wins: T[], agent: string | null | undefined, launch?: LaunchAccount | null): Weekly | null {
  const id = agent ? PROVIDER_ID[agent] : undefined;
  if (!id) return null;
  const w = windowsFor(wins, agent, launch).find(isAllModelsWeek);
  if (w) return { pct: w.used_pct, stale: w.stale === true || (w.age_s != null && w.age_s > STALE_AFTER_S), provider: w.provider_label ?? w.provider, account: w.account?.label ?? launch?.label ?? null, notReportedFor: null };
  // an account is known but nothing was read for it: say so, with another account's figure never standing in
  if (launch && ACCOUNT_AWARE.has(id) && windowsFor(wins, agent).length > 0) {
    return { pct: null, stale: false, provider: launch.provider_label, account: launch.label, notReportedFor: launch.label };
  }
  return null;
}

/** The top bar's "$X today · week N%": today's charged amount and the weekly figure of `agent`'s provider plan. */
export function cashOf(money: { charged: { total_usd: number; incomplete?: boolean; incomplete_note?: string | null }; plan_windows?: PlanWin[] } | null | undefined, agent: string | null | undefined, launch?: LaunchAccount | null) {
  const t = money ? chargedToday(money) : { text: usd(undefined), note: null };
  return { today: t.text, todayNote: t.note, week: weeklyFor(money?.plan_windows ?? [], agent, launch) };
}

const isFiveHour = (w: PlanWin): boolean => (w.window_id ? w.window_id === "five_hour" : /^5-hour$/i.test(w.window.trim()));

/** The unscoped 5-hour and weekly figures of a provider's plan, in that order, each only when a reading exists. */
export function planFigures<T extends PlanWin>(wins: T[], agent: string | null | undefined, launch?: LaunchAccount | null): { label: string; pct: number }[] {
  const mine = windowsFor(wins, agent, launch);
  const out: { label: string; pct: number }[] = [];
  const five = mine.find(isFiveHour);
  if (five) out.push({ label: "5 hours", pct: five.used_pct });
  const week = mine.find(isAllModelsWeek);
  if (week) out.push({ label: "week", pct: week.used_pct });
  return out;
}
