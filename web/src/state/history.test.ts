import { describe, expect, it } from "vitest";
import type { SessionSummary } from "../api/types";
import { KEEP_ENDED, limiter, MAX_FETCHES, planHistory, touchRecent } from "./history";

const row = (i: number, status: SessionSummary["status"]) => ({ id: `s${i}`, status });

/** 50 recorded sessions, 2 of them running. */
const many = [...Array.from({ length: 48 }, (_, i) => row(i, "done")), row(48, "streaming"), row(49, "idle")];

describe("loading histories", () => {
  it("fetches no ended transcript when the page opens, only the running sessions", () => {
    const p = planHistory(many, null, [], []);
    expect(p.fetch.sort()).toEqual(["s48", "s49"]);
    expect(p.drop).toEqual([]);
  });

  it("fetches the one session that is opened, and nothing else", () => {
    const p = planHistory(many, "s7", ["s7"], ["s48", "s49"]);
    expect(p.fetch).toEqual(["s7"]);
  });

  it("holds the open session, a few opened before it and the running ones; drops the rest", () => {
    let recent: string[] = [];
    const have = new Set<string>(["s48", "s49"]);
    for (let i = 0; i < 30; i++) {
      recent = touchRecent(recent, `s${i}`);
      const p = planHistory(many, `s${i}`, recent, have);
      p.drop.forEach((id) => have.delete(id));
      p.fetch.forEach((id) => have.add(id));
      expect(have.size).toBeLessThanOrEqual(2 + KEEP_ENDED + 1);
    }
    expect([...have].sort()).toEqual(["s27", "s28", "s29", "s48", "s49", "s26"].sort());
  });

  it("goes back to an ended session that is still held without fetching it again", () => {
    const recent = touchRecent(touchRecent([], "s1"), "s2");
    const p = planHistory(many, "s1", touchRecent(recent, "s1"), ["s48", "s49", "s1", "s2"]);
    expect(p.fetch).toEqual([]);
    expect(p.drop).toEqual([]);
  });

  it("ignores a selected id the server does not list", () => {
    expect(planHistory(many, "gone", ["gone"], []).fetch.sort()).toEqual(["s48", "s49"]);
  });

  it("drops the log of a session that ended while it was running and is not open", () => {
    const now = many.map((s) => (s.id === "s48" ? { ...s, status: "done" as const } : s));
    expect(planHistory(now, "s3", ["s3"], ["s48", "s49", "s3"]).drop).toEqual(["s48"]);
  });
});

describe("the request limit", () => {
  it("never runs more than the limit at once, and runs every task", async () => {
    const run = limiter(MAX_FETCHES);
    let now = 0;
    let peak = 0;
    let done = 0;
    await Promise.all(
      Array.from({ length: 50 }, () =>
        run(async () => {
          now++;
          peak = Math.max(peak, now);
          await new Promise((r) => setTimeout(r, 2));
          now--;
          done++;
        }),
      ),
    );
    expect(done).toBe(50);
    expect(peak).toBe(MAX_FETCHES);
  });

  it("keeps going after a task fails", async () => {
    const run = limiter(1);
    await expect(run(async () => { throw new Error("x"); })).rejects.toThrow("x");
    expect(await run(async () => 7)).toBe(7);
  });
});
