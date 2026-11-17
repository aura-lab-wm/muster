import { describe, expect, it } from "vitest";
import { firstReveal, nextReveal, REVEAL_ITEMS, revealSteps, turnSizes } from "./reveal";
import { isFolded } from "./fold";

const even = (turns: number, per: number) => [0, ...Array.from({ length: turns }, () => per)];

describe("unfolding a long history newest first", () => {
  it("the click's render shows the latest turns only, up to the item budget", () => {
    const sizes = even(300, 4);
    const left = firstReveal(300, sizes);
    expect(left).toBe(299 - REVEAL_ITEMS / 4);
    // the newest turns are the ones shown first
    expect(isFolded(300, left)).toBe(false);
    expect(isFolded(left + 1, left)).toBe(false);
    expect(isFolded(left, left)).toBe(true);
    expect(nextReveal(left, sizes)).toBe(left - REVEAL_ITEMS / 4);
  });
  it("a huge turn is a step of its own; small ones share a step", () => {
    const sizes = even(10, 2);
    sizes[9] = 400; // a long streamed reply with many tool steps
    // 10 is shown; the first step reaches turn 9 (huge) alone
    expect(firstReveal(10, sizes)).toBe(8);
    // then the eight small turns fit in one step
    expect(nextReveal(8, sizes)).toBe(0);
    expect(revealSteps(10, sizes)).toBe(2);
  });
  it("ends with nothing folded, in a bounded number of steps", () => {
    const sizes = even(300, 4);
    let r = firstReveal(300, sizes);
    let steps = 1;
    while (r > 0) { r = nextReveal(r, sizes); steps++; }
    expect(r).toBe(0);
    expect(steps).toBe(revealSteps(300, sizes));
    expect(steps).toBe(Math.ceil((299 * 4) / REVEAL_ITEMS));
  });
  it("a short history unfolds at once; turns with no items still count as one", () => {
    expect(firstReveal(2, even(2, 3))).toBe(0);
    expect(revealSteps(10, even(10, 1))).toBe(1);
    expect(nextReveal(5, [0, 0, 0, 0, 0, 0], 3)).toBe(2);
  });
  it("counts items per turn", () => {
    expect(turnSizes([{ turn: 0 }, { turn: 1 }, { turn: 1 }, { turn: 3 }], 3)).toEqual([1, 2, 0, 1]);
  });
});
