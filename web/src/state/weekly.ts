import { usd } from "../format";

export interface PlanWin {
  provider: string; provider_label?: string; window: string; window_id?: string; label?: string;
  used_pct: number; age_s?: number | null; stale?: boolean;
}
export const STALE_AFTER_S = 15 * 60;

const PROVIDER_ID: Record<string, string> = {
  claude: "anthropic", dsh: "anthropic", codex: "openai", grok: "xai", kimi: "moonshot", copilot: "github", qwen: "alibaba",
  agy: "google", gemini: "google", muse: "meta",
};
const norm = (s: string | undefined) => (s ?? "").trim().toLowerCase();

/** Windows that belong to a provider, matched by its id ("anthropic") or its label ("Anthropic"). */
export function windowsFor<T extends PlanWin>(wins: T[], agent: string | null | undefined): T[] {
  const id = agent ? PROVIDER_ID[agent] : undefined;
  if (!id) return [];
  return wins.filter((w) => norm(w.provider) === id || norm(w.provider_label) === id);
}

/** The all-models weekly window: the server's id `week`, else a bare "week"/"weekly"/"7 day" name with no model scope. */
const isAllModelsWeek = (w: PlanWin): boolean => (w.window_id ? w.window_id === "week" : /^(week(ly)?|7[\s-]?d(ay)?s?)$/i.test(w.window.trim()));

/**
 * The weekly figure for the top bar: the provider plan's unscoped weekly window, never a scoped one and never
 * another provider's. Null when none applies. `stale` once its reading is older than 15 minutes.
 */
export function weeklyFor<T extends PlanWin>(wins: T[], agent: string | null | undefined): { pct: number; stale: boolean; provider: string } | null {
  const w = windowsFor(wins, agent).find(isAllModelsWeek);
  if (!w) return null;
  return { pct: w.used_pct, stale: w.stale === true || (w.age_s != null && w.age_s > STALE_AFTER_S), provider: w.provider_label ?? w.provider };
}

/** The top bar's "$X today · week N%": today's charged amount and the weekly figure of `agent`'s provider plan. */
export function cashOf(money: { charged: { total_usd: number }; plan_windows?: PlanWin[] } | null | undefined, agent: string | null | undefined) {
  return { today: usd(money?.charged.total_usd), week: weeklyFor(money?.plan_windows ?? [], agent) };
}

const isFiveHour = (w: PlanWin): boolean => (w.window_id ? w.window_id === "five_hour" : /^5-hour$/i.test(w.window.trim()));

/** The unscoped 5-hour and weekly figures of a provider's plan, in that order, each only when a reading exists. */
export function planFigures<T extends PlanWin>(wins: T[], agent: string | null | undefined): { label: string; pct: number }[] {
  const mine = windowsFor(wins, agent);
  const out: { label: string; pct: number }[] = [];
  const five = mine.find(isFiveHour);
  if (five) out.push({ label: "5 hours", pct: five.used_pct });
  const week = mine.find(isAllModelsWeek);
  if (week) out.push({ label: "week", pct: week.used_pct });
  return out;
}
