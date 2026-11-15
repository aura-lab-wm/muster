import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

describe("plan-usage meters", () => {
  it("carry no 80% compaction tick: the tick belongs to context meters only", () => {
    for (const f of ["Start.tsx", "Routes.tsx", "Sessions.tsx"]) {
      const src = readFileSync(resolve(__dirname, f), "utf8");
      const bad = [...src.matchAll(/<Meter\b[^>]*>/g)].map((m) => m[0]).filter((m) => /\blimit\b/.test(m) && /plan|window|week/i.test(m));
      expect(bad, f).toEqual([]);
    }
  });
  it("Start and Routes show 'Limit reached' from the route's own limit state", () => {
    expect(readFileSync(resolve(__dirname, "Start.tsx"), "utf8")).toMatch(/r\.limit \? "Limit reached"/);
    expect(readFileSync(resolve(__dirname, "Routes.tsx"), "utf8")).toMatch(/selRoute\?\.limit \? routeNote\(selRoute\)/);
  });
});
