import { describe, expect, it } from "vitest";
import { panelWidth, railFolds, railWidth, readTab, rightPanel, STAGE_MIN, tabForKey, writeTab } from "./rightPanel";

const mem = () => { const m = new Map<string, string>(); return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) }; };
const broken = { getItem: () => { throw new Error("blocked"); }, setItem: () => { throw new Error("blocked"); } };

describe("the right panel's tab", () => {
  it("is remembered; Session by default", () => {
    const s = mem();
    expect(readTab(s)).toBe("session");
    writeTab("context", s);
    expect(readTab(s)).toBe("context");
    writeTab("session", s);
    expect(readTab(s)).toBe("session");
  });
  it("storage that throws or is missing: Session, no throw", () => {
    expect(() => writeTab("context", broken)).not.toThrow();
    expect(readTab(broken)).toBe("session");
    expect(readTab(null)).toBe("session");
  });
  it("the context bar opens the Context tab, shows the panel and asks for the focus", () => {
    rightPanel.setTab("session");
    if (!rightPanel.get().shown) rightPanel.toggleShown();
    rightPanel.toggleShown();
    expect(rightPanel.get().shown).toBe(false);
    const f = rightPanel.get().focus;
    rightPanel.openContext();
    expect(rightPanel.get()).toMatchObject({ tab: "context", shown: true, focus: f + 1 });
    rightPanel.setTab("session");
    expect(rightPanel.get().tab).toBe("session");
  });
  it("tablist keys: arrows wrap, Home and End go to the ends, other keys do nothing", () => {
    expect(tabForKey("ArrowRight", "session")).toBe("context");
    expect(tabForKey("ArrowRight", "context")).toBe("session");
    expect(tabForKey("ArrowLeft", "session")).toBe("context");
    expect(tabForKey("Home", "context")).toBe("session");
    expect(tabForKey("End", "session")).toBe("context");
    expect(tabForKey("a", "session")).toBeNull();
  });
});

describe("width per display class", () => {
  it("one width for both tabs, growing with the window; stacked below 901", () => {
    expect([900, 1024, 1280, 1512, 1920, 2560].map(panelWidth)).toEqual([null, 440, 440, 500, 600, 720]);
  });
  it("the rail folds by window width while the panel is shown, never by tab", () => {
    for (const w of [1024, 1280, 1440, 1512, 1600, 1920, 2560]) expect(railFolds(w, false)).toBe(false);
    expect(railFolds(1280, true)).toBe(true);
    expect(railFolds(1400, true)).toBe(true);
    expect(railFolds(1440, true)).toBe(false);
    expect(railFolds(1512, true)).toBe(false);
    expect(railFolds(1920, true)).toBe(false);
    expect(railFolds(2560, true)).toBe(false);
    expect(railFolds(800, true)).toBe(false);
    // where it stays open, the transcript keeps at least its minimum
    for (let w = 901; w <= 3000; w++) if (!railFolds(w, true)) expect(w - railWidth(w) - (panelWidth(w) ?? 0) - 64).toBeGreaterThanOrEqual(STAGE_MIN);
  });
});
