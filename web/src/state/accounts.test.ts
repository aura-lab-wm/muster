import { describe, expect, it } from "vitest";
import type { AccountsDoc } from "../api/types";
import { accountsFor, accountText, launchOf, maskEmail, uncheckedWord } from "./accounts";
import { planPct, stateWord } from "../screens/Start";

const L = (agent: string, build: string, label: string, key: string | null, provider = "Anthropic") => ({
  agent, build, provider: provider.toLowerCase(), provider_label: provider, kind: "account" as const, label,
  account: key ? { key, label, email: "m***@example.test", name: null, org: null, plan: null } : null, source: "", note: "",
});
const doc: AccountsDoc = {
  agents: [
    { agent: "claude", display: "Claude Code", provider: "anthropic", provider_label: "Anthropic", default_build: "standard", builds: [L("claude", "standard", "Me (Ultra)", "email-sha256:00000000000000a1"), L("claude", "max", "Lab (Team)", "email-sha256:00000000000000b2")] },
    { agent: "dsh", display: "DSH", provider: "anthropic", provider_label: "Anthropic", default_build: "default", builds: [L("dsh", "default", "Lab (Team)", "email-sha256:00000000000000b2")] },
  ],
  hub: { reachable: true, error: null, active: null, accounts: [], accounts_error: null },
};

describe("accounts", () => {
  it("masks an email to the first letter and the domain, and a masked one stays as it is", () => {
    expect(maskEmail("zed@example.test")).toBe("z***@example.test");
    expect(maskEmail("z***@example.test")).toBe("z***@example.test");
    expect(maskEmail("x")).toBe("***");
  });
  it("finds the account of a named build, else the default build", () => {
    expect(launchOf(doc, "claude", "max")?.label).toBe("Lab (Team)");
    expect(launchOf(doc, "claude")?.label).toBe("Me (Ultra)");
    expect(launchOf(doc, "zzz")).toBeNull();
    expect(accountText(launchOf(doc, "claude", "max")!)).toBe("Anthropic · Lab (Team)");
  });
  it("lists the distinct accounts a provider's plan routes would use", () => {
    expect(accountsFor(doc, "Anthropic", ["claude", "dsh"]).map((a) => a.label)).toEqual(["Me (Ultra)", "Lab (Team)"]);
    expect(accountsFor(doc, "OpenAI", ["claude"])).toEqual([]);
  });
  it("a plan route's meter is its week, and a 'not reported' route has none", () => {
    expect(planPct({ billing: "plan", plan_use: "5h 5% · week 6%" })).toBe(6);
    expect(planPct({ billing: "plan", plan_use: "5h 50% · week 6%" })).toBe(6);
    expect(planPct({ billing: "plan", plan_use: "Fable week 11%" })).toBe(11);
    expect(planPct({ billing: "plan", plan_use: "not reported for Me (Ultra)" })).toBeNull();
  });
  it("names the states that stop an agent from starting", () => {
    expect(stateWord({ state: "not_signed_in" })).toBe("Not signed in");
    expect(stateWord({ state: "no_licence" })).toBe("No licence");
    expect(stateWord({ state: "signed_in" })).toBeNull();
    expect(stateWord({ state: "unknown" })).toBeNull();
  });
  it("a sign-in the server cannot read has neutral words, and only that state has them", () => {
    expect(uncheckedWord({ state: "unknown" })).toBe("Sign-in not checked");
    for (const state of ["signed_in", "not_signed_in", "no_licence", undefined]) expect(uncheckedWord({ state })).toBeNull();
    expect(uncheckedWord(null)).toBeNull();
  });
});
