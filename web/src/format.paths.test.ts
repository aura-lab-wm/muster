import { describe, expect, it } from "vitest";
import { buildText, expandTilde, folderLine, middleEllipsis, tildePath, userHome, whereName } from "./format";

describe("path helpers", () => {
  it("finds the user's home from aura's state folder", () => {
    expect(userHome("/Users/me/.aura-ai")).toBe("/Users/me");
    expect(userHome("/Users/me/.aura-ai/")).toBe("/Users/me");
    expect(userHome(undefined)).toBeUndefined();
  });
  it("abbreviates the home folder only at a segment boundary", () => {
    expect(tildePath("/Users/me/Projects/aura-ai", "/Users/me")).toBe("~/Projects/aura-ai");
    expect(tildePath("/Users/me", "/Users/me")).toBe("~");
    expect(tildePath("/Users/meagan/x", "/Users/me")).toBe("/Users/meagan/x");
    expect(tildePath("/tmp/x", "/Users/me")).toBe("/tmp/x");
    expect(tildePath("/tmp/x")).toBe("/tmp/x");
  });
  it("expands ~ back to the absolute path", () => {
    expect(expandTilde("~/Projects", "/Users/me")).toBe("/Users/me/Projects");
    expect(expandTilde("~", "/Users/me")).toBe("/Users/me");
    expect(expandTilde("/etc", "/Users/me")).toBe("/etc");
    expect(expandTilde("~other/x", "/Users/me")).toBe("~other/x");
  });
  it("cuts the middle, keeping the last folders", () => {
    const s = "~/Projects/aura-lab-wm/project/aura-ai/web/src";
    const t = middleEllipsis(s, 30);
    expect(t.length).toBeLessThanOrEqual(30);
    expect(t.endsWith("/web/src") || t.endsWith("ai/web/src")).toBe(true);
    expect(t).toContain("…");
    expect(middleEllipsis("~/short", 30)).toBe("~/short");
  });
  it("shows the branch after the folder", () => {
    expect(folderLine("/Users/me/Projects/aura-ai", "/Users/me", "main")).toBe("~/Projects/aura-ai · main");
    expect(folderLine("/Users/me/p", "/Users/me", null)).toBe("~/p");
    expect(folderLine("/Users/me/" + "a/".repeat(40), "/Users/me", "main", 40).length).toBeLessThanOrEqual(40);
  });
});

describe("labels", () => {
  it("names where a route runs without the plan suffix", () => {
    expect(whereName({ where: "Anthropic plan", group: null })).toBe("Anthropic");
    expect(whereName({ where: "NEAR AI", group: "NEAR" })).toBe("NEAR AI");
  });
  it("fills the version into a build line", () => {
    expect(buildText("Claude Code {version}, as shipped", "2.1.325")).toBe("Claude Code 2.1.325, as shipped");
    expect(buildText("Lean launcher", "2.1.325")).toBe("Lean launcher");
    expect(buildText("Codex {version}, as shipped", null)).toBe("Codex, as shipped");
  });
});
