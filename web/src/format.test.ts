import { describe, expect, it } from "vitest";
import { resetDate } from "./format";

describe("resetDate", () => {
  it("reads a number as epoch seconds, like the Money screen", () => {
    const d = resetDate(1795147200);
    expect(d?.toISOString()).toBe("2026-11-20T04:00:00.000Z");
    expect(d!.getFullYear()).toBe(2026); // not January 1970
  });
  it("reads an ISO string, milliseconds, and refuses nonsense", () => {
    expect(resetDate("2026-11-20T04:00:00Z")?.getTime()).toBe(1795147200_000);
    expect(resetDate(1795147200_000)?.getTime()).toBe(1795147200_000);
    expect(resetDate(null)).toBeNull();
    expect(resetDate("not a date")).toBeNull();
  });
});
