// What the Money screen derives from /money: types for the additive fields, and the chart maths.
import type { MoneyDoc } from "../api/types";

export interface Row { id: string; label: string; usd: number; note?: string | null }
export interface HistoryDay {
  day: string; charged_usd: number; by_billing: Record<string, number>; api_value_usd: number;
  /** The meter's ledger read does not reach this day from its start: the amount is a floor. */
  incomplete?: boolean;
}
export interface SourceDetail { name: string; gives?: string; kind?: string; used: boolean; why?: string; error?: string | null }
export interface WindowX {
  provider: string; provider_label?: string; window: string; label?: string; used_pct: number;
  resets_at: string | number | null; age_s: number | null; stale?: boolean;
  /** The account the reading was taken for. */
  account?: { key: string; label: string } | null;
}
export interface BalanceX { provider: string; label?: string; usd: number; cap_usd: number | null; age_s: number; stale?: boolean; error?: string | null }

/** `MoneyDoc` plus the fields this screen reads that older servers do not send. */
export type MoneyDocX = Omit<MoneyDoc, "plan_windows" | "balances"> & {
  charged: MoneyDoc["charged"] & {
    rows?: { agent: Row[]; provider: Row[]; billing: Row[] }; reconciled?: boolean;
    /** Part of the period is not in the meter's ledger read: the total is a floor. */
    incomplete?: boolean; incomplete_note?: string | null;
  };
  plan_windows: WindowX[];
  plan_windows_missing?: { provider: string; provider_label?: string; label: string; reason: string }[];
  balances: BalanceX[];
  balances_note?: string | null;
  history?: { days: HistoryDay[]; note?: string };
  source_details?: SourceDetail[];
};

/** Rows for a breakdown: the server's rows, or the legacy map with the ids as labels. */
export function rowsOf(d: MoneyDocX, key: "agent" | "provider" | "billing"): Row[] {
  const r = d.charged.rows?.[key];
  if (r) return r;
  const m = key === "agent" ? d.charged.by_agent : key === "provider" ? d.charged.by_provider : d.charged.by_billing;
  return Object.entries(m).map(([id, usd]) => ({ id, label: id, usd })).sort((a, b) => b.usd - a.usd);
}

/** Why the charged total is incomplete (the server's own words), or null when it is complete. */
export function incompleteOf(d: MoneyDocX): string | null {
  if (d.charged.incomplete !== true) return null;
  return d.charged.incomplete_note ?? "Incomplete: part of this period is not in the meter's ledger, so this total may be low.";
}

/** The top of a chart axis: 1, 2, 2.5, 5 or 10 times a power of ten above the largest value. */
export function niceMax(v: number): number {
  if (!(v > 0)) return 1;
  const p = 10 ** Math.floor(Math.log10(v));
  for (const m of [1, 2, 2.5, 5, 10]) if (m * p >= v) return m * p;
  return 10 * p;
}

export interface Bar { day: string; x: number; w: number; y: number; h: number; value: number; est: number; estY: number }

/** Bar geometry for the 7-day chart inside a plot of `w` x `h` (the same scale for charged and ~API value). */
export function barLayout(days: HistoryDay[], w: number, h: number): { bars: Bar[]; max: number } {
  const max = niceMax(Math.max(...days.map((d) => Math.max(d.charged_usd, d.api_value_usd)), 0));
  const slot = w / Math.max(days.length, 1);
  const bw = Math.min(64, slot * 0.5);
  return {
    max,
    bars: days.map((d, i) => {
      const bh = (d.charged_usd / max) * h;
      return { day: d.day, x: i * slot + (slot - bw) / 2, w: bw, y: h - bh, h: bh, value: d.charged_usd, est: d.api_value_usd, estY: h - (d.api_value_usd / max) * h };
    }),
  };
}

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/** `2026-11-14` -> `Nov 14` (and the weekday for the axis). Calendar arithmetic only, no time zone. */
export function shortDay(iso: string): { date: string; weekday: string } {
  const [y, m, d] = iso.split("-").map(Number);
  const wd = new Date(Date.UTC(y, m - 1, d)).getUTCDay();
  return { date: `${MONTHS[m - 1]} ${d}`, weekday: WEEKDAYS[wd] };
}

export const STALE_AFTER_S = 15 * 60;
export const isStale = (age: number | null | undefined, flag?: boolean) => flag ?? (age != null && age > STALE_AFTER_S);

/** Charged amounts to the cent for a chart tick or label (`$0`, `$1.50`, `$0.004`). */
export function money(n: number): string {
  return n === 0 ? "$0" : n < 0.01 ? `$${n.toFixed(3)}` : `$${n.toFixed(2)}`;
}
