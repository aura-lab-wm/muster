import { describe, expect, it, vi } from "vitest";
import { closeSession } from "./closing";

describe("closeSession", () => {
  it.each(["done", "exited"] as const)("sends nothing for a session whose process is gone (%s)", async (status) => {
    const close = vi.fn().mockResolvedValue({ ok: true });
    expect(await closeSession(close, { id: "s", status })).toBe("already-ended");
    expect(close).not.toHaveBeenCalled();
  });
  it("still sends close for an errored session: its process may be running", async () => {
    const close = vi.fn().mockResolvedValue({ ok: true });
    expect(await closeSession(close, { id: "s", status: "error" })).toBe("closed");
    expect(close).toHaveBeenCalledWith("s");
  });
  it("closes a live session", async () => {
    const close = vi.fn().mockResolvedValue({ ok: true });
    expect(await closeSession(close, { id: "s", status: "idle" })).toBe("closed");
    expect(close).toHaveBeenCalledWith("s");
  });
  it("reads a session the server no longer has as already ended", async () => {
    const close = vi.fn().mockRejectedValue(Object.assign(new Error("gone"), { status: 404 }));
    expect(await closeSession(close, { id: "s", status: "error" })).toBe("already-ended");
  });
});
