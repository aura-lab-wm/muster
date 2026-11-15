import { describe, expect, it } from "vitest";
import type { AuraEvent } from "../api/types";
import { cacheLeftMs } from "./cache";
import { initSession, reduceAll } from "./events";

const run = (evs: AuraEvent[]) => reduceAll("s", evs.map((event, i) => ({ seq: i + 1, event })));
const usage = (t: number, extra: object): AuraEvent => ({ type: "usage", t, ...extra }) as AuraEvent;

describe("cache expiry", () => {
  it("only a model call that reported cache use sets the cache time", () => {
    const s = run([
      usage(1000, { cache_read: 500 }),
      { type: "user_prompt", t: 200_000, text: "again" } as AuraEvent,
      { type: "notice", t: 250_000, level: "info", message: "hello" } as AuraEvent,
      { type: "permission_request", t: 260_000, id: "p", tool: "run", title: "ls", options: ["allow_once"] } as AuraEvent,
    ]);
    expect(s.lastT).toBe(260_000);
    expect(s.cacheT).toBe(1000);
  });
  it("a usage event with zero or absent cache fields does not renew it", () => {
    const s = run([usage(1000, { cache_read: 500 }), usage(9000, { cache_read: 0, cache_write: 0, input: 5 })]);
    expect(s.cacheT).toBe(1000);
    expect(initSession("x").cacheT).toBeNull();
  });
  it("counts down from the last cache call for a five-minute provider", () => {
    const start = 1_000_000;
    expect(cacheLeftMs("claude", start, 1000, start + 1000 + 60_000)).toBe(4 * 60_000);
    expect(cacheLeftMs("claude", start, 1000, start + 1000 + 6 * 60_000)).toBeLessThan(0);
  });
  it("is unknown for a provider with no known lifetime, or with no cache call", () => {
    expect(cacheLeftMs("codex", 0, 1000, 2000)).toBeNull();
    expect(cacheLeftMs("grok", 0, 1000, 2000)).toBeNull();
    expect(cacheLeftMs("claude", 0, null, 2000)).toBeNull();
  });
});
