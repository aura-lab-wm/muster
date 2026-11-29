import { describe, expect, it } from "vitest";
import type { MusterEvent } from "../api/types";
import { cacheLeftMs } from "./cache";
import { CACHE_TTL_1H_MS, CACHE_TTL_5M_MS, initSession, reduceAll } from "./events";

const run = (evs: MusterEvent[]) => reduceAll("s", evs.map((event, i) => ({ seq: i + 1, event })));
const usage = (t: number, extra: object): MusterEvent => ({ type: "usage", t, ...extra }) as MusterEvent;

describe("cache expiry", () => {
  it("only a model call that reported cache use sets the cache time", () => {
    const s = run([
      usage(1000, { cache_read: 500 }),
      { type: "user_prompt", t: 200_000, text: "again" } as MusterEvent,
      { type: "notice", t: 250_000, level: "info", message: "hello" } as MusterEvent,
      { type: "permission_request", t: 260_000, id: "p", tool: "run", title: "ls", options: ["allow_once"] } as MusterEvent,
    ]);
    expect(s.lastT).toBe(260_000);
    expect(s.cacheT).toBe(1000);
  });
  it("a usage event with zero or absent cache fields does not renew it", () => {
    const s = run([usage(1000, { cache_read: 500 }), usage(9000, { cache_read: 0, cache_write: 0, input: 5 })]);
    expect(s.cacheT).toBe(1000);
    expect(initSession("x").cacheT).toBeNull();
  });
  it("the lifetime is the one the call's writes reported: Claude Code's 1-hour writes, 5-minute ones", () => {
    // claude 2.1.332 on 2026-11-28: "cache_creation":{"ephemeral_5m_input_tokens":0,"ephemeral_1h_input_tokens":36939}
    const hour = run([usage(1000, { cache_write: 36_939, cache_write_1h: 36_939, context_cache_write: 36_939, context_cache_write_1h: 36_939 })]);
    expect(hour.cacheTtlMs).toBe(CACHE_TTL_1H_MS);
    const five = run([usage(1000, { cache_write: 200, cache_write_1h: 0, context_cache_write: 200, context_cache_write_1h: 0 })]);
    expect(five.cacheTtlMs).toBe(CACHE_TTL_5M_MS);
    // a call that wrote nothing keeps it; the turn's sum (no per-call figure) says nothing new
    const kept = run([
      usage(1000, { cache_write: 36_939, context_cache_write: 36_939, context_cache_write_1h: 36_939 }),
      usage(2000, { cache_read: 36_939, cache_write: 0, context_cache_write: 0, context_cache_write_1h: null }),
      usage(3000, { cache_write: 36_939, cache_write_1h: null, context_cache_write: null }),
    ]);
    expect(kept.cacheTtlMs).toBe(CACHE_TTL_1H_MS);
    // a write whose split is not reported (an older Claude Code, another agent): the lifetime is unknown
    const unknown = run([usage(1000, { cache_write: 200, context_cache_write: 200, context_cache_write_1h: null })]);
    expect(unknown.cacheTtlMs).toBeNull();
    expect(initSession("x").cacheTtlMs).toBeNull();
  });
  it("counts down from the last cache call for the reported lifetime", () => {
    const start = 1_000_000;
    expect(cacheLeftMs(CACHE_TTL_5M_MS, start, 1000, start + 1000 + 60_000)).toBe(4 * 60_000);
    expect(cacheLeftMs(CACHE_TTL_5M_MS, start, 1000, start + 1000 + 6 * 60_000)).toBeLessThan(0);
    // a 6-minute pause does not expire 1-hour entries
    expect(cacheLeftMs(CACHE_TTL_1H_MS, start, 1000, start + 1000 + 6 * 60_000)).toBe(54 * 60_000);
  });
  it("is unknown when the lifetime is not reported, or with no cache call", () => {
    expect(cacheLeftMs(null, 0, 1000, 2000)).toBeNull();
    expect(cacheLeftMs(CACHE_TTL_5M_MS, 0, null, 2000)).toBeNull();
  });
});
