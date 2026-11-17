import { describe, expect, it } from "vitest";
import { readMode, readOpen, writeMode, writeOpen } from "./ctxPanel";

const mem = () => { const m = new Map<string, string>(); return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v), removeItem: (k: string) => void m.delete(k) }; };
const broken = { getItem: () => { throw new Error("blocked"); }, setItem: () => { throw new Error("blocked"); }, removeItem: () => { throw new Error("blocked"); } };

describe("the context panel's memory", () => {
  it("open/closed per session, the mode once for all", () => {
    const s = mem();
    expect(readOpen("a", s)).toBe(false);
    writeOpen("a", true, s);
    expect(readOpen("a", s)).toBe(true);
    expect(readOpen("b", s)).toBe(false);
    writeOpen("a", false, s);
    expect(readOpen("a", s)).toBe(false);
    expect(readMode(s)).toBe("dock");
    writeMode("float", s);
    expect(readMode(s)).toBe("float");
  });
  it("storage that throws or is missing: the defaults, no throw", () => {
    expect(() => writeOpen("a", true, broken)).not.toThrow();
    expect(readOpen("a", broken)).toBe(false);
    expect(() => writeMode("float", broken)).not.toThrow();
    expect(readMode(broken)).toBe("dock");
    expect(readOpen("a", null)).toBe(false);
    expect(readMode(null)).toBe("dock");
  });
});
