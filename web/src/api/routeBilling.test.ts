import { describe, expect, it } from "vitest";
import { normalizeRoute } from "./client";
import { price } from "../format";

describe("Ollama cloud routes", () => {
  const cloud = { id: "glm", model: "GLM-5.2", where: "Ollama cloud", billing: "cloud", cost_per_token: { in: 0, out: 0 }, price_note: "Ollama cloud bills per token; its rate isn't in the catalogue" };

  it("are Unpriced with no price, never Free or $0.00", () => {
    const r = normalizeRoute(cloud);
    expect(r.billing).toBe("unpriced");
    expect(r.price).toBeNull();
    expect(price(r)).toBe("No price listed");
    expect(r.note).toContain("bills per token");
  });
  it("stay unpriced even when the server already sent a 0 price", () => {
    const r = normalizeRoute({ ...cloud, billing: "unpriced", price: { in_per_m: 0, out_per_m: 0 } });
    expect(r.price).toBeNull();
  });
  it("keep a real free as Free, and a metered rate as a rate", () => {
    expect(normalizeRoute({ id: "f", billing: "free" }).billing).toBe("free");
    const m = normalizeRoute({ id: "m", billing: "metered", price: { in_per_m: 0.04, out_per_m: 1.35 } });
    expect(m.billing).toBe("metered");
    expect(m.price).toEqual({ in_per_m: 0.04, out_per_m: 1.35 });
  });
});
