import { describe, expect, it, vi } from "vitest";
import { isLazyName, preloadScreen, retryable, ScreenBoundary, screenLoaded } from "./lazy";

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

describe("preloadScreen", () => {
  it("knows the heavy screens and ignores the ones that ship in the first chunk", () => {
    expect(isLazyName("routes")).toBe(true);
    expect(isLazyName("sessions")).toBe(false);
    expect(isLazyName("toString")).toBe(false);
    expect(() => preloadScreen("sessions")).not.toThrow();
    expect(() => preloadScreen("constructor")).not.toThrow();
  });
  it("fetches a screen's chunk once and then holds it, so a render finds it without suspending", async () => {
    expect(screenLoaded("doctor")).toBe(false);
    preloadScreen("doctor");
    preloadScreen("doctor"); // a second hover while the first is in flight asks for nothing more
    await vi.waitFor(() => expect(screenLoaded("doctor")).toBe(true));
    preloadScreen("doctor");
    expect(screenLoaded("doctor")).toBe(true);
  });
});
