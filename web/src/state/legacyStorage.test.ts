import { describe, expect, it } from "vitest";
import { migrateLegacyStorage, type KeyStore } from "./legacyStorage";

function fake(init: Record<string, string>): KeyStore & { data: Map<string, string> } {
  const data = new Map(Object.entries(init));
  return {
    data,
    get length() { return data.size; },
    key: (i) => [...data.keys()][i] ?? null,
    getItem: (k) => data.get(k) ?? null,
    setItem: (k, v) => { data.set(k, v); },
    removeItem: (k) => { data.delete(k); },
  };
}

describe("migrateLegacyStorage", () => {
  it("copies an old key to the new name once and removes the old one", () => {
    const s = fake({ "aura-theme": "dark", "aura-effort:abc": "high", other: "x" });
    expect(migrateLegacyStorage(s)).toBe(2);
    expect(Object.fromEntries(s.data)).toEqual({ "muster-theme": "dark", "muster-effort:abc": "high", other: "x" });
    expect(migrateLegacyStorage(s)).toBe(0);
  });

  it("keeps a value already written under the new name", () => {
    const s = fake({ "aura-theme": "dark", "muster-theme": "light" });
    migrateLegacyStorage(s);
    expect(Object.fromEntries(s.data)).toEqual({ "muster-theme": "light" });
  });

  it("does nothing without a store and never throws", () => {
    expect(migrateLegacyStorage(null)).toBe(0);
    const bad = { ...fake({}), get length(): number { throw new Error("blocked"); } } as KeyStore;
    expect(migrateLegacyStorage(bad)).toBe(0);
  });
});
