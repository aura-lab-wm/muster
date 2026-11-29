import { describe, expect, it } from "vitest";
import type { MusterEvent } from "../api/types";
import { initSession, reduceEvent, type SessionState } from "./events";
import { inboxOf, pickShown, stepRequest } from "./inbox";

const ask = (s: SessionState, id: string, t: number): SessionState =>
  reduceEvent(s, { type: "permission_request", t, id, tool: "run", title: `cmd ${id}`, options: ["allow_once"] } as MusterEvent);

describe("needs-you inbox", () => {
  const logs = { a: ask(initSession("a"), "p1", 100), b: ask(ask(initSession("b"), "p1", 200), "p2", 300), gone: ask(initSession("gone"), "p9", 50) };
  const sessions = [{ id: "a", needs_you: true }, { id: "b", needs_you: true }, { id: "gone", needs_you: false }];
  const inbox = inboxOf(sessions, logs);

  it("lists every open request of a live session, oldest first, and not an ended session's", () => {
    expect(inbox.map((r) => `${r.session}:${r.perm.id}`)).toEqual(["a:p1", "b:p1", "b:p2"]);
  });
  it("shows the exact request chosen, so the second can be reached and answered", () => {
    expect(pickShown(inbox, { session: "b", perm: "p2" })?.index).toBe(2);
    expect(pickShown(inbox, { session: "b", perm: "p2" })?.req.perm.id).toBe("p2");
  });
  it("choosing a channel shows that session's first open request", () => {
    expect(pickShown(inbox, { session: "b" })?.req.perm.id).toBe("p1");
    expect(pickShown(inbox, { session: "b" })?.index).toBe(1);
  });
  it("falls back to the oldest when nothing, or something that is gone, is chosen", () => {
    expect(pickShown(inbox, null)?.index).toBe(0);
    expect(pickShown(inbox, { session: "zzz", perm: "x" })?.index).toBe(0);
    expect(pickShown([], null)).toBeNull();
  });
  it("steps through all of them and wraps", () => {
    expect(stepRequest(inbox, 0, 1)?.perm.id).toBe("p1");
    expect(stepRequest(inbox, 2, 1)?.session).toBe("a");
    expect(stepRequest(inbox, 0, -1)?.perm.id).toBe("p2");
  });
});
