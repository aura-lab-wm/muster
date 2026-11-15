import { describe, expect, it } from "vitest";
import { EXIT_MS, exitDelay, isTopOverlay, overlayCount, pushOverlay, oneShot } from "./overlay";

describe("overlay stack", () => {
  it("only the topmost overlay answers Esc, and the one below takes over when it closes", () => {
    const a = pushOverlay("a");
    const b = pushOverlay("b");
    expect(isTopOverlay("b")).toBe(true);
    expect(isTopOverlay("a")).toBe(false);
    b();
    expect(isTopOverlay("a")).toBe(true);
    a();
    expect(overlayCount()).toBe(0);
    expect(isTopOverlay("a")).toBe(false);
  });
  it("removing an overlay twice is harmless", () => {
    const a = pushOverlay("x");
    a(); a();
    expect(overlayCount()).toBe(0);
  });
});

describe("exit delay", () => {
  it("plays within the motion budget, and not at all under reduced motion", () => {
    expect(EXIT_MS).toBeGreaterThanOrEqual(120);
    expect(EXIT_MS).toBeLessThanOrEqual(180);
    expect(exitDelay(false)).toBe(EXIT_MS);
    expect(exitDelay(true)).toBe(0);
  });
});

describe("oneShot", () => {
  it("runs the first activation only, so two Enters in the palette's exit run one command", () => {
    const once = oneShot();
    let n = 0;
    expect(once(() => { n++; })).toBe(true);
    expect(once(() => { n++; })).toBe(false);
    expect(n).toBe(1);
  });
});
