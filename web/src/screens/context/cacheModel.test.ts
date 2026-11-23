import { describe, expect, it } from "vitest";
import type {
  CacheEventKind,
  CacheInspectorDoc,
  ContextPoint,
  ContextSnapshot,
  ContextVersionMark,
  ContextView,
} from "../../api/types";
import {
  CACHE_TTL_SECONDS,
  DEFAULT_INPUT_PRICE_PER_M,
  deriveCacheDocFromView,
  eventBadgeMeta,
  inferInputPricePerM,
  prefixTokensOf,
  simulateCacheLocally,
} from "./cacheModel";

function makeSnapshot(overrides: Partial<ContextSnapshot> = {}): ContextSnapshot {
  return {
    turn: 5,
    source: "agent",
    model: "claude-sonnet-4",
    total: 32_000,
    max: 200_000,
    autocompact_threshold: 160_000,
    autocompact_enabled: true,
    categories: [
      { id: "system_prompt", name: "System prompt", tokens: 6_000, kind: "used" },
      { id: "system_tools", name: "System tools", tokens: 4_000, kind: "used" },
      { id: "mcp_tools", name: "MCP tools", tokens: 8_000, kind: "used" },
      { id: "memory_files", name: "Memory files", tokens: 2_000, kind: "used" },
      { id: "messages", name: "Messages", tokens: 12_000, kind: "used" },
      { id: "autocompact_buffer", name: "Autocompact buffer", tokens: 20_000, kind: "buffer" },
      { id: "free", name: "Free space", tokens: 148_000, kind: "free" },
    ],
    memory_files: [],
    mcp: { servers: [], tokens_loaded: 8_000, tokens_instructions: 0, tokens_deferred: 0 },
    agents: null,
    skills: null,
    slash_commands: null,
    messages: {
      tool_calls: 0,
      tool_results: 0,
      attachments: 0,
      assistant: 0,
      user: 0,
      other: 0,
      tools_by_type: [],
      attachments_by_type: [],
    },
    tool_calls: [],
    ...overrides,
  };
}

function makeView(
  series: ContextPoint[],
  versions: ContextVersionMark[] = [],
  latest: ContextSnapshot | null = makeSnapshot(),
): ContextView {
  return {
    session: "sess-1",
    agent: "claude",
    live: true,
    supported: true,
    origin: "agent",
    not_reported: [],
    reason: null,
    latest,
    series,
    versions,
  };
}

