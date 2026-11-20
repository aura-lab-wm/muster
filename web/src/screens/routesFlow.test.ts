import { describe, expect, it } from "vitest";
import { sameFlow, type Flow } from "./Routes";

const f = (id: string, rate: number | null, hot = false): Flow => ({ id, rate, hot });

// The Routes screen subscribes to these few numbers instead of every session's whole log.
describe("the wires' view of the logs", () => {
  it("is the same while nothing the wires show has moved", () => {
    expect(sameFlow([f("a", 40), f("b", null, true)], [f("a", 40), f("b", null, true)])).toBe(true);
    expect(sameFlow([], [])).toBe(true);
  });
  it("changes when a rate, the cache or the set of sessions changes", () => {
    expect(sameFlow([f("a", 40)], [f("a", 41)])).toBe(false);
    expect(sameFlow([f("a", null)], [f("a", 0)])).toBe(false);
    expect(sameFlow([f("a", 40)], [f("a", 40, true)])).toBe(false);
    expect(sameFlow([f("a", 40)], [f("b", 40)])).toBe(false);
    expect(sameFlow([f("a", 40)], [f("a", 40), f("b", 1)])).toBe(false);
  });
});
