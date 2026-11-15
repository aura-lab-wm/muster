import { afterEach, describe, expect, it } from "vitest";
import { answerRequest, answeringSessions, hideRequest, isHidden, pendingKeys, pendingWord, requestKey, retireResolved, showRequest, withoutHidden } from "./answered";
import type { Req } from "./inbox";

const req = (id: string, session = "s", t = 0): Req => ({ session, perm: { id, tool: "bash", title: "rm x", options: ["allow_once"], t } as unknown as Req["perm"] });
afterEach(() => { retireResolved(new Set()); });

describe("withoutHidden", () => {
  it("drops hidden requests and keeps identity when nothing matches", () => {
    const inbox = [req("p1"), req("p2")];
    expect(withoutHidden(inbox, new Set())).toBe(inbox);
    expect(withoutHidden(inbox, new Set(["zz"]))).toBe(inbox);
    expect(withoutHidden(inbox, new Set([requestKey("s", "p1", 0)])).map((r) => r.perm.id)).toEqual(["p2"]);
  });
  it("two sessions can share a request id: hiding one leaves the other", () => {
    const inbox = [req("p1", "s"), req("p1", "t")];
    expect(withoutHidden(inbox, new Set([requestKey("s", "p1", 0)])).map((r) => r.session)).toEqual(["t"]);
    hideRequest("s", "p1", 0);
    expect(isHidden("s", "p1", 0)).toBe(true);
    expect(isHidden("t", "p1", 0)).toBe(false);
  });
  it("hideRequest and showRequest toggle one id", () => {
    hideRequest("s", "p1", 0);
    expect(isHidden("s", "p1", 0)).toBe(true);
    expect(isHidden("s", "p2", 0)).toBe(false);
    showRequest("s", "p1", 0);
    expect(isHidden("s", "p1", 0)).toBe(false);
  });
});

describe("answerRequest", () => {
  it("hides the request while the call is in flight and keeps it hidden once the server took the answer", async () => {
    let release!: () => void;
    const call = () => new Promise<void>((r) => { release = r; });
    const errors: string[] = [];
    const done = answerRequest(call, "s", "p1", 0, "allow_once", (m) => errors.push(m));
    expect(isHidden("s", "p1", 0)).toBe(true); // gone at once, before the server answers
    release();
    expect(await done).toBe(true);
    expect(isHidden("s", "p1", 0)).toBe(true);
    expect(errors).toEqual([]);
  });
  it("restores the request and reports the error when the call fails", async () => {
    const errors: string[] = [];
    const ok = await answerRequest(() => Promise.reject(new Error("503 busy")), "s", "p2", 0, "reject_once", (m) => errors.push(m));
    expect(ok).toBe(false);
    expect(errors).toEqual(["503 busy"]);
    expect(isHidden("s", "p2", 0)).toBe(false);
  });
});

describe("pendingWord", () => {
  it("names what is happening", () => {
    expect(pendingWord("allow_once")).toBe("Allowing…");
    expect(pendingWord("allow_always")).toBe("Allowing…");
    expect(pendingWord("reject_once")).toBe("Rejecting…");
    expect(pendingWord("reject_always")).toBe("Rejecting…");
  });
});

describe("a reused request id", () => {
  it("shows a later request that reuses an answered id (the permedit fixture reuses perm-1 each turn)", () => {
    hideRequest("s", "perm-1", 100); // answered on turn 1
    const turn2 = [req("perm-1", "s", 900)]; // raised again on turn 2, same id
    expect(withoutHidden(turn2, new Set([requestKey("s", "perm-1", 100)])).map((r) => r.perm.t)).toEqual([900]);
    expect(isHidden("s", "perm-1", 900)).toBe(false);
  });
  it("retires the entry once the request is no longer pending, and keeps one still pending", () => {
    hideRequest("s", "perm-1", 100);
    hideRequest("s", "perm-2", 150);
    retireResolved(pendingKeys({ s: { pending: [{ id: "perm-2", t: 150 }] } }));
    expect(isHidden("s", "perm-1", 100)).toBe(false);
    expect(isHidden("s", "perm-2", 150)).toBe(true);
  });
});

describe("answeringSessions", () => {
  it("names the sessions whose every open request was answered, not ones with another still open", () => {
    const inbox = [req("a", "s", 1), req("b", "t", 2), req("c", "t", 3)];
    const hidden = new Set([requestKey("s", "a", 1), requestKey("t", "b", 2)]);
    expect([...answeringSessions(inbox, hidden)]).toEqual(["s"]);
    expect(answeringSessions(inbox, new Set()).size).toBe(0);
  });
});
