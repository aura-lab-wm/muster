import { describe, expect, it } from "vitest";
import { adjacentLive, isTyping, NUMBERED, screenForKey, SHORTCUTS, sessionStep, shortcutCommands, stepForKey, type KeyLike } from "./shortcuts";

const key = (k: string, o: Partial<KeyLike> = {}): KeyLike => ({ key: k, metaKey: true, ctrlKey: false, altKey: false, shiftKey: false, ...o });

describe("Cmd-1..5", () => {
  it("maps the five digits to the top bar's screens", () => {
    expect(["1", "2", "3", "4", "5"].map((d) => screenForKey(key(d)))).toEqual(["sessions", "routes", "fleet", "money", "doctor"]);
    expect(NUMBERED).toHaveLength(5);
  });
  it("ignores other digits, other keys, a missing modifier, and Alt or Shift combinations", () => {
    expect(screenForKey(key("0"))).toBeNull();
    expect(screenForKey(key("6"))).toBeNull();
    expect(screenForKey(key("a"))).toBeNull();
    expect(screenForKey(key("1", { metaKey: false }))).toBeNull();
    expect(screenForKey(key("1", { altKey: true }))).toBeNull();
    expect(screenForKey(key("1", { shiftKey: true }))).toBeNull();
    expect(screenForKey(key("1", { metaKey: false, ctrlKey: true }))).toBe("sessions");
  });
});

describe("Cmd-[ and Cmd-]", () => {
  it("steps back and forward", () => {
    expect(stepForKey(key("["))).toBe(-1);
    expect(stepForKey(key("]"))).toBe(1);
    expect(stepForKey(key("{", { shiftKey: true }))).toBeNull();
    expect(stepForKey(key("[", { metaKey: false }))).toBeNull();
  });
  const live = [{ id: "a" }, { id: "b" }, { id: "c" }];
  it("wraps around the live sessions", () => {
    expect(adjacentLive(live, "b", 1)?.id).toBe("c");
    expect(adjacentLive(live, "c", 1)?.id).toBe("a");
    expect(adjacentLive(live, "a", -1)?.id).toBe("c");
  });
  it("starts from an end when no live session is current, and is null with none", () => {
    expect(adjacentLive(live, "ended", 1)?.id).toBe("a");
    expect(adjacentLive(live, null, -1)?.id).toBe("c");
    expect(adjacentLive([], "a", 1)).toBeNull();
    expect(adjacentLive([{ id: "a" }], "a", 1)?.id).toBe("a");
  });
});

describe("typing", () => {
  it("is true in fields and editable regions only", () => {
    expect(isTyping({ tagName: "INPUT" })).toBe(true);
    expect(isTyping({ tagName: "TEXTAREA" })).toBe(true);
    expect(isTyping({ tagName: "DIV", isContentEditable: true })).toBe(true);
    expect(isTyping({ tagName: "BUTTON" })).toBe(false);
    expect(isTyping(null)).toBe(false);
  });
});

describe("the shortcut table", () => {
  it("lists every shortcut once, each with a label", () => {
    const keys = SHORTCUTS.map((s) => s.keys);
    expect(new Set(keys).size).toBe(keys.length);
    for (const k of ["⌘K", "⌘T", "⌘1", "⌘5", "⌘[", "⌘]", "⌘⏎", "⌘Z", "⌘R", "esc"]) expect(keys).toContain(k);
    expect(SHORTCUTS.every((s) => s.label.length > 3)).toBe(true);
  });
});

describe("shortcutCommands", () => {
  const all = Object.fromEntries(SHORTCUTS.map((s) => [s.keys, () => undefined]));
  it("lists every shortcut in the palette with its hint when all can act", () => {
    const cmds = shortcutCommands(all);
    expect(cmds.map((c) => c.hint)).toEqual(SHORTCUTS.map((s) => s.keys));
    expect(new Set(cmds.map((c) => c.id)).size).toBe(cmds.length);
  });
  it("leaves out a shortcut that cannot act now, and runs the one given", () => {
    let ran = 0;
    const cmds = shortcutCommands({ ...all, "⌘Z": undefined, "⌘T": () => { ran++; } });
    expect(cmds.some((c) => c.hint === "⌘Z")).toBe(false);
    cmds.find((c) => c.hint === "⌘T")!.run();
    expect(ran).toBe(1);
  });
});

describe("Cmd-[ / Cmd-] are desktop-only and never consume an action that has nowhere to go", () => {
  const live = [{ id: "a" }, { id: "b" }];
  it("in a browser they are left to Back and Forward", () => {
    expect(sessionStep(key("]"), false, live, "a")).toBeNull();
    expect(sessionStep(key("["), false, live, "a")).toBeNull();
  });
  it("in the desktop shell they pick the neighbouring live session", () => {
    expect(sessionStep(key("]"), true, live, "a")?.id).toBe("b");
    expect(sessionStep(key("["), true, live, "a")?.id).toBe("b");
  });
  it("with no live session there is nothing to consume, even on desktop", () => {
    expect(sessionStep(key("]"), true, [], null)).toBeNull();
  });
  it("other keys are never a step", () => { expect(sessionStep(key("1"), true, live, "a")).toBeNull(); });
  it("the palette keeps both commands in a browser, without a key hint", () => {
    const acts = { "⌘[": () => undefined, "⌘]": () => undefined };
    expect(shortcutCommands(acts, ["⌘[", "⌘]"]).map((c) => [c.label, c.hint])).toEqual([["Previous live session", ""], ["Next live session", ""]]);
    expect(shortcutCommands(acts).map((c) => c.hint)).toEqual(["⌘[", "⌘]"]);
  });
});