describe("deriveCacheDocFromView", () => {
  it("classifies warm, hit, prefix bust, TTL expiry (>300s), MCP toggle, prompt patch, and compaction trim", () => {
    const series: ContextPoint[] = [
      // 1. Initial cold warm
      { n: 1, turn: 1, t: 0, total: 20_000, cache_read: 0, trimmed: false },
      // 2. Normal cache hit (+15s)
      { n: 2, turn: 2, t: 15_000, total: 22_000, cache_read: 19_800, trimmed: false },
      // 3. Unexplained prefix bust within TTL (+30s): cache_read collapses from 19,800 -> 2,000
      { n: 3, turn: 3, t: 45_000, total: 24_000, cache_read: 2_000, trimmed: false },
      // 4. Recovered hit (+20s)
      { n: 4, turn: 4, t: 65_000, total: 26_000, cache_read: 23_500, trimmed: false },
      // 5. TTL expired (>300s idle gap: +360s)
      { n: 5, turn: 5, t: 425_000, total: 28_000, cache_read: 0, trimmed: false },
      // 6. MCP toggle edit horizon (v2 follows at_point: 5)
      { n: 6, turn: 6, t: 445_000, total: 22_000, cache_read: 10_000, trimmed: false },
      // 7. Prompt patch edit horizon (v3 follows at_point: 6)
      { n: 7, turn: 7, t: 465_000, total: 21_000, cache_read: 0, trimmed: false },
      // 8. Compaction trim
      { n: 8, turn: 8, t: 485_000, total: 12_000, cache_read: 8_000, trimmed: true },
    ];

    const versions: ContextVersionMark[] = [
      { n: 1, reason: "start", summary: "initial", applied_via: "launch", turn: 0, at_point: 0 },
      { n: 2, reason: "apply", summary: "−2 MCP", applied_via: "restart", turn: 5, at_point: 5 },
      { n: 3, reason: "apply", summary: "prompt replaced (4 lines)", applied_via: "restart", turn: 6, at_point: 6 },
    ];

    const doc = deriveCacheDocFromView("sess-1", "claude", "claude-sonnet-4", makeView(series, versions), 3.0);

    expect(doc.session_id).toBe("sess-1");
    expect(doc.agent).toBe("claude");
    expect(doc.model).toBe("claude-sonnet-4");
    expect(doc.events.map((e) => e.kind)).toEqual([
      "cache_warm",
      "cache_hit",
      "prefix_bust",
      "cache_hit",
      "ttl_expired",
      "mcp_toggle",
      "prompt_patch",
      "compaction_trim",
    ]);

    // Check version attribution and shifted layers
    expect(doc.events[5].version).toBe(2);
    expect(doc.events[5].shifted_layers).toContain("mcp_tools");
    expect(doc.events[6].version).toBe(3);
    expect(doc.events[6].shifted_layers).toContain("system_prompt");

    // Verify token accounting invariant on every event: cache_read + cache_write + uncached_input === total_tokens
    for (const ev of doc.events) {
      expect(ev.cache_read + ev.cache_write + ev.uncached_input).toBe(ev.total_tokens);
    }

    // Warm and hit have no bust cost; invalidating events record positive bust cost
    expect(doc.events[0].bust_cost_usd).toBeNull();
    expect(doc.events[1].bust_cost_usd).toBeNull();
    expect(doc.events[2].bust_cost_usd).toBeGreaterThan(0);
    expect(doc.events[4].bust_cost_usd).toBeGreaterThan(0);
    expect(doc.events[5].bust_cost_usd).toBeGreaterThan(0);
    expect(doc.events[6].bust_cost_usd).toBeGreaterThan(0);
    expect(doc.events[7].bust_cost_usd).toBeGreaterThan(0);

    // Check summary counts and totals
    expect(doc.summary.total_calls).toBe(8);
    expect(doc.summary.bust_count).toBe(1);
    expect(doc.summary.ttl_expiry_count).toBe(1);
    expect(doc.summary.edit_horizon_count).toBe(2);
    expect(doc.summary.ttl_seconds).toBe(CACHE_TTL_SECONDS);
    expect(doc.summary.total_cache_read).toBe(19_800 + 2_000 + 23_500 + 10_000 + 8_000);
    expect(doc.summary.estimated_saved_usd).toBeGreaterThan(0);
    expect(doc.summary.estimated_bust_cost_usd).toBeGreaterThan(0);

    // Breakpoints filter out buffer & free, keep used categories ordered with messages volatile
    expect(doc.breakpoints.map((b) => b.id)).toEqual([
      "system_prompt",
      "system_tools",
      "mcp_tools",
      "memory_files",
      "messages",
    ]);
    expect(doc.breakpoints.find((b) => b.id === "messages")?.status).toBe("volatile");
    expect(doc.breakpoints.find((b) => b.id === "mcp_tools")?.mutable).toBe(true);
    expect(doc.breakpoints.find((b) => b.id === "system_tools")?.mutable).toBe(false);
  });

  it("does not misclassify a large new tool output as a prefix bust when cache_read grows", () => {
    const series: ContextPoint[] = [
      { n: 1, turn: 1, t: 0, total: 20_000, cache_read: 0, trimmed: false },
      { n: 2, turn: 2, t: 10_000, total: 22_000, cache_read: 19_500, trimmed: false },
      // Huge 60k file read appended, but full prior prefix hit cache!
      { n: 3, turn: 3, t: 25_000, total: 82_000, cache_read: 21_500, trimmed: false },
    ];

    const doc = deriveCacheDocFromView("sess-2", "claude", null, makeView(series));
    expect(doc.events.map((e) => e.kind)).toEqual(["cache_warm", "cache_hit", "cache_hit"]);
    expect(doc.summary.bust_count).toBe(0);
  });

  it("cascades breakpoint invalidation from an MCP toggle while preserving upstream system layers", () => {
    const series: ContextPoint[] = [
      { n: 1, turn: 1, t: 0, total: 32_000, cache_read: 20_000, trimmed: false },
      { n: 2, turn: 2, t: 20_000, total: 28_000, cache_read: 10_000, trimmed: false },
    ];
    const versions: ContextVersionMark[] = [
      { n: 2, reason: "apply", summary: "−1 MCP", applied_via: "restart", turn: 1, at_point: 1 },
    ];

    const doc = deriveCacheDocFromView("sess-3", "claude", "claude-sonnet-4", makeView(series, versions));
    const statusById = Object.fromEntries(doc.breakpoints.map((b) => [b.id, b.status]));
    expect(statusById).toEqual({
      system_prompt: "cached",
      system_tools: "cached",
      mcp_tools: "invalidated",
      memory_files: "invalidated",
      messages: "volatile",
    });
  });

  it("handles empty series and missing snapshots safely", () => {
    const doc = deriveCacheDocFromView("sess-empty", "codex", null, makeView([], [], null));
    expect(doc.events).toEqual([]);
    expect(doc.breakpoints).toEqual([]);
    expect(doc.summary.total_calls).toBe(0);
    expect(doc.summary.avg_hit_ratio).toBe(0);
    expect(doc.summary.latest_hit_ratio).toBe(0);
    expect(prefixTokensOf(doc)).toBe(0);
  });
});

