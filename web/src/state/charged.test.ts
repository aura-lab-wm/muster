import { describe, expect, it } from "vitest";
import { chargedLine } from "./charged";

describe("the session Money panel's charged line", () => {
  it("a metered session whose agent reported no cost is not shown as $0 from the ledger", () => {
    const l = chargedLine("metered", null);
    expect(l.usd).toBeNull();
    expect(l.note).toBe("not reported by the agent · counted under Outside Partita on the Money screen");
  });
  it("a metered session with a reported cost shows it from the ledger", () => {
    expect(chargedLine("metered", { charged_usd: 0.5, est_usd: 0.6 })).toEqual({ usd: 0.5, note: "charged · from the ledger" });
  });
  it("plan and free sessions charge nothing", () => {
    expect(chargedLine("plan", null)).toEqual({ usd: 0, note: "charged · on your plan" });
    expect(chargedLine("free", null)).toEqual({ usd: 0, note: "charged · no charge" });
  });
  it("sessions on this Mac or the GPU server charge nothing", () => {
    for (const b of ["local", "gpu"]) {
      expect(chargedLine(b, null)).toEqual({ usd: 0, note: "charged · no charge" });
      expect(chargedLine(b, { charged_usd: 0, est_usd: 0.3 })).toEqual({ usd: 0, note: "charged · no charge" });
    }
  });
  it("an unpriced session (an endpoint whose billing is unknown) shows an unknown amount, never $0 or no charge", () => {
    for (const cost of [null, undefined, { charged_usd: 0, est_usd: 0 }, { charged_usd: 0, est_usd: 0.4 }]) {
      const l = chargedLine("unpriced", cost);
      expect(l.usd).toBeNull();
      expect(l.note).toBe("charge not known · this route's billing is unknown, so Partita cannot say what it charged");
      expect(l.note).not.toContain("no charge");
    }
  });
  it("a billing class this screen does not know is shown as unknown too", () => {
    const l = chargedLine("cloud-new", { charged_usd: 0, est_usd: 1 });
    expect(l.usd).toBeNull();
    expect(l.note).not.toContain("no charge");
  });
});
