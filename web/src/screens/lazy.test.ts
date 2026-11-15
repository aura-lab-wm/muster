import { describe, expect, it, vi } from "vitest";
import { retryable, ScreenBoundary } from "./lazy";

describe("retryable lazy screens", () => {
  it("a retry builds a new lazy component, so a rejected (cached) chunk import is tried again", () => {
    const load = vi.fn(() => Promise.reject(new Error("chunk failed")));
    const s = retryable(load as never);
    const first = s.get();
    expect(s.get()).toBe(first); // stable between renders: a render must not re-import
    s.retry();
    expect(s.get()).not.toBe(first); // the failed one is never reused
  });
});

describe("ScreenBoundary", () => {
  it("turns a thrown chunk error into the failed state instead of unmounting the app", () => {
    expect(ScreenBoundary.getDerivedStateFromError()).toEqual({ failed: true });
  });
});
