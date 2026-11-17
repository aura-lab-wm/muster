// Unfolding a long transcript, newest first: how many of the earliest turns are still folded after each step (one task
// each, so a frame can paint between any two). A step adds whole turns up to a budget of transcript items, so a few
// huge turns (a long streamed reply with dozens of tool steps) are spread over several steps like many small ones.

/** Transcript items added per step while a folded history unfolds (always at least one turn). */
export const REVEAL_ITEMS = 120;

/** Items per turn, from the transcript: `sizes[n]` is the item count of turn n (index 0: items before the first prompt). */
export function turnSizes(items: readonly { turn: number }[], turns: number): number[] {
  const sizes = new Array<number>(turns + 1).fill(0);
  for (const it of items) if (it.turn >= 0 && it.turn <= turns) sizes[it.turn]++;
  return sizes;
}

/** Earliest turns still folded after the next step, from `left` folded now: turns left, left-1, ... unfold while they fit. */
export function nextReveal(left: number, sizes: readonly number[], budget = REVEAL_ITEMS): number {
  let r = left;
  let used = 0;
  while (r > 0) {
    const n = Math.max(1, sizes[r] ?? 1);
    if (used > 0 && used + n > budget) break;
    used += n;
    r--;
  }
  return r;
}

/** Earliest turns still folded on the click's own render: the latest turn was already shown, plus one step. */
export const firstReveal = (turns: number, sizes: readonly number[], budget = REVEAL_ITEMS): number =>
  nextReveal(Math.max(0, turns - 1), sizes, budget);

/** Steps until the whole history is shown (the click's own render included). */
export function revealSteps(turns: number, sizes: readonly number[], budget = REVEAL_ITEMS): number {
  let n = 1;
  for (let r = firstReveal(turns, sizes, budget); r > 0; r = nextReveal(r, sizes, budget)) n++;
  return n;
}
