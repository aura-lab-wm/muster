import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { CacheTimelineEvent } from "../../api/types";
import { CallComposition } from "./CacheLab";

// The server's event for the first call of web/e2e/tokens-agent.py (crates/aura-server/tests/call_cache.rs checks the
// server gives exactly this): Claude reported 9,000 read, 200 written, 5 uncached.
const fixtureCall: CacheTimelineEvent = {
  seq: 0, turn: 1, ts_ms: 1_000, kind: "cache_hit", label: "Cache Hit", detail: "9000 cached / 9205 total (97.8% hit)",
  total_tokens: 9_205, cache_read: 9_000, cache_write: 200, cache_write_1h: null, uncached_input: 5, hit_ratio: 0.9777,
  delta_cached: 9_000, ttl_seconds: null, version: null, shifted_layers: [], write_cost_usd: 0.000025, cost_estimated: true,
};

const cells = (html: string) => [...html.matchAll(/<dt>([^<]+)<\/dt><dd[^>]*>([^<]+)<\/dd>/g)].map((m) => [m[1], m[2]]);

describe("the call inspector shows what the agent reported for the call", () => {
  it("shows the fixture call's 9,000 read, 200 written and 5 uncached", () => {
    const html = renderToStaticMarkup(<CallComposition ev={fixtureCall} />);
    expect(cells(html)).toEqual([
      ["Cached read", "9,000"],
      ["Written", "200"],
      ["Uncached", "5"],
    ]);
  });

  it("says not reported where the agent reported nothing (Codex's writes), never 0", () => {
    const codex = { ...fixtureCall, cache_read: 168_960, cache_write: null, uncached_input: null };
    expect(cells(renderToStaticMarkup(<CallComposition ev={codex} />))).toEqual([
      ["Cached read", "168,960"],
      ["Written", "not reported"],
      ["Uncached", "not reported"],
    ]);
  });
});
