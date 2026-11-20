import { describe, expect, it } from "vitest";
import { buildDiffView, diffTexts, parseUnified, textsCache, unifiedCache, viewCache } from "./diff";

const U = "@@ -1,2 +1,2 @@\n one\n-two\n+three\n";

describe("diff parsing is cached on its input", () => {
  it("returns the same frozen result for the same unified diff, and a new one when the text changes", () => {
    const a = parseUnified(U);
    expect(parseUnified(U)).toBe(a);
    expect(Object.isFrozen(a.lines)).toBe(true);
    const b = parseUnified(U.replace("three", "four"));
    expect(b).not.toBe(a);
    expect(b.lines.find((l) => l.kind === "add")?.text).toBe("four");
    expect(a.lines.find((l) => l.kind === "add")?.text).toBe("three");
  });

  it("does not mix two text pairs whose concatenation is the same", () => {
    const a = diffTexts("ab", "c");
    const b = diffTexts("a", "bc");
    expect(a).not.toBe(b);
    expect(a.lines.some((l) => l.text === "ab")).toBe(true);
    expect(b.lines.some((l) => l.text === "bc")).toBe(true);
  });

  it("builds a view keyed on the path as well as the text, with counts", () => {
    const v = buildDiffView("/a.txt", { old: "one\ntwo", new: "one\nthree" });
    expect(buildDiffView("/a.txt", { old: "one\ntwo", new: "one\nthree" })).toBe(v);
    expect(buildDiffView("/b.txt", { old: "one\ntwo", new: "one\nthree" })).not.toBe(v);
    expect(v.added).toBe(1);
    expect(v.removed).toBe(1);
    expect(buildDiffView("/a.txt", { old: null, new: "x", unified: U }).added).toBe(1);
  });

  it("stays bounded: many different diffs do not grow the caches past their limits", () => {
    for (let i = 0; i < 600; i++) {
      parseUnified(`@@ -1 +1 @@\n-a${i}\n+b${i}\n`);
      diffTexts(`a${i}`, `b${i}`);
      buildDiffView("/p", { old: `a${i}`, new: `b${i}` });
    }
    for (const c of [unifiedCache, textsCache, viewCache]) {
      expect(c.size).toBeLessThanOrEqual(c.maxEntries);
      expect(c.weight).toBeLessThanOrEqual(c.maxChars);
    }
  });

  it("does not keep a huge diff, and still parses it correctly each time", () => {
    const big = "@@ -1 +1 @@\n" + "+line of added text\n".repeat(300_000);
    const a = parseUnified(big);
    expect(a.lines.length).toBe(300_000);
    expect(unifiedCache.get(big)).toBeUndefined();
  });
});
