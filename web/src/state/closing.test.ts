import { describe, expect, it, vi } from "vitest";
import { closeSession } from "./closing";

describe("closeSession", () => {
  it.each(["error", "done", "exited"] as const)("sends nothing for a session that already ended (%s)", async (status) => {
    const close = vi.fn().mockResolvedValue({ ok: true });
    expect(await closeSession(close, { id: "s", status })).toBe("already-ended");
    expect(close).not.toHaveBeenCalled();
  });
  it("closes a live session", async () => {
    const close = vi.fn().mockResolvedValue({ ok: true });
    expect(await closeSession(close, { id: "s", status: "idle" })).toBe("closed");
    expect(close).toHaveBeenCalledWith("s");
  });
});
