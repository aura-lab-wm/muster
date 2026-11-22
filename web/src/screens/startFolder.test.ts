import { describe, expect, it } from "vitest";
import { defaultFolder, isAbsolutePath, preselectChange, readPreselect, startFolder } from "./Start";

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

describe("defaultFolder", () => {
  it("is the folder the server found (the last session's, else home), never the server's own working folder", () => {
    expect(defaultFolder({ default_folder: "/Users/a/proj", home: "/Users/a/.aura-ai", cwd_default: "/dev/worktree" })).toBe("/Users/a/proj");
    expect(defaultFolder({ default_folder: "/Users/a", home: "/Users/a/.aura-ai", cwd_default: "/dev/worktree" })).toBe("/Users/a");
    expect(defaultFolder({ home: "/Users/a/.aura-ai", cwd_default: "/dev/worktree" })).toBe("/Users/a");
  });
});

describe("a link followed while Start is already open", () => {
  const link = (q: string) => readPreselect(`#/start${q}`);
  it("applies a new folder", () => {
    expect(preselectChange(link(""), link("?cwd=%2FUsers%2Fme%2Frepo"))).toEqual({ cwd: "/Users/me/repo", again: false });
    expect(preselectChange(link("?cwd=%2Fa"), link("?cwd=%2Fb")).cwd).toBe("/b");
  });
  it("ignores a folder that is the same as the last link's, relative, or missing", () => {
    expect(preselectChange(link("?cwd=%2Fa"), link("?cwd=%2Fa")).cwd).toBeUndefined();
    expect(preselectChange(link(""), link("?cwd=repo")).cwd).toBeUndefined();
    expect(preselectChange(link("?cwd=%2Fa"), link("")).cwd).toBeUndefined();
  });
  it("asks to take the agent, build and route again only when one of them changed", () => {
    expect(preselectChange(link("?agent=grok"), link("?agent=grok&cwd=%2Fa")).again).toBe(false);
    expect(preselectChange(link("?agent=grok"), link("?agent=codex")).again).toBe(true);
    expect(preselectChange(link("?agent=grok&build=b"), link("?agent=grok&build=c")).again).toBe(true);
    expect(preselectChange(link(""), link("?agent=grok&route=r")).again).toBe(true);
  });
});
