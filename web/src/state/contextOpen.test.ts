import { describe, expect, it, vi } from "vitest";
import { contextOpener } from "./contextOpen";

const ID = "0b7d6c1e-8a3f-4c52-9d10-1f2e3a4b5c6d";

describe("the Context button", () => {
  it("navigates the desktop shell to its exact path", () => {
    const assign = vi.fn(); const open = vi.fn();
    contextOpener("desktop", { assign, open })(ID);
    expect(assign).toHaveBeenCalledWith(`/desktop/context?session=${ID}`);
    expect(open).not.toHaveBeenCalled();
  });
  it("opens a named popup window in a browser", () => {
    const assign = vi.fn(); const open = vi.fn();
    contextOpener("browser", { assign, open })(ID);
    expect(open).toHaveBeenCalledWith(`/#/context/${ID}`, `muster-context-${ID}`, "popup,width=1280,height=860");
    expect(assign).not.toHaveBeenCalled();
  });
  it("never sends a non-UUID id to the shell: it falls back to the browser window", () => {
    const assign = vi.fn(); const open = vi.fn();
    contextOpener("desktop", { assign, open })("../x");
    expect(assign).not.toHaveBeenCalled();
    expect(open).toHaveBeenCalledTimes(1);
    expect(open.mock.calls[0][0]).toBe(`/#/context/${encodeURIComponent("../x")}`);
  });
});