describe("prefixTokensOf", () => {
  it("sums non-turn breakpoint layers and excludes volatile message layers", () => {
    const doc = deriveCacheDocFromView(
      "sess-1",
      "claude",
      "claude-sonnet-4",
      makeView([{ n: 1, turn: 1, t: 0, total: 32_000, cache_read: 20_000, trimmed: false }]),
    );
    // 6,000 + 4,000 + 8,000 + 2,000 = 20,000 (excludes 12,000 messages)
    expect(prefixTokensOf(doc)).toBe(20_000);
  });

  it("includes Turn-1 static prefix layers even when marked volatile by the server", () => {
    const doc: CacheInspectorDoc = {
      session_id: "sess-turn1",
      agent: "claude",
      model: "claude-opus-4-6",
      summary: {
        total_calls: 1,
        avg_hit_ratio: 0,
        latest_hit_ratio: 0,
        total_cache_read: 0,
        total_cache_write: 32_000,
        bust_count: 0,
        ttl_expiry_count: 0,
        edit_horizon_count: 0,
        estimated_saved_usd: 0,
        estimated_bust_cost_usd: 0,
        ttl_seconds: CACHE_TTL_SECONDS,
      },
      breakpoints: [
        { id: "system_prompt", label: "System prompt", tokens: 6_000, share_pct: 18.8, mutable: true, status: "volatile", source: "measured" },
        { id: "system_tools", label: "System tools", tokens: 4_000, share_pct: 12.5, mutable: false, status: "volatile", source: "measured" },
        { id: "mcp_tools", label: "MCP tools", tokens: 8_000, share_pct: 25.0, mutable: true, status: "volatile", source: "measured" },
        { id: "messages", label: "Messages", tokens: 14_000, share_pct: 43.7, mutable: false, status: "volatile", source: "measured" },
      ],
      events: [
        {
          seq: 0,
          turn: 1,
          ts_ms: 0,
          kind: "cache_warm",
          label: "Cache Warm",
          detail: "Initial prefix warm",
          total_tokens: 32_000,
          cache_read: 0,
          cache_write: 32_000,
          uncached_input: 32_000,
          hit_ratio: 0,
          delta_cached: 0,
          version: null,
          shifted_layers: [],
          bust_cost_usd: null,
        },
      ],
    };
    // 6,000 + 4,000 + 8,000 = 18,000 (keeps Turn-1 static prefix layers, excludes messages)
    expect(prefixTokensOf(doc)).toBe(18_000);
  });

  it("falls back to total_tokens of the latest call when no prefix breakpoints exist", () => {
    const doc: CacheInspectorDoc = deriveCacheDocFromView(
      "sess-no-bp",
      "codex",
      null,
      makeView(
        [
          { n: 1, turn: 1, t: 0, total: 14_000, cache_read: 0, trimmed: false },
          { n: 2, turn: 2, t: 5_000, total: 18_500, cache_read: 13_000, trimmed: false },
        ],
        [],
        null,
      ),
    );
    expect(doc.breakpoints).toEqual([]);
    expect(prefixTokensOf(doc)).toBe(18_500);
  });

  it("marks cold-start and partial-hit non-cached static layers as uncached while keeping messages volatile", () => {
    const coldDoc = deriveCacheDocFromView(
      "sess-cold",
      "claude",
      "claude-sonnet-4",
      makeView([{ n: 1, turn: 1, t: 0, total: 32_000, cache_read: 0, trimmed: false }]),
    );
    const byIdCold = Object.fromEntries(coldDoc.breakpoints.map((b) => [b.id, b.status]));
    expect(byIdCold.system_prompt).toBe("uncached");
    expect(byIdCold.system_tools).toBe("uncached");
    expect(byIdCold.mcp_tools).toBe("uncached");
    expect(byIdCold.messages).toBe("volatile");

    const partialDoc = deriveCacheDocFromView(
      "sess-partial",
      "claude",
      "claude-sonnet-4",
      makeView([
        { n: 1, turn: 1, t: 0, total: 32_000, cache_read: 0, trimmed: false },
        { n: 2, turn: 2, t: 5_000, total: 32_000, cache_read: 10_000, trimmed: false },
      ]),
    );
    const byIdPartial = Object.fromEntries(partialDoc.breakpoints.map((b) => [b.id, b.status]));
    expect(byIdPartial.system_prompt).toBe("cached");
    expect(byIdPartial.system_tools).toBe("cached");
    expect(byIdPartial.mcp_tools).toBe("uncached");
    expect(byIdPartial.messages).toBe("volatile");
  });
});

