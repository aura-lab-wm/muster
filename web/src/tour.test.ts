// Defects found by the headless tour on the operator's real data (web/e2e/tour.mjs), pinned so they stay fixed.
import { describe, expect, it } from "vitest";
import { modelBrand } from "./brand";
import { counted, messageText, sizeTag, stateText, routesNote } from "./format";

describe("the tour: official logos", () => {
  it("draws Meta's mark for the Muse models (Meta's own family), not a letter tile", () => {
    expect(modelBrand("muse-spark-1.3")?.key).toBe("meta-color");
    expect(modelBrand("muse-wonder-full-1.0")?.key).toBe("meta-color");
    expect(modelBrand("museum-7b")).toBeNull();
  });
});

describe("the tour: words on screen", () => {
  it("counts in the singular for one", () => {
    expect(counted(1, "build")).toBe("1 build");
    expect(counted(5, "build")).toBe("5 builds");
    expect(counted(0, "route")).toBe("0 routes");
  });
  it("names a session's state in words, never the raw status id", () => {
    expect(stateText("done")).toBe("Ended");
    expect(stateText("exited")).toBe("Ended");
    expect(stateText("error")).toBe("Ended with an error");
    expect(stateText("waiting")).toBe("Needs you");
    expect(stateText("streaming")).toBe("Streaming");
    expect(stateText("idle")).toBe("Idle");
    expect(stateText("starting")).toBe("Starting");
  });
  it("says how many routes the filters leave out of all of them", () => {
    expect(routesNote(79, 102, 9)).toBe("79 of 102 routes across 9 agents, grouped by where they run.");
    expect(routesNote(102, 102, 9)).toBe("102 routes across 9 agents, grouped by where they run.");
    expect(routesNote(1, 1, 1)).toBe("1 route across 1 agent, grouped by where it runs.");
  });
});

describe("the tour: the session header", () => {
  it("does not repeat a context size the model's name already carries", () => {
    expect(sizeTag("Opus 5.5 · 1M", 1_000_000)).toBeNull();
    expect(sizeTag("grok-4.7", 256_000)).toBe("256k");
    expect(sizeTag("Qwen3.8 27B abliterated", 262_144)).toBe("262k");
    expect(sizeTag("grok-4.7", null)).toBeNull();
  });
});

describe("the tour: an agent's message", () => {
  it("drops the blank lines a reply starts with, which drew an empty gap above it", () => {
    expect(messageText("\n\nok")).toBe("ok");
    expect(messageText("  \n\t\nok\n\n")).toBe("ok");
  });
  it("keeps the indentation of a first line and every line inside", () => {
    expect(messageText("\n    indented code\n\nnext")).toBe("    indented code\n\nnext");
    expect(messageText("a\n\n\nb")).toBe("a\n\n\nb");
  });
});

describe("the tour: the Routes board lands once", () => {
  it("is settled only when every agent has answered, with its routes or a failure", async () => {
    const { routesSettled } = await import("./state/routes");
    const have = new Set(["claude", "grok"]);
    expect(routesSettled(["claude", "grok", "codex"], (n) => have.has(n))).toBe(false);
    have.add("codex");
    expect(routesSettled(["claude", "grok", "codex"], (n) => have.has(n))).toBe(true);
    expect(routesSettled([], () => true)).toBe(false);
  });
});

describe("the tour: a plan route's note under a header that already names the account", () => {
  it("drops the account the header names, so the row is not cut to 'not reported for A…'", async () => {
    const { planNote } = await import("./format");
    expect(planNote("not reported for Antonio (Ultra)", "Antonio (Ultra)")).toBe("Not reported");
    expect(planNote("5h 12% · week 6% for Antonio (Ultra)", "Antonio (Ultra)")).toBe("5h 12% · week 6%");
    expect(planNote("not reported for Antonio (Ultra)", "AuraLAB (Team)")).toBe("not reported for Antonio (Ultra)");
    expect(planNote("On your plan", undefined)).toBe("On your plan");
    expect(planNote("$3 / $3 per 1M", "Antonio (Ultra)")).toBe("$3 / $3 per 1M");
  });
});

describe("the tour: an agent's name when the agents list could not be read", () => {
  it("is still the product's name, never the raw id", async () => {
    const { agentDisplay, displayOf } = await import("./format");
    expect(agentDisplay("agy")).toBe("Antigravity");
    expect(agentDisplay("claude")).toBe("Claude Code");
    expect(agentDisplay("dsh")).toBe("DSH");
    expect(agentDisplay("qwen", "Qwen Code")).toBe("Qwen Code");
    expect(agentDisplay("newagent")).toBe("Newagent");
    expect(displayOf([], "kimi")).toBe("Kimi Code");
    expect(displayOf([{ name: "kimi", display: "Kimi" }], "kimi")).toBe("Kimi");
  });
});

describe("the tour: sessions in the palette", () => {
  it("carry their first prompt, so sessions on the same route are told apart", async () => {
    const { paletteLabel } = await import("./format");
    expect(paletteLabel("Grok", { label: "Grok · grok-4.7 · xAI plan", route: "grok-4.7", title: "edit the file for the diff" })).toBe("Grok · grok-4.7 · edit the file for the diff");
    expect(paletteLabel("Grok", { label: "Grok", route: "grok-4.7", title: null })).toBe("Grok · grok-4.7");
  });
});
