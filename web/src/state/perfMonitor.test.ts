import { afterEach, describe, expect, it } from "vitest";
import {
  getPerfSnapshot,
  MAX_SAMPLES,
  normalizeEndpoint,
  parseServerTimingDur,
  recordApiTiming,
  recordSlowFrame,
  recordTransitionTiming,
  resetPerfMonitor,
  SLOW_FRAME_THRESHOLD_MS,
} from "./perfMonitor";

afterEach(() => {
  resetPerfMonitor();
});

describe("parseServerTimingDur", () => {
  it("extracts muster;dur values cleanly from simple and multi-metric headers", () => {
    expect(parseServerTimingDur("muster;dur=12.4")).toBe(12.4);
    expect(parseServerTimingDur("muster;dur=0")).toBe(0);
    expect(parseServerTimingDur("muster;dur=42")).toBe(42);
    expect(parseServerTimingDur('db;dur=3.1, muster;dur=18.75;desc="total", cache;desc="hit"')).toBe(18.75);
  });

  it("handles parameter ordering, whitespace, casing, and quoted values/descriptions", () => {
    expect(parseServerTimingDur('muster;desc="api, handler;v1";dur=9.25')).toBe(9.25);
    expect(parseServerTimingDur("Muster; DUR = 7.5 ")).toBe(7.5);
    expect(parseServerTimingDur('muster;dur="6.25"')).toBe(6.25);
  });

  it("returns null for null, empty, unrelated, partial-name, or malformed headers", () => {
    expect(parseServerTimingDur(null)).toBeNull();
    expect(parseServerTimingDur("")).toBeNull();
    expect(parseServerTimingDur("db;dur=4.5, cache;dur=0.2")).toBeNull();
    expect(parseServerTimingDur("mymuster;dur=10")).toBeNull();
    expect(parseServerTimingDur("muster_db;dur=10")).toBeNull();
    expect(parseServerTimingDur('muster;desc="no duration"')).toBeNull();
    expect(parseServerTimingDur("muster;dur=")).toBeNull();
    expect(parseServerTimingDur("muster;dur=abc")).toBeNull();
    expect(parseServerTimingDur("muster;dur=-2.5")).toBeNull();
    expect(parseServerTimingDur("muster;dur=NaN")).toBeNull();
    expect(parseServerTimingDur("muster;dur=Infinity")).toBeNull();
  });
});

describe("UUID route normalization", () => {
  it("normalizes lowercase, uppercase, and multiple UUIDs to :id and strips query/hash strings", () => {
    expect(normalizeEndpoint("/sessions/550e8400-e29b-41d4-a716-446655440000/events?since=0&limit=5000"))
      .toBe("/sessions/:id/events");
    expect(normalizeEndpoint("/sessions/550E8400-E29B-41D4-A716-446655440000/context/cache"))
      .toBe("/sessions/:id/context/cache");
    expect(normalizeEndpoint("/sessions/550e8400-e29b-41d4-a716-446655440000/items/123e4567-e89b-12d3-a456-426614174000#row"))
      .toBe("/sessions/:id/items/:id");
    expect(normalizeEndpoint("/api/v1/health")).toBe("/api/v1/health");
  });

  it("does not partially replace non-UUID strings", () => {
    expect(normalizeEndpoint("/sessions/550e8400-e29b-41d4-a716-4466554400001/events"))
      .toBe("/sessions/550e8400-e29b-41d4-a716-4466554400001/events");
    expect(normalizeEndpoint("/sessions/550e8400-e29b-41d4-a716-44665544000g/events"))
      .toBe("/sessions/550e8400-e29b-41d4-a716-44665544000g/events");
  });

  it("aggregates API timings across distinct session UUIDs and query parameters under one endpoint", () => {
    recordApiTiming("/sessions/550e8400-e29b-41d4-a716-446655440000/events?since=0&limit=5000", 20, 4);
    recordApiTiming("/sessions/123e4567-e89b-12d3-a456-426614174000/events?since=5000&limit=5000", 40, 8);
    recordApiTiming("/sessions/aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee/events", 60, 12);

    const snap = getPerfSnapshot();
    expect(snap.api).toEqual([
      {
        endpoint: "/sessions/:id/events",
        count: 3,
        p50_ms: 40,
        p95_ms: 60,
        last_ms: 60,
        server_p50_ms: 8,
      },
    ]);
  });
});

