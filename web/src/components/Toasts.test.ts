import { describe, expect, it } from "vitest";
import { MAX_TOASTS, pushToast, TOAST_MS } from "./Toasts";

describe("pushToast", () => {
  it("stacks newest last and keeps at most the limit", () => {
    let l = pushToast([], { id: 1, text: "a" });
    l = pushToast(l, { id: 2, text: "b" });
    expect(l.map((t) => t.text)).toEqual(["a", "b"]);
    for (let i = 3; i <= 6; i++) l = pushToast(l, { id: i, text: String(i) });
    expect(l).toHaveLength(MAX_TOASTS);
    expect(l[l.length - 1].id).toBe(6);
    expect(l[0].id).toBe(6 - MAX_TOASTS + 1);
  });
  it("never adds the same id twice and returns the same list", () => {
    const l = pushToast([], { id: 1, text: "a" });
    expect(pushToast(l, { id: 1, text: "a" })).toBe(l);
  });
  it("a toast lives about four seconds", () => { expect(TOAST_MS).toBe(4200); });
});
