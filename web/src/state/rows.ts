// Structural sharing for the session list. The server sends the whole list (a WS snapshot on every status change, a
// re-read every 15 s and on focus) as fresh JSON, so every row is a new object even when nothing in it changed; that
// re-rendered every session row and everything that reads the list. Rows equal to the previous ones are kept, and the
// previous array itself when the list did not change at all.

const same = (a: unknown, b: unknown): boolean => a === b || JSON.stringify(a) === JSON.stringify(b);

/** `next`, with each row that equals the previous row of the same id replaced by that previous object. */
export function shareRows<T extends { id: string }>(prev: readonly T[], next: T[]): T[] {
  if (prev === next) return next;
  const old = new Map(prev.map((r) => [r.id, r]));
  let all = prev.length === next.length;
  const out = next.map((r, i) => {
    const o = old.get(r.id);
    if (o !== undefined && same(o, r)) {
      if (prev[i] !== o) all = false;
      return o;
    }
    all = false;
    return r;
  });
  return all ? (prev as T[]) : out;
}
