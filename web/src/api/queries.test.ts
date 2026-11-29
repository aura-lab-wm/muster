import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { forgetInflight } from "./client";
import { aheadFor, changesRetryDue, KEY, refreshMoneyDocs, staleFor, useDoctor, useMoney, useSession } from "./queries";
import { queries } from "./query";
import type { MusterEvent, WsMessage } from "./types";

afterEach(() => { vi.unstubAllGlobals(); forgetInflight(); queries.clear(); });

const ev = (type: string, session = "s1"): WsMessage => ({ type: "event", session, seq: 1, event: { type, t: 1 } as unknown as MusterEvent });

describe("what a server message makes stale", () => {
  const agent = () => "claude";
  it("a turn's end: the money spent, the session's detail and its agent's plan use", () => {
    expect(staleFor(ev("turn_end"), agent)).toEqual({ keys: ["session:s1", "money:today", "money:7d"], routes: ["claude"] });
  });
  it("a session starting or ending: the fleet", () => {
    expect(staleFor(ev("session_started"), agent).keys).toEqual(["fleet"]);
    expect(staleFor(ev("exited"), agent).keys).toContain("fleet");
  });
  it("streaming text and tool calls change none of the documents", () => {
    for (const t of ["chunk", "tool_call", "tool_update", "usage", "message_end", "plan", "context_usage"]) expect(staleFor(ev(t), agent)).toEqual({ keys: [], routes: [] });
    expect(staleFor({ type: "resync" }, agent)).toEqual({ keys: [], routes: [] });
  });
});

describe("fetch ahead", () => {
  const ctx = { agents: ["claude", "codex"], agentOf: (s: string) => (s === "abc" || s === "run" ? "codex" : undefined), ended: (s: string) => s === "abc" };
  it("asks for what each screen opens with", () => {
    expect(aheadFor("#/fleet", ctx)).toEqual([{ kind: "fleet" }]);
    expect(aheadFor("#/doctor", ctx)).toEqual([{ kind: "doctor" }]);
    expect(aheadFor("#/money", ctx)).toEqual([{ kind: "money", since: "today" }]);
    expect(aheadFor("#/routes", ctx)).toEqual([{ kind: "routes", agent: "claude" }, { kind: "routes", agent: "codex" }]);
    expect(aheadFor("#/start", ctx)[0]).toEqual({ kind: "doctor" });
  });
  it("a session row: its detail, its transcript and its agent's routes", () => {
    expect(aheadFor("#/sessions/abc", ctx)).toEqual([{ kind: "session", id: "abc" }, { kind: "events", id: "abc" }, { kind: "routes", agent: "codex" }]);
    expect(aheadFor("#/sessions", ctx)).toEqual([]);
    // a running session's log is always held: only its detail and routes
    expect(aheadFor("#/sessions/run", ctx)).toEqual([{ kind: "session", id: "run" }, { kind: "routes", agent: "codex" }]);
    expect(aheadFor("#/context/abc", ctx)).toEqual([]);
  });
});

const show = <T,>(use: () => { data: T | null }, text: (d: T) => string) => {
  const View = () => { const q = use(); return createElement("p", null, q.data ? text(q.data) : "skeleton"); };
  return renderToStaticMarkup(createElement(View));
};

describe("screens open on what is already held", () => {
  it("the Money screen's first paint is today's total the top bar already read", async () => {
    vi.stubGlobal("fetch", async (u: string) => ({ ok: true, json: async () => (u.includes("money") ? { charged: { total_usd: 4.5 } } : { agents: [] }) }) as Response);
    const got: unknown[] = [];
    refreshMoneyDocs((d) => got.push(d), () => undefined);
    await vi.waitFor(() => expect(got.length).toBe(1));
    expect(show(() => useMoney("today"), (d) => String(d.charged.total_usd))).toBe("<p>4.5</p>");
  });
  it("Start and Doctor share one answer of the checks", () => {
    queries.set(KEY.doctor, { summary: { agents_total: 9 } });
    expect(show(() => useDoctor(), (d) => String(d.summary.agents_total))).toBe("<p>9</p>");
  });
  it("a session's detail held from a fetch ahead is the first paint", () => {
    queries.set(KEY.session("s9"), { id: "s9", cwd: "/w" });
    expect(show(() => useSession("s9"), (d) => d.cwd)).toBe("<p>/w</p>");
    expect(show(() => useSession(null), (d) => d.cwd)).toBe("<p>skeleton</p>");
  });
});

describe("the Changes panel's re-reads", () => {
  const now = Date.parse("2026-11-16T12:00:00Z");
  it("re-reads a record behind the log while the session runs, at most 8 times", () => {
    expect(changesRetryDue(true, 0, null, now)).toBe(true);
    expect(changesRetryDue(true, 7, undefined, now)).toBe(true);
    expect(changesRetryDue(true, 8, null, now)).toBe(false);
    expect(changesRetryDue(false, 0, null, now)).toBe(false);
  });
  it("and moments after its end (the snapshot can land late), but not for a session that ended long ago", () => {
    expect(changesRetryDue(true, 2, "2026-11-16T11:59:50Z", now)).toBe(true);
    expect(changesRetryDue(true, 0, "2026-11-15T09:00:00Z", now)).toBe(false);
  });
});
