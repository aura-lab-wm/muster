import { describe, expect, it } from "vitest";
import { barLayout, incompleteOf, isStale, niceMax, rowsOf, shortDay, type MoneyDocX } from "./moneyModel";

const day = (d: string, c: number, e = 0) => ({ day: d, charged_usd: c, by_billing: { metered: c }, api_value_usd: e });

describe("money model", () => {
  it("rounds the axis top up to 1, 2, 2.5, 5 or 10 times a power of ten", () => {
    expect(niceMax(0)).toBe(1);
    expect(niceMax(1.74)).toBe(2);
    expect(niceMax(0.02)).toBe(0.02);
    expect(niceMax(0.031)).toBe(0.05);
    expect(niceMax(0.031)).toBe(0.05);
    expect(niceMax(7)).toBe(10);
  });

  it("scales charged and ~API value on one axis", () => {
    const { bars, max } = barLayout([day("2026-11-13", 0), day("2026-11-14", 2, 0.5)], 200, 100);
    expect(max).toBe(2);
    expect(bars[1].h).toBe(100);
    expect(bars[1].y).toBe(0);
    expect(bars[1].estY).toBe(75);
    expect(bars[0].h).toBe(0);
  });

  it("reads a date without a time zone", () => {
    expect(shortDay("2026-11-14")).toEqual({ date: "Nov 14", weekday: "Sat" });
  });

  it("flags a reading older than 15 minutes unless the server says otherwise", () => {
    expect(isStale(901)).toBe(true);
    expect(isStale(60)).toBe(false);
    expect(isStale(60, true)).toBe(true);
  });

  it("falls back to the legacy maps when the server sends no rows", () => {
    const d = { charged: { total_usd: 3, by_agent: { a: 1, b: 2 }, by_provider: {}, by_billing: {} } } as unknown as MoneyDocX;
    expect(rowsOf(d, "agent").map((r) => r.id)).toEqual(["b", "a"]);
  });

  it("names an incomplete total with the server's reason, and nothing for a complete or older one", () => {
    const note = "Incomplete: the meter's ledger was read only from 2026-11-14T12:00 (local). Spend outside Partita before then is not known, so this total may be low.";
    const of = (charged: object) => incompleteOf({ charged: { total_usd: 10.5, by_agent: {}, by_provider: {}, by_billing: {}, ...charged } } as unknown as MoneyDocX);
    expect(of({ incomplete: true, incomplete_note: note })).toBe(note);
    expect(of({ incomplete: true, incomplete_note: null })).toBe("Incomplete: part of this period is not in the meter's ledger, so this total may be low.");
    expect(of({ incomplete: false, incomplete_note: null })).toBeNull();
    expect(of({})).toBeNull();
  });
});