describe("simulateCacheLocally", () => {
  it("computes exact 1-turn bust cost, steady-state savings, and break-even turn for trimming prefix", () => {
    // 100k -> 50k prefix at $3.00/M base input:
    //   baseline per turn (0.10x): 100k * $0.30/M = $0.030
    //   turn 1 write (1.25x):       50k * $3.75/M = $0.1875 -> 1-turn bust cost = $0.1575
    //   steady turn (0.10x):        50k * $0.30/M = $0.015  -> steady savings   = $0.015/turn
    //   payback turns after turn 1: ceil(0.1575 / 0.015) = ceil(10.5) = 11 -> break_even_turns = 12
    const sim = simulateCacheLocally(100_000, -50_000, 15, 3.0, "Disable heavy MCPs");

    expect(sim.label).toBe("Disable heavy MCPs");
    expect(sim.current_prefix_tokens).toBe(100_000);
    expect(sim.new_prefix_tokens).toBe(50_000);
    expect(sim.delta_prefix_tokens).toBe(-50_000);
    expect(sim.one_turn_bust_cost_usd).toBeCloseTo(0.1575, 6);
    expect(sim.per_turn_steady_savings_usd).toBeCloseTo(0.015, 6);
    expect(sim.break_even_turns).toBe(12);

    // Horizon = 15 turns: 1 bust turn (-$0.1575) + 14 steady turns (+14 * $0.015 = $0.21) = +$0.0525 net savings
    expect(sim.net_savings_over_horizon_usd).toBeCloseTo(0.0525, 6);
    expect(sim.turns).toHaveLength(15);

    // Turn 1 pays full cache_write, zero cache_read
    expect(sim.turns[0]).toMatchObject({
      turn: 1,
      cache_read: 0,
      cache_write: 50_000,
    });
    expect(sim.turns[0].cumulative_delta_usd).toBeCloseTo(0.1575, 6);

    // Turn 11 is still positive (not yet broken even); Turn 12 crosses <= 0
    expect(sim.turns[10].cumulative_delta_usd).toBeGreaterThan(0);
    expect(sim.turns[11].cumulative_delta_usd).toBeLessThanOrEqual(0);
    expect(sim.turns[11].cumulative_delta_usd).toBeCloseTo(-0.0075, 6);

    // Steady turns read from cache with zero write
    expect(sim.turns[1].cache_read).toBe(50_000);
    expect(sim.turns[1].cache_write).toBe(0);
  });

  it("handles exact integer break-even ratios without floating-point off-by-one drift", () => {
    // Choose current=100k, new=20k (delta=-80k):
    //   bust numerator = 1.25*20k - 0.10*100k = 25k - 10k = 15k
    //   steady savings = 0.10*(100k - 20k) = 8k -> 15/8 = 1.875 -> 1 + ceil(1.875) = 3
    // Choose current=100k, new=25k (delta=-75k):
    //   bust numerator = 1.25*25k - 0.10*100k = 31.25k - 10k = 21.25k
    //   steady savings = 0.10*75k = 7.5k -> 21.25/7.5 = 2.833... -> 4
    // Choose current=135k, new=15k (delta=-120k):
    //   bust numerator = 1.25*15k - 0.10*135k = 18.75k - 13.5k = 5.25k
    //   steady savings = 0.10*120k = 12k -> 0.4375 -> 2
    // Exact integer ratio: current=27_000, new=6_000 (delta=-21_000):
    //   bust = (1.25*6000 - 0.10*27000) = 7500 - 2700 = 4800
    //   steady = 0.10*21000 = 2100
    // Exact integer ratio = 3: (12.5*new - cur)/(cur - new) = 3 => 15.5*new = 4*cur => new=8_000, cur=31_000
    const sim = simulateCacheLocally(31_000, -23_000, 6, 3.0);
    expect(sim.break_even_turns).toBe(4);
    expect(sim.turns[2].cumulative_delta_usd).toBeGreaterThan(0);
    expect(sim.turns[3].cumulative_delta_usd).toBeCloseTo(0, 6);
  });

  it("returns break_even_turns: null and negative steady savings when adding tokens (delta > 0)", () => {
    const sim = simulateCacheLocally(40_000, 10_000, 10, 3.0);

    expect(sim.current_prefix_tokens).toBe(40_000);
    expect(sim.new_prefix_tokens).toBe(50_000);
    expect(sim.delta_prefix_tokens).toBe(10_000);
    expect(sim.break_even_turns).toBeNull();
    expect(sim.one_turn_bust_cost_usd).toBeGreaterThan(0);
    expect(sim.per_turn_steady_savings_usd).toBeLessThan(0);
    expect(sim.net_savings_over_horizon_usd).toBeLessThan(0);
    expect(sim.label).toContain("Add");
  });

  it("keeps Turn 1 warm with zero bust cost and zero net delta when delta_prefix_tokens === 0", () => {
    const sim = simulateCacheLocally(40_000, 0, 5, 3.0);

    expect(sim.delta_prefix_tokens).toBe(0);
    expect(sim.label).toBe("No prefix change");
    expect(sim.one_turn_bust_cost_usd).toBe(0);
    expect(sim.per_turn_steady_savings_usd).toBe(0);
    expect(sim.break_even_turns).toBeNull();
    expect(sim.net_savings_over_horizon_usd).toBe(0);
    expect(sim.turns).toHaveLength(5);
    for (const t of sim.turns) {
      expect(t.modified_cost_usd).toBe(t.baseline_cost_usd);
      expect(t.cumulative_delta_usd).toBe(0);
      expect(t.cache_read).toBe(40_000);
      expect(t.cache_write).toBe(0);
    }
  });

  it("clamps new_prefix_tokens at 0 and breaks even on turn 1 when entire prefix is removed", () => {
    const sim = simulateCacheLocally(20_000, -30_000, 5, 3.0);
    expect(sim.new_prefix_tokens).toBe(0);
    expect(sim.delta_prefix_tokens).toBe(-20_000);
    expect(sim.break_even_turns).toBe(1);
    expect(sim.one_turn_bust_cost_usd).toBe(0);
    expect(sim.net_savings_over_horizon_usd).toBeGreaterThan(0);
  });
});

