import { describe, expect, it } from "vitest";
import type { LaunchAccount } from "../api/types";
import { authPill, authSub } from "./Fleet";

// Antigravity 1.5 keeps its sign-in outside the files the server reads: the account the server sends for it
const agy = (over: Partial<LaunchAccount> = {}): LaunchAccount => ({
  agent: "agy", build: "default", provider: "google", provider_label: "Google", kind: "unknown",
  label: "sign-in not checked", account: null, source: "", note: "", state: "unknown",
  state_reason: "Antigravity keeps its sign-in outside the files Partita reads; a session shows whether it is signed in",
  fix: null, ...over,
});

describe("Fleet account pill", () => {
  it("a sign-in the server cannot read is neutral: never Auth needed, never Signed in", () => {
    expect(authPill(agy())).toEqual({ text: "Not checked", tone: "" });
  });
  it("a refused start over it still needs a sign-in", () => {
    expect(authPill(agy({ state: "not_signed_in", label: "login refused", fix: "Antigravity is not signed in" }))).toEqual({ text: "Auth needed", tone: "bad" });
    expect(authPill(agy({ state: "no_licence" }))).toEqual({ text: "Auth needed", tone: "bad" });
  });
  it("the other states read as before", () => {
    const named = { key: "email-sha256:00000000000000a1", label: "g***@example.test", email: "g***@example.test", name: null, org: null, plan: null };
    expect(authPill(agy({ kind: "account", state: "signed_in", account: named, label: named.label }))).toEqual({ text: "Signed in", tone: "ok" });
    expect(authPill(agy({ kind: "api_key", state: "signed_in", label: "API key" }))).toEqual({ text: "API key", tone: "ok" });
    expect(authPill(agy({ kind: "none", state: "not_signed_in", label: "no login found" }))).toEqual({ text: "Auth needed", tone: "bad" });
    expect(authPill(null)).toEqual({ text: "None", tone: "" });
  });
  it("counts a sign-in it cannot read apart from the ones to fix", () => {
    expect(authSub(0, 1)).toBe("1 sign-in not checked");
    expect(authSub(2, 1)).toBe("2 need sign-in · 1 sign-in not checked");
    expect(authSub(1, 0)).toBe("1 need sign-in");
    expect(authSub(0, 0)).toBe("All active accounts linked");
  });
});
