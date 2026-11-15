import { describe, expect, it } from "vitest";
import { isAbsolutePath, readPreselect, startFolder } from "./Start";

const DEFAULT = "/home/me/work";
/** What the field holds after following a "Start again" link. */
const after = (cwd: string) => startFolder(readPreselect(`#/start?agent=grok&route=r&cwd=${encodeURIComponent(cwd)}`).cwd, DEFAULT);

describe("Start again keeps the folder of the session on every platform", () => {
  it.each([
    ["/Users/me/Projects/aura-ai"],
    ["C:\\Users\\me\\repo"],
    ["c:/Users/me/repo"],
    ["\\\\server\\share\\repo"],
    ["\\\\?\\C:\\Users\\me\\repo"],
  ])("%s", (cwd) => {
    expect(isAbsolutePath(cwd)).toBe(true);
    expect(after(cwd)).toBe(cwd);
  });
  it.each([[""], ["repo"], ["..\\x"], ["C:repo"], ["\\x"], ["~/x"]])("a relative or odd value (%s) falls back to the default", (cwd) => {
    expect(after(cwd)).toBe(DEFAULT);
  });
  it("without a link it is the default", () => {
    expect(startFolder(undefined, DEFAULT)).toBe(DEFAULT);
  });
});
