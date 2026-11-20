import { describe, expect, it } from "vitest";
import { panelWidth, readTab, rightPanel, tabForKey, writeTab } from "./rightPanel";

const mem = () => { const m = new Map<string, string>(); return { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) }; };
const broken = { getItem: () => { throw new Error("blocked"); }, setItem: () => { throw new Error("blocked"); } };

describe("the right panel's tab", () => {
  it("is remembered; Context by default", () => {
    const s = mem();
    expect(readTab(s)).toBe("context");
    writeTab("details", s);
    expect(readTab(s)).toBe("details");
    writeTab("changes", s);
    expect(readTab(s)).toBe("changes");
    writeTab("context", s);
    expect(readTab(s)).toBe("context");
  });
  it("a tab name an older build stored opens the Context tab", () => {
    const s = mem();
    s.setItem("aura-right-tab", "session");
    expect(readTab(s)).toBe("context");
  });
  it("storage that throws or is missing: Context, no throw", () => {
    expect(() => writeTab("details", broken)).not.toThrow();
    expect(readTab(broken)).toBe("context");
    expect(readTab(null)).toBe("context");
  });
  it("the context bar opens the Context tab, shows the panel and asks for the focus", () => {
    rightPanel.setTab("details");
    if (!rightPanel.get().shown) rightPanel.toggleShown();
    rightPanel.toggleShown();
    expect(rightPanel.get().shown).toBe(false);
    const f = rightPanel.get().focus;
    rightPanel.openContext();
    expect(rightPanel.get()).toMatchObject({ tab: "context", shown: true, focus: f + 1 });
    rightPanel.setTab("details");
    expect(rightPanel.get().tab).toBe("details");
  });
  it("show() opens the panel on the tab asked for", () => {
    if (rightPanel.get().shown) rightPanel.toggleShown();
    rightPanel.show("changes");
    expect(rightPanel.get()).toMatchObject({ tab: "changes", shown: true });
  });
  it("tablist keys: arrows wrap, Home and End go to the ends, other keys do nothing", () => {
    expect(tabForKey("ArrowRight", "context")).toBe("details");
    expect(tabForKey("ArrowRight", "changes")).toBe("context");
    expect(tabForKey("ArrowLeft", "context")).toBe("changes");
    expect(tabForKey("Home", "changes")).toBe("context");
    expect(tabForKey("End", "context")).toBe("changes");
    expect(tabForKey("a", "context")).toBeNull();
  });
});

describe("width per display class", () => {
  it("one width for every tab, growing with the window; a sheet below 901", () => {
    expect([900, 1024, 1280, 1512, 1920, 2560].map(panelWidth)).toEqual([null, 440, 440, 500, 600, 720]);
  });
});
