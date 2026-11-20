// How wide a line of Fira Sans is, without a DOM: the advance widths of the bundled face, measured headless in
// Chromium (canvas measureText at 100px, 2026-11-16) for weights 400 and 600; 500 is their mean. Used to lay out
// the SVG labels of the Context window so no two of them collide, and by the tests that prove it.

const CH = " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`abcdefghijklmnopqrstuvwxyz{|}~·×−≈→…";
const W400 = [27, 24, 40, 52, 53, 83, 73, 22, 32, 32, 44, 50, 24, 40, 24, 52, 56, 43, 50, 50, 53, 50, 53, 44, 55, 53, 24, 24, 50, 50, 50, 46, 102, 57, 61, 56, 64, 54, 49, 63, 68, 30, 31, 59, 50, 78, 68, 69, 58, 69, 61, 55, 52, 66, 56, 83, 54, 55, 52, 32, 52, 32, 54, 52, 30, 54, 59, 48, 60, 55, 34, 52, 59, 28, 28, 51, 29, 86, 59, 58, 59, 60, 39, 47, 36, 58, 49, 72, 49, 49, 44, 32, 40, 32, 49, 24, 50, 50, 55, 100, 74];
const W600 = [24, 24, 43, 55, 55, 85, 75, 23, 32, 32, 45, 52, 24, 41, 24, 52, 58, 46, 51, 52, 56, 53, 56, 46, 57, 55, 24, 24, 51, 51, 51, 48, 102, 59, 62, 57, 65, 53, 49, 64, 67, 29, 31, 62, 51, 78, 67, 69, 60, 69, 61, 57, 53, 65, 57, 84, 57, 58, 54, 32, 52, 32, 55, 52, 33, 55, 60, 48, 60, 55, 35, 54, 58, 28, 28, 54, 30, 85, 58, 58, 60, 60, 40, 48, 38, 57, 51, 74, 51, 51, 45, 32, 38, 32, 51, 24, 51, 51, 55, 100, 73];
const index = new Map([...CH].map((c, i) => [c, i]));
const MAX_CACHE = 2000;
const widthCache = new Map<string, number>();

/** Width in px of `text` at `size` px. `track` is letter-spacing in em; `caps` upper-cases first (CSS text-transform). */
export function textWidth(text: string, size: number, weight = 400, track = 0, caps = false): number {
  const heavy = weight >= 600 ? 1 : weight <= 400 ? 0 : 0.5;
  const key = track === 0 && !caps ? `${heavy}:${size}:${text}` : `${heavy}:${size}:${track}:${caps ? 1 : 0}:${text}`;
  const hit = widthCache.get(key);
  if (hit !== undefined) return hit;
  const s = caps ? text.toUpperCase() : text;
  let em = 0;
  for (const c of s) {
    const i = index.get(c);
    const w = i == null ? 0.6 : (W400[i] * (1 - heavy) + W600[i] * heavy) / 100;
    // digits are drawn tabular in the figures: never narrower than the widest one
    em += (c >= "0" && c <= "9" ? Math.max(w, 0.56) : w) + track;
  }
  const px = em * size;
  if (widthCache.size >= MAX_CACHE) {
    const oldest = widthCache.keys().next().value;
    if (oldest !== undefined) widthCache.delete(oldest);
  }
  widthCache.set(key, px);
  return px;
}
