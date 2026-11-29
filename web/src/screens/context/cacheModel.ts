// Presentation helpers for the Cache Inspector (CacheLab). The analysis itself (the classification of every call,
// the prices, the simulator) is the server's alone: crates/muster-core/src/cache_analysis.rs and cache_prices.rs.
// The web view shows that document and never classifies, prices or simulates on its own, so the inspector and
// `muster cache inspect` cannot disagree, and a count the agent did not report is shown as "not reported", never as 0.
import type { CacheEventKind, CacheInspectorDoc, CacheTimelineEvent, PriceInfo } from "../../api/types";

export type CacheBadgeTone = "ok" | "warn" | "bad" | "accent" | "muted";
export interface CacheBadgeMeta {
  label: string;
  tone: CacheBadgeTone;
}

const EVENT_BADGE_META: Record<CacheEventKind, CacheBadgeMeta> = {
  cache_hit: { label: "Cache hit", tone: "ok" },
  cache_warm: { label: "Cache warm", tone: "muted" },
  prefix_bust: { label: "Prefix bust", tone: "bad" },
  ttl_expired: { label: "TTL expired", tone: "warn" },
  mcp_toggle: { label: "MCP toggle", tone: "accent" },
  prompt_patch: { label: "Prompt patch", tone: "accent" },
  compaction_trim: { label: "Compaction trim", tone: "warn" },
  unreported: { label: "Not reported", tone: "muted" },
};

/** Display label and semantic tone for every CacheEventKind variant. */
export function eventBadgeMeta(kind: CacheEventKind): CacheBadgeMeta {
  return EVENT_BADGE_META[kind] ?? { label: kind, tone: "muted" };
}

const num = (n: number): string => n.toLocaleString("en-US");

/** A count the agent reported, or "not reported" (an unreported count is never shown as 0). */
export function countText(n: number | null | undefined, fmt: (n: number) => string = num): string {
  return n == null ? "not reported" : fmt(n);
}

/** A cost as the server computed it: "≈" marks an estimate (an assumed cache lifetime), "not known" a cost that needs
 *  a count or a price that is unknown. */
export function costText(usd: number | null | undefined, estimated: boolean, fmt: (n: number) => string): string {
  if (usd == null || !Number.isFinite(usd)) return "not known";
  return `${estimated ? "≈" : ""}${usd < 0 ? "-" : ""}${fmt(Math.abs(usd))}`;
}

/** The cache's lifetime: "1h TTL", "5m TTL", or "TTL not reported". */
export function ttlText(seconds: number | null | undefined): string {
  if (seconds == null || !Number.isFinite(seconds) || seconds <= 0) return "TTL not reported";
  if (seconds % 3600 === 0) return `${seconds / 3600}h TTL`;
  if (seconds % 60 === 0) return `${seconds / 60}m TTL`;
  return `${seconds}s TTL`;
}

/** The three parts of one call's input, as the agent reported them for the call. */
export interface CallParts {
  read: string;
  write: string;
  uncached: string;
  /** "36,939 of them for 1 hour" when the 5-minute / 1-hour split is reported; null otherwise. */
  writeTtl: string | null;
}

export function callParts(ev: CacheTimelineEvent): CallParts {
  const h1 = ev.cache_write_1h;
  let writeTtl: string | null = null;
  if (h1 != null && ev.cache_write != null && ev.cache_write > 0) {
    writeTtl = h1 === ev.cache_write ? "all for 1 hour" : h1 === 0 ? "all for 5 minutes" : `${num(h1)} of them for 1 hour`;
  }
  return { read: countText(ev.cache_read), write: countText(ev.cache_write), uncached: countText(ev.uncached_input), writeTtl };
}

const perM = (v: number): string => `$${+v.toFixed(4)}`;

/** The prices the server used, in words, or why there are none. */
export function pricesText(p: PriceInfo): string {
  if (!p.priced_as || p.input_per_mtok == null) return p.note ?? "not priced";
  const ttl = (s: number | null) => (s == null ? "" : ` (${ttlText(s).replace(" TTL", "")})`);
  const parts = [
    `input ${perM(p.input_per_mtok)}`,
    p.cache_read_per_mtok != null ? `read ${perM(p.cache_read_per_mtok)}` : null,
    p.write_short_per_mtok != null ? `write ${perM(p.write_short_per_mtok)}${ttl(p.short_ttl_seconds)}` : null,
    // a provider with no write lifetimes (Google, xAI) has one write price, the input rate
    p.write_long_per_mtok != null && p.write_long_per_mtok !== p.write_short_per_mtok
      ? `${perM(p.write_long_per_mtok)}${ttl(p.long_ttl_seconds)}`
      : null,
  ].filter(Boolean);
  return `${p.priced_as} · ${parts.join(" · ")} per MTok`;
}

/** The cacheable prefix the server measured (deferred tools are no part of it). */
export function prefixTokensOf(doc: CacheInspectorDoc): number {
  return doc.summary.prefix_tokens;
}
