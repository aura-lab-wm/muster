/**
 * Is a transcript item folded under the earlier turns? `hidden` is how many earlier turns are
 * folded (0 when expanded or when there is at most one turn). Items before the first prompt
 * (turn 0: a failed start's error, an early notice) fold only together with earlier turns; with
 * nothing folded they show, so a session that never started still shows why.
 */
export function isFolded(turn: number, hidden: number): boolean {
  return hidden > 0 && turn <= hidden;
}
