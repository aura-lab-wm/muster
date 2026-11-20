import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { StatusLineView } from "../api/types";
import { captionCommand, colsFor, createStatusPoller, sameStatusView } from "./statusline";

const view = (o: Partial<StatusLineView> = {}): StatusLineView => ({ supported: true, reason: null, command: "python3 ~/.claude/tools/toolkit.py statusline", refresh_ms: 1000, ansi: "ok", error: null, t: 1, ...o });
const flush = async () => { for (let i = 0; i < 5; i++) await Promise.resolve(); };

describe("status line poller", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("polls every refresh_ms (at least 300 ms) while visible", async () => {
    const load = vi.fn(async () => view({ refresh_ms: 50 }));
    const p = createStatusPoller({ load, onView: () => undefined, onError: () => undefined, isVisible: () => true });
    p.start(); await flush();
    expect(load).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(290); expect(load).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(20); expect(load).toHaveBeenCalledTimes(2);
    p.stop();
  });

  it("pauses while hidden and resumes when it is shown again", async () => {
    let shown = true;
    const load = vi.fn(async () => view());
    const p = createStatusPoller({ load, onView: () => undefined, onError: () => undefined, isVisible: () => shown });
    p.start(); await flush();
    shown = false;
    await vi.advanceTimersByTimeAsync(5000);
    expect(load).toHaveBeenCalledTimes(1);
    shown = true; p.poke(); await flush();
    expect(load).toHaveBeenCalledTimes(2);
    p.stop();
  });

  it("keeps one request in flight at most", async () => {
    let release: (v: StatusLineView) => void = () => undefined;
    const load = vi.fn(() => new Promise<StatusLineView>((r) => { release = r; }));
    const p = createStatusPoller({ load, onView: () => undefined, onError: () => undefined, isVisible: () => true });
    p.start(); p.poke(); p.poke(); await vi.advanceTimersByTimeAsync(10_000);
    expect(load).toHaveBeenCalledTimes(1);
    release(view()); await flush();
    await vi.advanceTimersByTimeAsync(1000);
    expect(load).toHaveBeenCalledTimes(2);
    p.stop();
  });

  it("stop() ends polling, even for a request that answers later", async () => {
    let release: (v: StatusLineView) => void = () => undefined;
    const load = vi.fn(() => new Promise<StatusLineView>((r) => { release = r; }));
    const onView = vi.fn();
    const p = createStatusPoller({ load, onView, onError: () => undefined, isVisible: () => true });
    p.start(); p.stop(); release(view()); await flush();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(load).toHaveBeenCalledTimes(1);
    expect(onView).not.toHaveBeenCalled();
  });

  it("an unsupported answer stops the polling; an error keeps going, slower", async () => {
    const load = vi.fn().mockResolvedValueOnce(view({ supported: false })).mockResolvedValue(view());
    const p = createStatusPoller({ load, onView: () => undefined, onError: () => undefined, isVisible: () => true });
    p.start(); await flush(); await vi.advanceTimersByTimeAsync(20_000);
    expect(load).toHaveBeenCalledTimes(1);

    const bad = vi.fn().mockRejectedValue(new Error("boom"));
    const onError = vi.fn();
    const q = createStatusPoller({ load: bad, onView: () => undefined, onError, isVisible: () => true });
    q.start(); await flush(); expect(onError).toHaveBeenCalledWith("boom");
    await vi.advanceTimersByTimeAsync(1100); expect(bad.mock.calls.length).toBeLessThanOrEqual(2);
    await vi.advanceTimersByTimeAsync(10_000); expect(bad.mock.calls.length).toBeGreaterThan(1);
    q.stop(); p.stop();
  });
});

describe("status line strip helpers", () => {
  it("shortens the command for the caption", () => {
    expect(captionCommand("python3 ~/.claude/tools/toolkit.py statusline")).toBe("toolkit.py statusline");
    expect(captionCommand("~/.claude/statusline.sh")).toBe("statusline.sh");
    expect(captionCommand(null)).toBe("");
  });
  it("asks for columns that fit, in steps, inside the server's 40..400", () => {
    expect(colsFor(10)).toBe(40);
    expect(colsFor(9999)).toBe(400);
    expect(colsFor(1000)).toBe(colsFor(1004));
  });
});

describe("sameStatusView", () => {
  it("is the same view when only the clock moved, so a poll that brings nothing new renders nothing", () => {
    expect(sameStatusView(view({ t: 1 }), view({ t: 2 }))).toBe(true);
  });
  it("is a new view when the line, the error, the command or the pace changed (stale text never stays)", () => {
    const a = view();
    expect(sameStatusView(null, a)).toBe(false);
    expect(sameStatusView(a, view({ ansi: "other" }))).toBe(false);
    expect(sameStatusView(a, view({ error: "boom" }))).toBe(false);
    expect(sameStatusView(a, view({ command: "x" }))).toBe(false);
    expect(sameStatusView(a, view({ refresh_ms: 2000 }))).toBe(false);
    expect(sameStatusView(a, view({ supported: false, reason: "no" }))).toBe(false);
  });
});
