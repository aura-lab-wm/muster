// How wide a line of Geist Sans is, without a DOM: the advance widths of the bundled face, measured headless in
// Chromium (canvas measureText at 100px, 2026-11-19) for weights 400 and 600; 500 is their mean. Used to lay out
// the SVG labels of the Context window so no two of them collide, and by the tests that prove it.

const CH = " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~·×−≈→…";
const W400 = [25, 22, 36, 48, 65, 77, 62, 19, 31, 31, 44, 57, 20, 43, 20, 48, 67, 39, 62, 61, 64, 63, 62, 59, 60, 62, 29, 29, 55, 66, 55, 57, 91, 67, 68, 70, 70, 60, 59, 71, 70, 27, 60, 65, 58, 88, 74, 75, 65, 74, 67, 65, 58, 69, 67, 91, 63, 63, 54, 34, 48, 34, 40, 56, 25, 58, 60, 55, 60, 57, 40, 60, 58, 25, 26, 59, 28, 88, 58, 58, 60, 60, 38, 53, 40, 58, 54, 82, 59, 54, 55, 42, 26, 42, 54, 20, 49, 57, 54, 81, 57];
const W600 = [24, 24, 38, 55, 67, 82, 68, 20, 34, 34, 43, 56, 23, 42, 23, 51, 69, 43, 64, 64, 67, 66, 65, 59, 65, 65, 30, 30, 54, 64, 55, 59, 95, 72, 70, 72, 71, 62, 60, 73, 71, 29, 62, 69, 59, 90, 75, 77, 67, 76, 69, 67, 61, 70, 72, 97, 69, 67, 58, 37, 51, 37, 41, 57, 26, 61, 62, 59, 62, 60, 43, 62, 60, 27, 31, 63, 31, 89, 60, 61, 62, 62, 41, 56, 43, 60, 59, 84, 63, 57, 58, 43, 29, 43, 53, 23, 50, 56, 53, 80, 66];
const index = new Map([...CH].map((c, i) => [c, i]));

/** Width in px of `text` at `size` px. `track` is letter-spacing in em; `caps` upper-cases first (CSS text-transform). */
export function textWidth(text: string, size: number, weight = 400, track = 0, caps = false): number {
  const s = caps ? text.toUpperCase() : text;
  const heavy = weight >= 600 ? 1 : weight <= 400 ? 0 : 0.5;
  let em = 0;
  for (const c of s) {
    const i = index.get(c);
    const w = i == null ? 0.6 : (W400[i] * (1 - heavy) + W600[i] * heavy) / 100;
    // digits are drawn tabular in the figures: never narrower than the widest one
    em += (c >= "0" && c <= "9" ? Math.max(w, 0.56) : w) + track;
  }
  return em * size;
}
