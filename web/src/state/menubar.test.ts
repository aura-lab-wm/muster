import { describe, expect, it } from "vitest";
import type { MusterEvent } from "../api/types";
import { initSession, reduceEvent, type SessionState } from "./events";
import { inboxOf } from "./inbox";
import { isCanonicalUuid, menubarModel, openHref, quitHref, quitLabel, shellKind } from "./menubar";
import type { SessionRow } from "./store";

const A = "0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6d";
const B = "7c1f0a52-3e44-4b0a-8f6e-0d2c9a1b7e10";
const C = "d3a9e0b4-5c21-4f77-a1b2-9e8d7c6b5a40";

const row = (id: string, o: Partial<SessionRow> = {}): SessionRow => ({
  id, agent: "grok", build: "default", route: "grok-4.7", label: "Grok · grok-4.7 · xAI plan", billing: "plan", status: "idle", needs_you: false,
  context: null, cost: null, started_at: "2026-11-15T10:00:00Z", turns: 1, title: `task ${id.slice(0, 2)}`, ...o,
});
const ask = (s: SessionState, id: string, t: number, options = ["allow_once", "reject_once"]): SessionState =>
  reduceEvent(s, { type: "permission_request", t, id, tool: "run", title: `rm ${id}`, options } as MusterEvent);

describe("menubar model", () => {
  const sessions = [
    row(A, { status: "waiting", needs_you: true, context: { used: 25_000, size: 100_000 } }),
    row(B, { status: "streaming", billing: "metered", context: { used: 90_000, size: 100_000 } }),
    row(C, { status: "done" }),
  ];
  const logs = { [A]: ask(ask(initSession(A), "p2", 200), "p1", 100), [B]: initSession(B), [C]: ask(initSession(C), "stale", 50) };
  const m = menubarModel(sessions, logs, (a) => (a === "grok" ? "Grok" : a));

  it("lists every open request of a live session, oldest first, and never an ended session's", () => {
    expect(m.requests.map((r) => r.request)).toEqual(["p1", "p2"]);
    expect(m.requests.every((r) => r.session === A)).toBe(true);
  });
  it("carries the agent, the session title and the request in code type", () => {
    const r = m.requests[0];
    expect(r).toMatchObject({ agent: "Grok", title: "task 0b", tool: "run", allowOnce: true });
    expect(r.target).toBe("rm p1");
    expect(r.reject).toEqual({ option: "reject_once", label: "Reject" });
  });
  it("offers Never allow only when Reject is not offered, and nothing when neither is", () => {
    const only = menubarModel([row(A, { needs_you: true, status: "waiting" })], { [A]: ask(initSession(A), "p", 1, ["allow_once", "reject_always"]) }, (a) => a);
    expect(only.requests[0].reject).toEqual({ option: "reject_always", label: "Never allow" });
    const none = menubarModel([row(A, { needs_you: true, status: "waiting" })], { [A]: ask(initSession(A), "p", 1, ["allow_always"]) }, (a) => a);
    expect(none.requests[0].allowOnce).toBe(false);
    expect(none.requests[0].reject).toBeNull();
  });
  it("lists the live sessions with their state, context and billing, and not the ended ones", () => {
    expect(m.live.map((l) => [l.id, l.state, l.attn])).toEqual([[A, "Needs you", true], [B, "Streaming", false]]);
    expect(m.live[0]).toMatchObject({ agent: "Grok", model: "grok-4.7", billing: "plan", ctx: 25 });
    expect(m.live[1].ctx).toBe(90);
  });
  it("is empty with nothing running", () => {
    const e = menubarModel([row(C, { status: "done" })], {}, (a) => a);
    expect(e).toEqual({ requests: [], live: [], quit: "Quit" });
  });
  it("names how many sessions Quit stops", () => {
    expect(quitLabel(0)).toBe("Quit");
    expect(quitLabel(1)).toBe("Quit (stops 1 session)");
    expect(quitLabel(2)).toBe("Quit (stops 2 sessions)");
    expect(m.quit).toBe("Quit (stops 2 sessions)");
  });
});

describe("where the popover's buttons go", () => {
  it("uses the exact shell paths in the desktop app", () => {
    expect(openHref("desktop")).toBe("/desktop/open");
    expect(openHref("desktop", { session: A })).toBe(`/desktop/open?session=${A}`);
    expect(openHref("desktop", { view: "start" })).toBe("/desktop/open?view=start");
    expect(quitHref("desktop")).toBe("/desktop/quit");
  });
  it("never puts a non-canonical id into a shell path", () => {
    expect(openHref("desktop", { session: A.toUpperCase() })).toBe("/desktop/open");
    expect(openHref("desktop", { session: "../x" })).toBe("/desktop/open");
    expect(isCanonicalUuid(A)).toBe(true);
    expect(isCanonicalUuid(`${A}&x=1`)).toBe(false);
  });
  it("uses the app's own routes in a browser, which has nothing to quit", () => {
    expect(openHref("browser")).toBe("/");
    expect(openHref("browser", { session: A })).toBe(`/#/sessions/${A}`);
    expect(openHref("browser", { view: "start" })).toBe("/#/start");
    expect(quitHref("browser")).toBeNull();
  });
  it("knows the desktop shell only by its fixed flag", () => {
    expect(shellKind({ __musterShell: "desktop" })).toBe("desktop");
    expect(shellKind({})).toBe("browser");
    expect(shellKind({ __musterShell: true })).toBe("browser");
  });
});

describe("menubarModel with the inbox given", () => {
  const sessions = [row(A, { status: "waiting", needs_you: true }), row(B, { status: "streaming" })];
  const logs = { [A]: ask(initSession(A), "p1", 100), [B]: initSession(B) };
  const display = (a: string) => a;

  it("is the same model as reading the requests from the logs", () => {
    const inbox = inboxOf(sessions, logs);
    expect(menubarModel(sessions, {}, display, inbox)).toEqual(menubarModel(sessions, logs, display));
  });
  it("follows the inbox it is given: an answered request is gone, a new one is there", () => {
    const one = inboxOf(sessions, logs);
    expect(menubarModel(sessions, {}, display, one).requests.map((r) => r.request)).toEqual(["p1"]);
    expect(menubarModel(sessions, {}, display, []).requests).toEqual([]);
    const more = inboxOf(sessions, { ...logs, [A]: ask(logs[A], "p2", 200) });
    expect(menubarModel(sessions, {}, display, more).requests.map((r) => r.request)).toEqual(["p1", "p2"]);
  });
});
