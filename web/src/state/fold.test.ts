import { describe, expect, it } from "vitest";
import { isFolded } from "./fold";

describe("which transcript items fold under the earlier turns", () => {
  it("items before the first prompt show when nothing is folded (a failed start shows its error)", () => {
    expect(isFolded(0, 0)).toBe(false);
  });
  it("earlier turns fold, the latest stays", () => {
    expect(isFolded(1, 2)).toBe(true);
    expect(isFolded(2, 2)).toBe(true);
    expect(isFolded(3, 2)).toBe(false);
  });
  it("items before the first prompt fold together with the earlier turns", () => {
    expect(isFolded(0, 2)).toBe(true);
  });
});
