import { describe, expect, it } from "vitest";
import { planFigures, weeklyFor, windowsFor, type PlanWin } from "./weekly";

const w = (o: Partial<PlanWin> & { window: string; used_pct: number }): PlanWin => ({ provider: "anthropic", provider_label: "Anthropic", age_s: 10, ...o });

describe("weekly figure", () => {
  const wins = [
    w({ window: "weekly Fable", window_id: "week:fable", used_pct: 11 }),
    w({ window: "weekly", window_id: "week", used_pct: 6 }),
    w({ window: "weekly", window_id: "week", used_pct: 90, provider: "openai", provider_label: "OpenAI" }),
  ];
  it("an unscoped 6% window beats a Fable-scoped 11% one and another provider's 90%", () => {
    expect(weeklyFor(wins, "claude")).toEqual({ pct: 6, stale: false, provider: "Anthropic" });
  });
  it("hides when no unscoped weekly window applies, or there is no session", () => {
    expect(weeklyFor([wins[0]], "claude")).toBeNull();
    expect(weeklyFor(wins, undefined)).toBeNull();
    expect(weeklyFor(wins, "grok")).toBeNull();
  });
  it("is stale when the server says so or the reading is older than 15 minutes", () => {
    expect(weeklyFor([w({ window: "weekly", window_id: "week", used_pct: 6, age_s: 901 })], "claude")?.stale).toBe(true);
    expect(weeklyFor([w({ window: "weekly", window_id: "week", used_pct: 6, age_s: 899 })], "claude")?.stale).toBe(false);
    expect(weeklyFor([w({ window: "weekly", window_id: "week", used_pct: 6, stale: true })], "claude")?.stale).toBe(true);
  });
  it("reads an older server without window ids by the bare name", () => {
    expect(weeklyFor([w({ window: "week", used_pct: 6, provider: "Anthropic", provider_label: undefined }), w({ window: "week Opus", used_pct: 40, provider: "Anthropic", provider_label: undefined })], "claude")?.pct).toBe(6);
  });
  it("matches a provider by id or by label", () => {
    expect(windowsFor(wins, "claude")).toHaveLength(2);
    expect(windowsFor([w({ window: "week", used_pct: 1, provider: "Anthropic", provider_label: undefined })], "claude")).toHaveLength(1);
  });
});

describe("windows of a non-Anthropic plan", () => {
  const codex = [w({ window: "weekly", window_id: "week", used_pct: 7, provider: "OpenAI", provider_label: "OpenAI" })];
  it("the top bar shows Codex's weekly figure for a Codex session", () => {
    expect(weeklyFor(codex, "codex")).toEqual({ pct: 7, stale: false, provider: "OpenAI" });
    expect(weeklyFor(codex, "claude")).toBeNull();
  });
  it("route figures name only the windows that exist", () => {
    expect(planFigures(codex, "codex")).toEqual([{ label: "week", pct: 7 }]);
    const both = [...codex, w({ window: "5-hour", window_id: "five_hour", used_pct: 2, provider: "OpenAI", provider_label: "OpenAI" }), w({ window: "weekly Spark", window_id: "week:spark", used_pct: 50, provider: "OpenAI", provider_label: "OpenAI" })];
    expect(planFigures(both, "codex")).toEqual([{ label: "5 hours", pct: 2 }, { label: "week", pct: 7 }]);
    expect(planFigures(both, "kimi")).toEqual([]);
  });
});
