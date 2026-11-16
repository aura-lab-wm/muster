import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import type { LaunchAccount } from "../api/types";
import { sessionAccount } from "./accounts";
import { cashOf, planFigures, sessionWindows, weeklyFor, windowsFor, type PlanWin } from "./weekly";

const w = (o: Partial<PlanWin> & { window: string; used_pct: number }): PlanWin => ({ provider: "anthropic", provider_label: "Anthropic", age_s: 10, ...o });

describe("weekly figure", () => {
  const wins = [
    w({ window: "weekly Fable", window_id: "week:fable", used_pct: 11 }),
    w({ window: "weekly", window_id: "week", used_pct: 6 }),
    w({ window: "weekly", window_id: "week", used_pct: 90, provider: "openai", provider_label: "OpenAI" }),
  ];
  it("an unscoped 6% window beats a Fable-scoped 11% one and another provider's 90%", () => {
    expect(weeklyFor(wins, "claude")).toMatchObject({ pct: 6, stale: false, provider: "Anthropic" });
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
    expect(weeklyFor(codex, "codex")).toMatchObject({ pct: 7, stale: false, provider: "OpenAI" });
    expect(weeklyFor(codex, "claude")).toBeNull();
  });
  it("route figures name only the windows that exist", () => {
    expect(planFigures(codex, "codex")).toEqual([{ label: "week", pct: 7 }]);
    const both = [...codex, w({ window: "5-hour", window_id: "five_hour", used_pct: 2, provider: "OpenAI", provider_label: "OpenAI" }), w({ window: "weekly Spark", window_id: "week:spark", used_pct: 50, provider: "OpenAI", provider_label: "OpenAI" })];
    expect(planFigures(both, "codex")).toEqual([{ label: "5 hours", pct: 2 }, { label: "week", pct: 7 }]);
    expect(planFigures(both, "kimi")).toEqual([]);
  });
});

describe("week figure per account", () => {
  const hub = { key: "email:hub@example.test", label: "Lab (Team)" };
  const launch = (key: string | null, label: string) => ({ agent: "claude", build: "max", provider: "anthropic", provider_label: "Anthropic", kind: "account" as const, label, account: key ? { key, label, email: null, name: null, org: null, plan: null } : null, source: "", note: "" });
  const wins = [w({ window: "weekly", window_id: "week", used_pct: 6, account: hub })];
  it("shows the week of the account the launch would use", () => {
    expect(weeklyFor(wins, "claude", launch(hub.key, hub.label))).toMatchObject({ pct: 6, notReportedFor: null });
  });
  it("never shows another account's percentage: it says not reported for that account", () => {
    const x = weeklyFor(wins, "claude", launch("email:login@example.test", "Me (Ultra)"));
    expect(x).toMatchObject({ pct: null, notReportedFor: "Me (Ultra)" });
    expect(windowsFor(wins, "claude", launch("email:login@example.test", "Me (Ultra)"))).toEqual([]);
  });
  it("an API-key launch has no account, so no plan window applies", () => {
    expect(weeklyFor(wins, "claude", launch(null, "API key"))).toMatchObject({ pct: null, notReportedFor: "API key" });
  });
  it("an untied reading never matches a known account, and an unknown account (not loaded) filters nothing", () => {
    const untied = [w({ window: "weekly", window_id: "week", used_pct: 9 })];
    expect(weeklyFor(untied, "claude", launch(hub.key, hub.label))).toMatchObject({ pct: null });
    expect(weeklyFor(untied, "claude", undefined)).toMatchObject({ pct: 9 });
  });
});

describe("a session's Money panel", () => {
  const a = { key: "email:a@example.test", label: "A (Team)" };
  const b = { key: "email:b@example.test", label: "B (Pro)" };
  const wins = [w({ window: "weekly", window_id: "week", used_pct: 100, account: a })];
  const launch = (acct: { key: string; label: string } | null) => ({ agent: "claude", build: "x", provider: "anthropic", provider_label: "Anthropic", kind: "account", label: acct?.label ?? "", account: acct && { ...acct, email: null, name: null, org: null, plan: null }, source: "", note: "" }) as LaunchAccount;
  it("shows the readings of the account the session launched with", () => {
    expect(sessionWindows(wins, "claude", launch(a))).toHaveLength(1);
  });
  it("never shows account A's 100% for a session of account B", () => {
    expect(sessionWindows(wins, "claude", launch(b))).toEqual([]);
  });
  it("shows no percentage while the session's account is not known", () => {
    expect(sessionWindows(wins, "claude", undefined)).toEqual([]);
    expect(sessionWindows(wins, "claude", null)).toEqual([]);
    expect(sessionWindows(wins, "claude", launch(null))).toEqual([]);
  });
});

describe("an existing session after another account signs in", () => {
  const a = { key: "email:a@example.test", label: "A (Team)" };
  const acct = (x: { key: string; label: string }) => ({ agent: "claude", build: "x", provider: "anthropic", provider_label: "Anthropic", kind: "account", label: x.label, account: { ...x, email: null, name: null, org: null, plan: null }, source: "", note: "" }) as LaunchAccount;
  const money = { charged: { total_usd: 0 }, plan_windows: [w({ window: "weekly", window_id: "week", used_pct: 100, account: a })] };
  it("keeps showing its own account's figure, and none when it captured no account", () => {
    type S = { agent: string; build: string; account?: LaunchAccount | null };
    const sessionOfA: S = { agent: "claude", build: "x", account: acct(a) };
    const bare: S = { agent: "claude", build: "x" };
    expect(cashOf(money, "claude", sessionAccount(sessionOfA)).week).toMatchObject({ pct: 100 });
    // B is signed in now (a launch of this agent would use B): the session still follows A
    expect(cashOf(money, "claude", sessionAccount(bare)).week).toBeNull();
    expect(cashOf(money, "claude", sessionAccount({ ...bare, account: null })).week).toBeNull();
    expect(sessionAccount(null)).toBeUndefined();
  });
  it("no screen looks an existing session's account up from the current login", () => {
    for (const f of ["App.tsx", "screens/Menubar.tsx", "screens/Routes.tsx"]) {
      const src = readFileSync(new URL(`../${f}`, import.meta.url), "utf8");
      expect(src, f).not.toMatch(/launchOf\(accounts, (current|sel)\b/);
    }
  });
});
