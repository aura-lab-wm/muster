import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { CacheTimelineEvent } from "../../api/types";
import { CallComposition, layerHeading, rootCauseNote, simulatorMessage } from "./CacheLab";

// The server's event for the first call of web/e2e/tokens-agent.py (crates/muster-server/tests/call_cache.rs checks the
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

describe("an edit horizon says what the measured counts show, never a bust it did not see", () => {
  // the real call: claude.ai Figma switched off (its tools deferred), then 87,483 of 88,128 read and 643 written
  const edit: CacheTimelineEvent = {
    ...fixtureCall, seq: 15, turn: 3, kind: "mcp_toggle", label: "MCP Toggle (v2)", detail: "-1 MCP · prefix kept (87483 of 88128 read)",
    total_tokens: 88_128, cache_read: 87_483, cache_write: 643, uncached_input: 2, version: 2, shifted_layers: ["mcp_tools"], prefix_kept: true,
  };
  it("kept: the change did not reach the cached prefix", () => {
    expect(rootCauseNote(edit)).toBe(
      "The context changed here (a new version), and this call still read 87,483 of 88,128 tokens from the cache: the change did not reach the cached prefix.",
    );
    expect(layerHeading(edit)).toBe("Edited layers");
  });
  it("not kept: the prefix after the change was written again", () => {
    const busted = { ...edit, kind: "prompt_patch" as const, cache_read: 12_000, cache_write: 16_000, prefix_kept: false };
    expect(rootCauseNote(busted)).toBe(
      "The context changed here (a new version), and this call read fewer tokens from the cache than the previous call left there: the prefix after the change was written again at the model's write price.",
    );
    expect(layerHeading(busted)).toBe("Edited, then rewritten");
  });
  it("unknown: the counts were not reported", () => {
    const unknown = { ...edit, cache_read: null, prefix_kept: null };
    expect(rootCauseNote(unknown)).toBe(
      "The context changed here (a new version); the agent did not report the counts needed to tell its effect on the cache.",
    );
    expect(rootCauseNote({ ...edit, prefix_kept: undefined })).toBe(rootCauseNote(unknown));
  });
  it("a call that is no edit keeps its heading", () => {
    expect(layerHeading(fixtureCall)).toBe("Shifted prefix layers");
  });
});

describe("the simulator panel does not ask for a model the price table does not hold", () => {
  it("says not priced, with the table's note, before any error or wait", () => {
    expect(simulatorMessage({ noPrefix: false, notPriced: true, note: "no price row for glm-5.2", error: null })).toBe(
      "Not priced: the simulator needs the model's cache prices (no price row for glm-5.2).",
    );
    expect(simulatorMessage({ noPrefix: false, notPriced: false, note: null, error: "boom" })).toBe("Simulator unavailable: boom");
    expect(simulatorMessage({ noPrefix: true, notPriced: true, note: null, error: null })).toMatch(/^No prefix measured yet/);
  });
});
