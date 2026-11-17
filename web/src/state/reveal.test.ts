import { describe, expect, it } from "vitest";
import { firstReveal, nextReveal, REVEAL_STEP, revealFrames } from "./reveal";
import { isFolded } from "./fold";

describe("unfolding a long history newest first", () => {
  it("the click's frame shows the latest turns only; the rest follow a step at a time", () => {
    expect(firstReveal(300)).toBe(300 - 1 - REVEAL_STEP);
    // the newest turns are the ones shown first
    const left = firstReveal(300);
    expect(isFolded(300, left)).toBe(false);
    expect(isFolded(300 - REVEAL_STEP, left)).toBe(false);
    expect(isFolded(left, left)).toBe(true);
    expect(nextReveal(left)).toBe(left - REVEAL_STEP);
  });
  it("ends with nothing folded, in a bounded number of steps", () => {
    expect(revealFrames(300)).toBe(Math.ceil(299 / REVEAL_STEP));
    let r = firstReveal(300);
    let frames = 1;
    while (r > 0) { r = nextReveal(r); frames++; }
    expect(r).toBe(0);
    expect(frames).toBe(revealFrames(300));
  });
  it("a short history unfolds at once", () => {
    expect(firstReveal(2)).toBe(0);
    expect(firstReveal(REVEAL_STEP + 1)).toBe(0);
    expect(revealFrames(10)).toBe(1);
  });
});
