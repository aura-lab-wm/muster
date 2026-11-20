import { describe, expect, it } from "vitest";
import { sectionAtBoundary } from "./sectionAtBoundary";

const at = (a: number, b: number, c: number) => [{ name: "trajectory", top: a }, { name: "history", top: b }, { name: "inventory", top: c }] as const;

describe("the header's section while scrolling", () => {
  it("is the last section whose top has reached the boundary", () => {
    expect(sectionAtBoundary(at(0, 700, 1500), 10)).toBe("trajectory");
    expect(sectionAtBoundary(at(-600, 100, 900), 10)).toBe("trajectory");
    expect(sectionAtBoundary(at(-800, -10, 700), 10)).toBe("history");
    expect(sectionAtBoundary(at(-1500, -700, 10), 10)).toBe("inventory");
  });
  it("keeps what it shows when no section has reached the boundary yet", () => {
    expect(sectionAtBoundary(at(40, 700, 1500), 10)).toBeNull();
    expect(sectionAtBoundary([], 10)).toBeNull();
  });
});
