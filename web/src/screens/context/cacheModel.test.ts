import { describe, expect, it } from "vitest";
import type { CacheEventKind, CacheTimelineEvent, PriceInfo } from "../../api/types";
import { callParts, costText, countText, eventBadgeMeta, pricesText, ttlText } from "./cacheModel";

const ev = (over: Partial<CacheTimelineEvent>): CacheTimelineEvent => ({
  seq: 0, turn: 1, ts_ms: null, kind: "cache_hit", label: "Cache Hit", detail: "", total_tokens: 9_205,
  cache_read: 9_000, cache_write: 200, cache_write_1h: null, uncached_input: 5, hit_ratio: 0.9777, delta_cached: 9_000,
  ttl_seconds: null, version: null, shifted_layers: [], write_cost_usd: 0.000025, cost_estimated: true, ...over,
});

describe("the cache inspector shows what was reported, and nothing it was not", () => {
  it("shows the fixture call's own 9,000 read, 200 written and 5 uncached", () => {
    expect(callParts(ev({}))).toEqual({ read: "9,000", write: "200", uncached: "5", writeTtl: null });
  });

  it("says not reported for a count the agent did not report, never 0", () => {
    const codex = callParts(ev({ cache_read: 168_960, cache_write: null, uncached_input: null }));
    expect(codex).toEqual({ read: "168,960", write: "not reported", uncached: "not reported", writeTtl: null });
    expect(countText(0)).toBe("0");
    expect(countText(undefined)).toBe("not reported");
  });

  it("names the lifetime of the writes when the split is reported", () => {
    expect(callParts(ev({ cache_write: 36_939, cache_write_1h: 36_939 })).writeTtl).toBe("all for 1 hour");
    expect(callParts(ev({ cache_write: 200, cache_write_1h: 0 })).writeTtl).toBe("all for 5 minutes");
    expect(callParts(ev({ cache_write: 248, cache_write_1h: 100 })).writeTtl).toBe("100 of them for 1 hour");
    expect(ttlText(3600)).toBe("1h TTL");
    expect(ttlText(300)).toBe("5m TTL");
    expect(ttlText(null)).toBe("TTL not reported");
  });

  it("marks estimates and unknown costs", () => {
    const fmt = (n: number) => `$${n.toFixed(4)}`;
    expect(costText(0.000025, true, fmt)).toBe("≈$0.0000");
    expect(costText(0.0442, false, fmt)).toBe("$0.0442");
    expect(costText(-0.0442, false, fmt)).toBe("-$0.0442");
    expect(costText(null, false, fmt)).toBe("not known");
  });

  it("says which prices were used, or why there are none", () => {
    const p: PriceInfo = {
      model: "claude-sonnet-5", priced_as: "claude-sonnet-5", provider: "anthropic", input_per_mtok: 2,
      cache_read_per_mtok: 0.2, write_short_per_mtok: 2.5, write_long_per_mtok: 4, short_ttl_seconds: 300,
      long_ttl_seconds: 3600, sources: [], accessed: "2026-11-29", note: null,
    };
    expect(pricesText(p)).toBe("claude-sonnet-5 · input $2 · read $0.2 · write $2.5 (5m) · $4 (1h) per MTok");
    // Google and xAI: one write price (the input rate) and no lifetimes
    const g: PriceInfo = { ...p, priced_as: "gemini-4-neon", provider: "google", input_per_mtok: 3, cache_read_per_mtok: 0.15,
      write_short_per_mtok: 3, write_long_per_mtok: 3, short_ttl_seconds: null, long_ttl_seconds: null };
    expect(pricesText(g)).toBe("gemini-4-neon · input $3 · read $0.15 · write $3 per MTok");
    const none: PriceInfo = { ...p, priced_as: null, input_per_mtok: null, note: "glm-5.2 is not in muster's price table" };
    expect(pricesText(none)).toBe("glm-5.2 is not in muster's price table");
  });

  it("has a badge for every kind the server sends", () => {
    const kinds: CacheEventKind[] = ["cache_hit", "cache_warm", "prefix_bust", "ttl_expired", "mcp_toggle", "prompt_patch", "compaction_trim", "unreported"];
    for (const k of kinds) expect(eventBadgeMeta(k).label.length).toBeGreaterThan(0);
    expect(eventBadgeMeta("unreported")).toEqual({ label: "Not reported", tone: "muted" });
  });
});
