import { describe, expect, it } from "vitest";
import { elapsedText, liveRate, liveTokens } from "./LiveTurn";

describe("live turn formatting", () => {
  it("an estimate is always marked, the agent's own number never is", () => {
    expect(liveTokens(1234, true)).toBe("≈1.2k");
    expect(liveTokens(1234, false)).toBe("1.2k");
    expect(liveTokens(38, true)).toBe("≈38");
    expect(liveRate(95.6, true)).toBe("≈96 tok/s");
    expect(liveRate(95.6, false)).toBe("96 tok/s");
    expect(liveRate(null, true)).toBe("–");
  });
  it("counts whole seconds, then minutes", () => {
    expect(elapsedText(0)).toBe("0s");
    expect(elapsedText(12_900)).toBe("12s");
    expect(elapsedText(61_000)).toBe("1m 01s");
    expect(elapsedText(-5)).toBe("0s");
  });
});
