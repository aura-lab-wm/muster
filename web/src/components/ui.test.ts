import { describe, expect, it } from "vitest";
import { CHIP_CLASS, meterSegments } from "./ui";

describe("meterSegments", () => {
  it("fills whole segments and one partial segment", () => {
    const s = meterSegments(21);
    expect(s.filter((x) => x.state === "on")).toHaveLength(2);
    expect(s[2]).toEqual({ state: "part", part: 10 });
    expect(s.slice(3).every((x) => x.state === "off")).toBe(true);
  });
  it("clamps and handles 0, 100 and NaN", () => {
    expect(meterSegments(0).every((x) => x.state === "off")).toBe(true);
    expect(meterSegments(250).every((x) => x.state === "on")).toBe(true);
    expect(meterSegments(NaN).every((x) => x.state === "off")).toBe(true);
  });
});

describe("chip classes", () => {
  it("maps every billing class to a Console chip colour", () => {
    expect(Object.values(CHIP_CLASS).sort()).toEqual(["free", "gpu", "mac", "met", "plan", "unp"]);
  });
});
