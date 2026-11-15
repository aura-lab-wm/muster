import { afterEach, describe, expect, it } from "vitest";
import { answerRequest, hideRequest, isHidden, pendingWord, requestKey, showRequest, withoutHidden } from "./answered";
import type { Req } from "./inbox";

const req = (id: string, session = "s"): Req => ({ session, perm: { id, tool: "bash", title: "rm x", options: ["allow_once"], t: 0 } as unknown as Req["perm"] });
afterEach(() => { showRequest("s", "p1"); showRequest("s", "p2"); showRequest("t", "p1"); });

describe("withoutHidden", () => {
  it("drops hidden requests and keeps identity when nothing matches", () => {
    const inbox = [req("p1"), req("p2")];
    expect(withoutHidden(inbox, new Set())).toBe(inbox);
    expect(withoutHidden(inbox, new Set(["zz"]))).toBe(inbox);
    expect(withoutHidden(inbox, new Set([requestKey("s", "p1")])).map((r) => r.perm.id)).toEqual(["p2"]);
  });
  it("two sessions can share a request id: hiding one leaves the other", () => {
    const inbox = [req("p1", "s"), req("p1", "t")];
    expect(withoutHidden(inbox, new Set([requestKey("s", "p1")])).map((r) => r.session)).toEqual(["t"]);
    hideRequest("s", "p1");
    expect(isHidden("s", "p1")).toBe(true);
    expect(isHidden("t", "p1")).toBe(false);
  });
  it("hideRequest and showRequest toggle one id", () => {
    hideRequest("s", "p1");
    expect(isHidden("s", "p1")).toBe(true);
    expect(isHidden("s", "p2")).toBe(false);
    showRequest("s", "p1");
    expect(isHidden("s", "p1")).toBe(false);
  });
});

describe("answerRequest", () => {
  it("hides the request while the call is in flight and keeps it hidden once the server took the answer", async () => {
    let release!: () => void;
    const call = () => new Promise<void>((r) => { release = r; });
    const errors: string[] = [];
    const done = answerRequest(call, "s", "p1", "allow_once", (m) => errors.push(m));
    expect(isHidden("s", "p1")).toBe(true); // gone at once, before the server answers
    release();
    expect(await done).toBe(true);
    expect(isHidden("s", "p1")).toBe(true);
    expect(errors).toEqual([]);
  });
  it("restores the request and reports the error when the call fails", async () => {
    const errors: string[] = [];
    const ok = await answerRequest(() => Promise.reject(new Error("503 busy")), "s", "p2", "reject_once", (m) => errors.push(m));
    expect(ok).toBe(false);
    expect(errors).toEqual(["503 busy"]);
    expect(isHidden("s", "p2")).toBe(false);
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
