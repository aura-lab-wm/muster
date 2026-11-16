import { describe, expect, it } from "vitest";
import { chargedLine } from "./charged";

describe("the session Money panel's charged line", () => {
  it("a metered session whose agent reported no cost is not shown as $0 from the ledger", () => {
    const l = chargedLine("metered", null);
    expect(l.usd).toBeNull();
    expect(l.note).toBe("not reported by the agent · counted under Outside aura on the Money screen");
  });
  it("a metered session with a reported cost shows it from the ledger", () => {
    expect(chargedLine("metered", { charged_usd: 0.5, est_usd: 0.6 })).toEqual({ usd: 0.5, note: "charged · from the ledger" });
  });
  it("plan and free sessions charge nothing", () => {
    expect(chargedLine("plan", null)).toEqual({ usd: 0, note: "charged · on your plan" });
    expect(chargedLine("free", null)).toEqual({ usd: 0, note: "charged · no charge" });
  });
});
