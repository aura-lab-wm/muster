import { describe, expect, it } from "vitest";
import { Lru } from "./lru";

describe("Lru", () => {
  it("returns what was stored and nothing for an unknown key", () => {
    const c = new Lru<number>(4, 1000);
    c.set("a", 1);
    expect(c.get("a")).toBe(1);
    expect(c.get("b")).toBeUndefined();
  });

  it("drops the least recently used entry past the entry limit, and a read counts as a use", () => {
    const c = new Lru<number>(2, 1000);
    c.set("a", 1); c.set("b", 2);
    c.get("a");
    c.set("c", 3);
    expect(c.get("b")).toBeUndefined();
    expect(c.get("a")).toBe(1);
    expect(c.get("c")).toBe(3);
    expect(c.size).toBe(2);
  });

  it("is bounded by the characters its keys hold, and does not keep an input over a quarter of that", () => {
    const c = new Lru<number>(100, 100);
    c.set("x".repeat(20), 1); c.set("y".repeat(20), 2); c.set("z".repeat(20), 3); c.set("w".repeat(20), 4); c.set("v".repeat(20), 5); c.set("u".repeat(20), 6);
    expect(c.weight).toBeLessThanOrEqual(100);
    expect(c.get("x".repeat(20))).toBeUndefined();
    expect(c.get("v".repeat(20))).toBe(5);
    const big = "q".repeat(30);
    expect(c.set(big, 9)).toBe(9);
    expect(c.get(big)).toBeUndefined();
  });

  it("replaces a key without counting its characters twice", () => {
    const c = new Lru<number>(4, 100);
    c.set("abc", 1); c.set("abc", 2);
    expect(c.weight).toBe(3);
    expect(c.get("abc")).toBe(2);
  });
});