describe("p50 / p95 percentile math", () => {
  it("computes accurate nearest-rank p50, p95, last_ms, and server_p50_ms for 1..100", () => {
    // Insert out of order to ensure sorting does not depend on insertion order.
    for (let i = 100; i >= 1; i--) {
      recordApiTiming("/routes", i, i / 2);
    }

    const snap = getPerfSnapshot();
    expect(snap.api).toHaveLength(1);
    expect(snap.api[0]).toEqual({
      endpoint: "/routes",
      count: 100,
      p50_ms: 50,
      p95_ms: 95,
      last_ms: 1,
      server_p50_ms: 25,
    });
  });

  it("handles a single sample and missing Server-Timing values", () => {
    recordApiTiming("/health", 7.346);
    const snap = getPerfSnapshot();
    expect(snap.api).toEqual([
      {
        endpoint: "/health",
        count: 1,
        p50_ms: 7.35,
        p95_ms: 7.35,
        last_ms: 7.35,
        server_p50_ms: null,
      },
    ]);
  });

  it("ignores invalid negative or non-finite durations without corrupting stats", () => {
    recordApiTiming("/sessions", 15, 3);
    recordApiTiming("/sessions", -5, 2);
    recordApiTiming("/sessions", Number.NaN, 2);
    recordApiTiming("/sessions", Number.POSITIVE_INFINITY, 2);
    recordApiTiming("/sessions", 25, Number.NaN);
    recordApiTiming("/sessions", 35, null);

    const snap = getPerfSnapshot();
    expect(snap.api).toEqual([
      {
        endpoint: "/sessions",
        count: 3,
        p50_ms: 25,
        p95_ms: 35,
        last_ms: 35,
        server_p50_ms: 3,
      },
    ]);
  });
});

describe("ring buffer capping", () => {
  it("caps retained API samples at 120 and evicts oldest entries cleanly", () => {
    for (let i = 0; i < MAX_SAMPLES; i++) {
      recordApiTiming("/money", 500, 200);
    }
    for (let i = 1; i <= MAX_SAMPLES; i++) {
      recordApiTiming("/money", 10, 2);
    }

    const snap = getPerfSnapshot();
    expect(snap.api).toHaveLength(1);
    expect(snap.api[0]).toEqual({
      endpoint: "/money",
      count: MAX_SAMPLES,
      p50_ms: 10,
      p95_ms: 10,
      last_ms: 10,
      server_p50_ms: 2,
    });
  });

  it("retains the exact rolling window of the most recent 120 samples on partial rollover", () => {
    // 150 samples: 1..150 -> window retains 31..150 (120 samples).
    // p50 index = ceil(0.5 * 120) - 1 = 59 -> value 31 + 59 = 90
    // p95 index = ceil(0.95 * 120) - 1 = 113 -> value 31 + 113 = 144
    for (let i = 1; i <= 150; i++) {
      recordApiTiming("/fleet", i);
    }

    const snap = getPerfSnapshot();
    expect(snap.api[0]).toEqual({
      endpoint: "/fleet",
      count: 120,
      p50_ms: 90,
      p95_ms: 144,
      last_ms: 150,
      server_p50_ms: null,
    });
  });
});

describe("transition recording, slow frames, and reset", () => {
  it("records screen transitions, normalizes UUIDs, computes p50/p95, and caps at 120 samples", () => {
    recordTransitionTiming("sessions", "fleet", 12);
    recordTransitionTiming("sessions", "fleet", 18);
    recordTransitionTiming("sessions", "fleet", 24);
    recordTransitionTiming("sessions", "fleet", 60);

    recordTransitionTiming(
      "/sessions/550e8400-e29b-41d4-a716-446655440000",
      "/routes",
      9.5,
    );
    recordTransitionTiming(
      "/sessions/123e4567-e89b-12d3-a456-426614174000",
      "/routes",
      14.5,
    );

    // Roll over a transition route past 120 samples.
    for (let i = 0; i < MAX_SAMPLES; i++) recordTransitionTiming("money", "doctor", 300);
    for (let i = 0; i < MAX_SAMPLES; i++) recordTransitionTiming("money", "doctor", 8);

    const snap = getPerfSnapshot();
    expect(snap.transitions).toEqual([
      { route: "/sessions/:id->/routes", count: 2, p50_ms: 9.5, p95_ms: 14.5 },
      { route: "money->doctor", count: 120, p50_ms: 8, p95_ms: 8 },
      { route: "sessions->fleet", count: 4, p50_ms: 18, p95_ms: 60 },
    ]);
  });

  it("tracks slow frames and clears all state on resetPerfMonitor", () => {
    recordSlowFrame();
    recordSlowFrame(SLOW_FRAME_THRESHOLD_MS - 1);
    recordSlowFrame(SLOW_FRAME_THRESHOLD_MS);
    recordSlowFrame(82.4);
    recordSlowFrame(-10);

    expect(getPerfSnapshot().slow_frames).toBe(3);

    recordApiTiming("/doctor", 11, 2);
    recordTransitionTiming("doctor", "setup", 5);
    resetPerfMonitor();

    expect(getPerfSnapshot()).toEqual({
      api: [],
      transitions: [],
      slow_frames: 0,
    });
  });
});
