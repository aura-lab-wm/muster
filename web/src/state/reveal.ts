// Unfolding a long transcript, newest first: how many of the earliest turns are still folded after each step (one task
// each, so a frame can paint between any two).

/** Turns added per step while a folded history unfolds. */
export const REVEAL_STEP = 30;

/** Earliest turns still folded on the click's own render: the latest turn was already shown, plus one step. */
export const firstReveal = (turns: number, step = REVEAL_STEP): number => Math.max(0, turns - 1 - step);

/** Earliest turns still folded after the next step. */
export const nextReveal = (left: number, step = REVEAL_STEP): number => Math.max(0, left - step);

/** Steps until the whole history is shown (the click's own render included). */
export function revealFrames(turns: number, step = REVEAL_STEP): number {
  let n = 1;
  for (let r = firstReveal(turns, step); r > 0; r = nextReveal(r, step)) n++;
  return n;
}
