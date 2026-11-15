import { describe, expect, it } from "vitest";
import { resolveRecorded } from "./paths";

describe("resolveRecorded", () => {
  const rec = ["a.txt", "src/a.txt"];
  it("an absolute path under the session folder resolves to its exact recorded path", () => {
    expect(resolveRecorded("/repo/src/a.txt", "/repo", rec)).toBe("src/a.txt");
    expect(resolveRecorded("/repo/a.txt", "/repo", rec)).toBe("a.txt");
    expect(resolveRecorded("/repo/a.txt", "/repo/", rec)).toBe("a.txt");
  });
  it("never picks a suffix match", () => {
    expect(resolveRecorded("/other/src/a.txt", "/repo", rec)).toBeNull();
    expect(resolveRecorded("/work/a.txt", "/repo", rec)).toBeNull();
    expect(resolveRecorded("/repo/lib/a.txt", "/repo", rec)).toBeNull();
    expect(resolveRecorded("/repo/src/a.txt", "/repo", ["a.txt"])).toBeNull();
  });
  it("a relative path matches only itself", () => {
    expect(resolveRecorded("src/a.txt", "/repo", rec)).toBe("src/a.txt");
    expect(resolveRecorded("./a.txt", "/repo", rec)).toBe("a.txt");
    expect(resolveRecorded("a.txt", undefined, rec)).toBe("a.txt");
  });
  it("an absolute path with no known folder, or an ambiguous record, resolves to nothing", () => {
    expect(resolveRecorded("/repo/a.txt", undefined, rec)).toBeNull();
    expect(resolveRecorded("a.txt", "/repo", ["a.txt", "./a.txt"])).toBeNull();
  });
  it("handles Windows folders and the long-path prefix", () => {
    expect(resolveRecorded("C:\\repo\\src\\a.txt", "\\\\?\\C:\\repo", rec)).toBe("src/a.txt");
  });
});
