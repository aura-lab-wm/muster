import { describe, expect, it, vi } from "vitest";
import { MAX_TOASTS, pushToast, TOAST_MS, ToastTimers, type Shown } from "./Toasts";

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

describe("identical toasts", () => {
  it("merge into the one on screen instead of stacking three 'Copied' rows", () => {
    let l: Shown[] = [];
    for (const id of [10, 11, 12]) l = pushToast(l, { id, text: "Copied session id" });
    expect(l).toHaveLength(1);
    expect(l[0].n).toBe(3);
    expect(l[0].id).toBe(10); // the row keeps its key
    expect(l[0].stamp).toBe(12); // its timer follows the latest notification
  });
  it("a merge revives a toast that was fading out and keeps different messages apart", () => {
    let l = pushToast([], { id: 1, text: "a" });
    l = pushToast(l, { id: 2, text: "b" });
    l = l.map((x) => (x.id === 1 ? { ...x, out: true } : x));
    l = pushToast(l, { id: 3, text: "a" });
    expect(l.map((t) => [t.text, t.n, !!t.out])).toEqual([["a", 2, false], ["b", 1, false]]);
  });
});

describe("ToastTimers", () => {
  it("leaves no entry behind once a toast has expired", () => {
    vi.useFakeTimers();
    const t = new ToastTimers();
    const ran: number[] = [];
    for (const k of [1, 2, 3]) t.set(k, 100, () => ran.push(k));
    expect(t.size).toBe(3);
    vi.advanceTimersByTime(100);
    expect(ran).toEqual([1, 2, 3]);
    expect(t.size).toBe(0); // the old code kept one id and timer array per notification until unmount
    vi.useRealTimers();
  });
  it("cancels and forgets the timers of evicted toasts", () => {
    vi.useFakeTimers();
    const t = new ToastTimers();
    let fired = 0;
    for (const k of [1, 2, 3]) t.set(k, 100, () => fired++);
    t.keep([3]);
    expect(t.size).toBe(1);
    vi.advanceTimersByTime(100);
    expect(fired).toBe(1);
    vi.useRealTimers();
  });
});
