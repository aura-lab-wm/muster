import { readFileSync } from "node:fs";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Charged } from "../components/Charged";
import { Chrome } from "../components/Chrome";
import { chargedToday } from "./charged";
import { cashOf } from "./weekly";

const complete = { charged: { total_usd: 4 } };
const partial = { charged: { total_usd: 4, incomplete: true, incomplete_note: "Incomplete: the meter's ledger (spend.jsonl) could not be read (permission denied). so this total may be low." } };

describe("today's charged total says when it is incomplete", () => {
  it("the shared helper carries the server's note only for an incomplete total", () => {
    expect(chargedToday(complete)).toEqual({ text: "$4.00", note: null });
    expect(chargedToday(partial).note).toContain("spend.jsonl");
    expect(chargedToday(null)).toEqual({ text: "–", note: null });
    expect(chargedToday({ charged: { total_usd: 1, incomplete: true } }).note).toContain("may be low");
  });
  it("the top bar cash carries the note", () => {
    expect(cashOf(complete, "claude").todayNote).toBeNull();
    expect(cashOf(partial, "claude").todayNote).toContain("permission denied");
  });
  it("Charged draws one marker, same markup on every surface, only when incomplete", () => {
    const a = renderToStaticMarkup(createElement(Charged, chargedToday(partial)));
    const b = renderToStaticMarkup(createElement(Charged, chargedToday(complete)));
    expect(a).toContain('data-testid="chg-incomplete"');
    expect(a).toContain("at least ");
    expect(b).not.toContain("chg-mark");
  });
  it("the top bar renders the marker", () => {
    const html = (c: ReturnType<typeof cashOf>) => renderToStaticMarkup(createElement(Chrome, { screen: "money", cash: c } as never));
    expect(html(cashOf(partial, "claude"))).toContain("chg-incomplete");
    expect(html(cashOf(complete, "claude"))).not.toContain("chg-incomplete");
  });
  it("Routes, Start and the menu bar use the shared component, not a bare usd()", () => {
    for (const f of ["Routes", "Start"]) {
      const src = readFileSync(`src/screens/${f}.tsx`, "utf8");
      expect(src, f).toMatch(/<Charged \{\.\.\.chargedToday\(money\)\}/);
      expect(src, f).not.toMatch(/usd\(money\.charged\.total_usd\)/);
    }
    expect(readFileSync("src/screens/Menubar.tsx", "utf8")).toMatch(/<Charged text=\{cash\.today\}/);
  });
});
