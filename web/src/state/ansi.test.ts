import { describe, expect, it } from "vitest";
import { ansiCache, parseAnsi } from "./ansi";
import sample from "../fixtures/statusline-sample.json";

const text = (lines: ReturnType<typeof parseAnsi>) => lines.map((l) => l.map((s) => s.text).join("")).join("\n");
const E = "\u001b";

describe("ANSI renderer model", () => {
  it("keeps markup as plain text, never as elements", () => {
    const lines = parseAnsi('<img src=x onerror="alert(1)"><script>alert(2)</script>&amp;');
    expect(text(lines)).toBe('<img src=x onerror="alert(1)"><script>alert(2)</script>&amp;');
    // the model has only text and style fields: nothing can carry markup or an attribute string from the input
    for (const s of lines.flat()) expect(Object.keys(s).sort()).toEqual(["bold", "dim", "fg", "italic", "text", "underline"]);
  });

  it("strips OSC, cursor moves, erase, and other control sequences; keeps text and newlines", () => {
    const s = `a${E}]0;evil title\u0007b${E}]8;;http://x.test${E}\\c${E}[2Jd${E}[10;5He${E}[?25lf${E}(Bg\rh\u0000i\u007fj\nk`;
    expect(text(parseAnsi(s))).toBe("abcdefghij\nk");
  });

  it("drops an unterminated escape without eating later text past the sequence", () => {
    expect(text(parseAnsi(`x${E}[31`))).toBe("x");
    expect(text(parseAnsi(`x${E}]0;never ends`))).toBe("x");
    expect(text(parseAnsi(`x${E}`))).toBe("x");
  });

  it("reads 16, 256 and truecolor foregrounds", () => {
    const [a, b, c, d] = parseAnsi(`${E}[31mR${E}[92mG${E}[38;5;71mT${E}[38;2;40;200;70mX`)[0];
    expect(a.fg).toMatch(/^#[0-9a-f]{6}$/);
    expect(b.fg).toMatch(/^#[0-9a-f]{6}$/);
    expect(a.fg).not.toBe(b.fg);
    expect(c.fg).toBe("#5faf5f"); // 256-colour index 71
    expect(d.fg).toBe("#28c846");
  });

  it("clamps out-of-range colour parameters instead of emitting them", () => {
    const [a] = parseAnsi(`${E}[38;2;999;-5;1000mX`)[0];
    expect(a.fg).toBe("#ff00ff");
    const [b] = parseAnsi(`${E}[38;5;9999mY`)[0];
    expect(b.fg === null || /^#[0-9a-f]{6}$/.test(b.fg)).toBe(true);
  });

  it("applies bold, dim, italic, underline and resets them", () => {
    const l = parseAnsi(`${E}[1mB${E}[2mD${E}[3mI${E}[4mU${E}[22mn${E}[0mz`)[0];
    expect(l.map((s) => [s.bold, s.dim, s.italic, s.underline])).toEqual([
      [true, false, false, false], [true, true, false, false], [true, true, true, false], [true, true, true, true], [false, false, true, true], [false, false, false, false],
    ]);
  });

  it("an empty SGR is a reset, and a background code is ignored", () => {
    const l = parseAnsi(`${E}[31;1mA${E}[mB${E}[41mC`)[0];
    expect(l[0].fg).not.toBeNull();
    // the background code changes nothing drawn, so B and C stay one span
    expect(l).toHaveLength(2);
    expect(l[1]).toMatchObject({ text: "BC", fg: null, bold: false });
  });

  it("parses his real status line into two rows with colour", () => {
    const rows = parseAnsi(sample.ansi);
    expect(rows).toHaveLength(2);
    expect(text(rows)).toContain("aura-ai");
    expect(text(rows)).toContain("13%");
    expect(rows[0].some((s) => s.bold && s.fg)).toBe(true);
    expect(rows[1].some((s) => s.fg === "#47c83d")).toBe(true);
  });

  it("caps the input so a hostile stream cannot grow the page", () => {
    const rows = parseAnsi("x\n".repeat(100_000));
    expect(rows.length).toBeLessThanOrEqual(8);
  });
});

describe("ANSI parsing is cached on its input", () => {
  it("returns the same frozen rows for the same text, and fresh ones when the text changes", () => {
    const a = parseAnsi(`${E}[31mred${E}[0m ok`);
    expect(parseAnsi(`${E}[31mred${E}[0m ok`)).toBe(a);
    expect(Object.isFrozen(a)).toBe(true);
    const b = parseAnsi(`${E}[32mgreen${E}[0m ok`);
    expect(b).not.toBe(a);
    expect(text(b)).toBe("green ok");
    expect(text(a)).toBe("red ok");
  });

  it("stays within its bounds", () => {
    for (let i = 0; i < 400; i++) parseAnsi(`row ${i} ${"x".repeat(50)}`);
    expect(ansiCache.size).toBeLessThanOrEqual(ansiCache.maxEntries);
    expect(ansiCache.weight).toBeLessThanOrEqual(ansiCache.maxChars);
  });
});
