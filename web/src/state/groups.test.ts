import { describe, expect, it } from "vitest";
import { GROUP_TURNS, groupOf, groupRuns, sameGroup, type GroupBlock } from "./groups";

const user = (turn: number): GroupBlock => ({ k: "user", item: { turn } });
const agent = (turn: number, ...items: { turn: number }[]): GroupBlock => ({ k: "agent", items: items.length ? items : [{ turn }] });
const T = (startT: number, endT: number | null) => ({ startT, endT });

describe("turn groups", () => {
  it("puts turn 0 and the first GROUP_TURNS turns in group 0, then the next ones in group 1", () => {
    expect(groupOf(0)).toBe(0);
    expect(groupOf(1)).toBe(0);
    expect(groupOf(GROUP_TURNS)).toBe(0);
    expect(groupOf(GROUP_TURNS + 1)).toBe(1);
    expect(groupOf(3 * GROUP_TURNS + 1)).toBe(3);
  });

  it("splits a block list into runs of one group, whatever part of the history is folded", () => {
    expect(groupRuns([])).toEqual([]);
    expect(groupRuns([1, 1, 2, 10, 11, 11, 12])).toEqual([{ g: 0, from: 0, to: 4, key: "g0" }, { g: 1, from: 4, to: 7, key: "g1" }]);
    // unfolded from turn 8 only: the first run is the tail of group 0
    expect(groupRuns([8, 9, 10, 11])).toEqual([{ g: 0, from: 0, to: 3, key: "g0" }, { g: 1, from: 3, to: 4, key: "g1" }]);
  });

  it("gives a run that repeats an earlier group (a note with an older turn) its own key", () => {
    // turns 1..25 live, then a recording issue note for turn 3, then turn 25 continues
    const turns = [...Array.from({ length: 25 }, (_, i) => i + 1), 3, 25];
    const runs = groupRuns(turns);
    const keys = runs.map((r) => r.key);
    expect(keys).toEqual(["g0", "g1", "g2", "g0.1", "g2.1"]);
    expect(new Set(keys).size).toBe(keys.length);
    // every block is in exactly one run, in order
    expect(runs.map((r) => [r.from, r.to])).toEqual([[0, 10], [10, 20], [20, 25], [25, 26], [26, 27]]);
  });

  it("keeps a turn in its group when it ends (no block moves to another group)", () => {
    const live = groupRuns([9, 10, 10, 11, 11]);
    const later = groupRuns([9, 10, 10, 11, 11, 11]);
    expect(live.map((r) => r.g)).toEqual(later.map((r) => r.g));
  });
});

describe("sameGroup", () => {
  const u1 = { turn: 1 }, a1 = { turn: 1 }, a1b = { turn: 1 };
  const turns = [T(0, 100)];

  it("is the same when the items and turn timings are the same objects, even in new block arrays", () => {
    expect(sameGroup([user(1), agent(1, a1)].map((b) => b), turns, [user(1), agent(1, a1)], [T(0, 100)])).toBe(false); // new user item objects
    const bu: GroupBlock = { k: "user", item: u1 };
    expect(sameGroup([bu, agent(1, a1)], turns, [bu, agent(1, a1)], [T(0, 100)])).toBe(true);
  });

  it("changes when an item changes (a streamed chunk makes a new item) or one is added", () => {
    const bu: GroupBlock = { k: "user", item: u1 };
    expect(sameGroup([bu, agent(1, a1)], turns, [bu, agent(1, a1b)], turns)).toBe(false);
    expect(sameGroup([bu, agent(1, a1)], turns, [bu, agent(1, a1, a1b)], turns)).toBe(false);
    expect(sameGroup([bu], turns, [bu, agent(1, a1)], turns)).toBe(false);
  });

  it("changes when a turn it shows starts or ends differently (the live turn ends), not when other turn fields do", () => {
    const bu: GroupBlock = { k: "user", item: u1 };
    const blocks = [bu, agent(1, a1)];
    expect(sameGroup(blocks, [T(0, null)], blocks, [T(0, 100)])).toBe(false);
    expect(sameGroup(blocks, [T(0, 100)], blocks, [T(5, 100)])).toBe(false);
    expect(sameGroup(blocks, [T(0, 100)], blocks, [{ ...T(0, 100), usage: 3 } as ReturnType<typeof T>])).toBe(true);
  });
});