describe("eventBadgeMeta", () => {
  const ALL_KINDS: CacheEventKind[] = [
    "cache_hit",
    "cache_warm",
    "prefix_bust",
    "ttl_expired",
    "mcp_toggle",
    "prompt_patch",
    "compaction_trim",
  ];

  const VALID_TONES = new Set(["ok", "warn", "bad", "accent", "muted"]);

  it("returns a non-empty label and valid tone for all 7 CacheEventKind variants", () => {
    expect(ALL_KINDS).toHaveLength(7);
    for (const kind of ALL_KINDS) {
      const meta = eventBadgeMeta(kind);
      expect(meta.label.trim().length).toBeGreaterThan(0);
      expect(VALID_TONES.has(meta.tone)).toBe(true);
    }
    expect(eventBadgeMeta("cache_hit").tone).toBe("ok");
    expect(eventBadgeMeta("prefix_bust").tone).toBe("bad");
    expect(eventBadgeMeta("ttl_expired").tone).toBe("warn");
    expect(eventBadgeMeta("mcp_toggle").tone).toBe("accent");
    expect(eventBadgeMeta("prompt_patch").tone).toBe("accent");
    expect(eventBadgeMeta("cache_warm").tone).toBe("muted");
    expect(eventBadgeMeta("compaction_trim").tone).toBe("warn");
  });
});

describe("inferInputPricePerM", () => {
  it("matches aura-core pricing across Claude, OpenAI, Gemini, Qwen, and unknown fallback models", () => {
    expect(inferInputPricePerM("claude-opus-4-6")).toBe(15.0);
    expect(inferInputPricePerM("claude-sonnet-4-5")).toBe(3.0);
    expect(inferInputPricePerM("claude-haiku-4-5")).toBe(0.8);
    expect(inferInputPricePerM("gpt-5")).toBe(2.5);
    expect(inferInputPricePerM("o3-mini")).toBe(2.5);
    expect(inferInputPricePerM("gpt-4o")).toBe(2.5);
    expect(inferInputPricePerM("gpt-4o-mini")).toBe(0.15);
    expect(inferInputPricePerM("gemini-2.5-pro")).toBe(1.25);
    expect(inferInputPricePerM("gemini-2.5-flash")).toBe(0.15);
    expect(inferInputPricePerM("qwen3-coder")).toBe(0.4);
    expect(inferInputPricePerM(null)).toBe(DEFAULT_INPUT_PRICE_PER_M);
    expect(inferInputPricePerM(undefined)).toBe(DEFAULT_INPUT_PRICE_PER_M);
    expect(inferInputPricePerM("custom-unpriced-model")).toBe(DEFAULT_INPUT_PRICE_PER_M);
  });
});
