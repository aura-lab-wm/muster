// The transcript's turns are drawn in groups of GROUP_TURNS. A reply that streams in changes the newest group only; the
// older groups are boxes the browser lays out as one child each (one block per message made every streamed chunk walk
// hundreds of siblings), and each is a memoised component, so React leaves them alone as well.

/** Turns per group. A group is fixed by its turn numbers, so a turn that ends stays in its group: nothing is drawn again. */
export const GROUP_TURNS = 10;

/** The group a turn belongs to. Items before the first prompt (turn 0) go with the first turns. */
export const groupOf = (turn: number): number => (turn <= 0 ? 0 : Math.floor((turn - 1) / GROUP_TURNS));

/**
 * Consecutive runs of `turns` (one turn number per block) that share a group: [group, from, to), with a React key.
 * Turn numbers normally never go back, but a note can carry an older turn (a recording issue, a restart marker) and
 * sit among later blocks: its run repeats an earlier group, so it gets its own key (`g0`, then `g0.1`) instead of a
 * duplicate one. The first run of a group keeps the plain key, so the usual transcript keys never change.
 */
export function groupRuns(turns: readonly number[]): { g: number; from: number; to: number; key: string }[] {
  const out: { g: number; from: number; to: number; key: string }[] = [];
  const seen = new Map<number, number>();
  for (let i = 0; i < turns.length; i++) {
    const g = groupOf(turns[i]);
    const last = out[out.length - 1];
    if (last && last.g === g) last.to = i + 1;
    else {
      const n = seen.get(g) ?? 0;
      seen.set(g, n + 1);
      out.push({ g, from: i, to: i + 1, key: n === 0 ? `g${g}` : `g${g}.${n}` });
    }
  }
  return out;
}

/** The part of a transcript block the group needs: a user message, or a run of the agent's items. */
export type GroupBlock = { k: "user"; item: { turn: number } } | { k: "agent"; items: readonly { turn: number }[] };

export const blockTurn = (b: GroupBlock): number => (b.k === "user" ? b.item.turn : b.items[0].turn);

const sameBlock = (a: GroupBlock, b: GroupBlock): boolean =>
  a === b || (a.k === "user" ? b.k === "user" && a.item === b.item : b.k === "agent" && a.items.length === b.items.length && a.items.every((x, i) => x === b.items[i]));

/**
 * Does a group draw the same? Its blocks hold the same items, and each turn it shows has the same start and end (a
 * turn's other fields change with every chunk and are not drawn here).
 */
export function sameGroup(a: readonly GroupBlock[], at: readonly { startT: number; endT: number | null }[], b: readonly GroupBlock[], bt: readonly { startT: number; endT: number | null }[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < b.length; i++) {
    if (!sameBlock(a[i], b[i])) return false;
    const n = blockTurn(b[i]);
    if (i === 0 || blockTurn(b[i - 1]) !== n) {
      const x = at[n - 1], y = bt[n - 1];
      if (!(x === y || (!!x && !!y && x.startT === y.startT && x.endT === y.endT))) return false;
    }
  }
  return true;
}
