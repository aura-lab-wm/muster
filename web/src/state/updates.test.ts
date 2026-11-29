import { describe, expect, it } from "vitest";
import { updateChip } from "./updates";

describe("the update chip says restart only when a restart installs", () => {
  it("installed in place (the Linux AppImage): restart", () => {
    expect(updateChip("ready_to_restart", "0.9.1")).toEqual({ ready: true, label: "Restart v0.9.1", title: "Update v0.9.1 is installed: restart Partita to run it" });
  });
  it("only downloaded (a macOS bundle or a Windows installer): never restart", () => {
    const c = updateChip("downloaded", "v0.9.1");
    expect(c.ready).toBe(false);
    expect(c.label).toBe("v0.9.1 downloaded");
    expect(c.label + c.title).not.toMatch(/restart/i);
    expect(c.title).toMatch(/not installed/);
  });
  it("available and downloading", () => {
    expect(updateChip("available", "").label).toBe("Update available");
    expect(updateChip("downloading", "1.0.0").label).toBe("Downloading v1.0.0");
  });
});
