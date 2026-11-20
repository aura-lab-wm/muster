// Drawing geometry shared by the core sample (state/coreGeometry.ts) and the over-time chart, as pure functions. Every
// label is placed with its measured width (state/textWidth.ts), so the tests can prove no two of them collide at any
// height, for any agent, before a pixel is drawn.
import type { ContextPoint } from "../api/types";
import { tokens } from "../format";
import { MAX_TOKENS, type Trim } from "./contextModel";
import { textWidth } from "./textWidth";

export interface TextItem {
  id: string; text: string; x: number; y: number; size: number; weight: number; anchor: "start" | "middle" | "end";
  track?: number; caps?: boolean; rotate?: boolean;
  /** Drawn in the code face (Menlo: every glyph 0.602 em). */
  mono?: boolean;
  /** The CSS class the page draws it with. */
  cls?: string;
}
export interface Rect { x: number; y: number; w: number; h: number }

const ASC = 0.76, DESC = 0.2;

/** Width of a line in Menlo (monospaced: 0.602 em a glyph). */
export const monoWidth = (text: string, size: number): number => [...text].length * 0.602 * size;

/** The box a text item covers. y is its baseline; a rotated item is turned -90° around (x, y - 4). */
export function textBox(t: TextItem): Rect {
  const w = t.mono ? monoWidth(t.text, t.size) : textWidth(t.text, t.size, t.weight, t.track ?? 0, t.caps);
  const asc = t.size * ASC, desc = t.size * DESC;
  const x0 = t.anchor === "start" ? t.x : t.anchor === "end" ? t.x - w : t.x - w / 2;
  if (!t.rotate) return { x: x0, y: t.y - asc, w, h: asc + desc };
  const cy = t.y - 4;
  return { x: t.x + 4 - asc, y: cy - w / 2, w: asc + desc, h: w };
}

/** Every pair of items whose boxes overlap by more than `pad` px both ways. */
export function collisions(items: TextItem[], pad = 0.5): string[] {
  const out: string[] = [];
  const b = items.map(textBox);
  for (let i = 0; i < b.length; i++) for (let j = i + 1; j < b.length; j++) {
    const ox = Math.min(b[i].x + b[i].w, b[j].x + b[j].w) - Math.max(b[i].x, b[j].x);
    const oy = Math.min(b[i].y + b[i].h, b[j].y + b[j].h) - Math.max(b[i].y, b[j].y);
    if (ox > pad && oy > pad) out.push(`${items[i].text} × ${items[j].text}`);
  }
  return out;
}

/** Fast O(N) check whether `candidate` overlaps any item in `existing` by more than `pad` px both ways. */
export function hasCollisionWith(candidate: TextItem, existing: TextItem[], pad = 0.5): boolean {
  const cb = textBox(candidate);
  for (let i = 0; i < existing.length; i++) {
    const b = textBox(existing[i]);
    const ox = Math.min(cb.x + cb.w, b.x + b.w) - Math.max(cb.x, b.x);
    const oy = Math.min(cb.y + cb.h, b.y + b.h) - Math.max(cb.y, b.y);
    if (ox > pad && oy > pad) return true;
  }
  return false;
}

/** `text` cut with an ellipsis to fit `maxW` px. A name of any length costs the same: no glyph is narrower than
 *  0.2 em, so nothing past maxW / (0.2 × size) characters can show; the cut is then found by bisection. */
export function fit(text: string, maxW: number, size: number, weight = 400): string {
  const cap = Math.max(1, Math.ceil(maxW / (0.2 * size)) + 1);
  const t = text.length > cap ? text.slice(0, cap) : text;
  if (t === text && textWidth(text, size, weight) <= maxW) return text;
  let lo = 0, hi = t.length; // the longest prefix whose "prefix…" fits
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (textWidth(`${t.slice(0, mid)}…`, size, weight) <= maxW) lo = mid; else hi = mid - 1;
  }
  return `${t.slice(0, Math.max(lo, 1)).trimEnd()}…`;
}

const NAME = 12, SMALL = 11;

// ---- the growth chart -------------------------------------------------------------------------------------------

/** Ticks from 0 to the first round value at least 4% above `max`, in steps of 1, 2, 2.5 or 5 × 10^n, at most 5 steps. */
export function chartTicks(max0: number): number[] {
  const max = typeof max0 === "number" && Number.isFinite(max0) && max0 > 0 ? Math.min(max0, MAX_TOKENS) : 0;
  if (max <= 0) return [0, 1];
  const m = max * 1.04;
  let mag = 10 ** Math.floor(Math.log10(m / 5));
  for (let guard = 0; guard < 4; guard++, mag *= 10) {
    for (const k of [1, 2, 2.5, 5]) {
      const step = k * mag;
      const n = Math.ceil(m / step - 1e-9);
      if (n <= 5) return Array.from({ length: n + 1 }, (_, i) => i * step);
    }
  }
  return [0, m];
}

export interface GrowthGeom {
  texts: TextItem[];
  /** The share of the plot's width the line covers, 0..1. */
  coverage: number;
  top: number;
  plot: { l: number; r: number; t: number; b: number };
  grid: number[];
  line: string;
  area: string;
  cache: string;
  last: { x: number; y: number } | null;
  trims: { x: number; y: number; y0: number }[];
  /** One band per turn behind its points (every other one tinted), so a turn's calls read as one numbered layer. */
  bands: { x1: number; x2: number; turn: number; alt: boolean }[];
  /** The agent's compaction line, when it is within reach of the data (else null: the scale stays the data's). */
  limitY: number | null;
  /** Falls of the total that were not trims: the agent compacted. */
  compactions: { x: number; y: number; y0: number }[];
}

/** Draw the compaction line on the chart when the data has reached at least this share of it. */
const LIMIT_REACH = 0.5;

/**
 * The growth chart: context total (line + area) and cache read (dashed) per point. One point already draws the line
 * across the chart (the context held that size from turn 1 until now). Points can be per turn or per model call; the
 * x axis names turns, each once.
 */
export function growthGeometry(s: ContextPoint[], trims: Trim[], W0: number, H: number, threshold: number | null = null): GrowthGeom {
  const W = Math.max(W0, 240);
  const texts: TextItem[] = [];
  const peak0 = s.reduce((a, p) => Math.max(a, p.total, p.cache_read ?? 0), 0);
  const showLimit = threshold != null && threshold > 0 && peak0 >= threshold * LIMIT_REACH;
  const peak = showLimit ? Math.max(peak0, threshold) : peak0;
  const ticks = chartTicks(peak);
  const top = ticks[ticks.length - 1];
  const labels = ticks.map((t) => (t === 0 ? "0" : tokens(t)));
  const pl = Math.ceil(Math.max(...labels.map((l) => textWidth(l, SMALL, 400)))) + 12, pr = 10, pt = 22, pb = 20;
  const plot = { l: pl, r: W - pr, t: pt, b: H - pb };
  const y = (v: number) => plot.t + (1 - Math.min(v, top) / top) * (plot.b - plot.t);
  const n = s.length;
  const x = (i: number) => (n <= 1 ? plot.l : plot.l + (i / (n - 1)) * (plot.r - plot.l));
  // no point yet: a bare baseline, no scale to read
  if (n === 0) return { texts, coverage: 0, top, plot, grid: [plot.b], line: "", area: "", cache: "", last: null, trims: [], bands: [], limitY: null, compactions: [] };
  // a short chart labels every k-th tick (0 and the top always), so two labels are never closer than a line
  const room = Math.max(1, Math.floor((plot.b - plot.t) / 15));
  const every = Math.max(1, Math.ceil((ticks.length - 1) / room));
  const shownTicks = ticks.map((t, i) => [t, i] as const).filter(([, i]) => i % every === 0 || i === ticks.length - 1).filter(([, i], k, arr) => !(i !== ticks.length - 1 && k === arr.length - 2 && arr.length > 1 && (ticks.length - 1 - i) < every));
  shownTicks.forEach(([t, i]) => texts.push({ id: `y${i}`, text: labels[i], x: pl - 8, y: y(t) + 4, size: SMALL, weight: 400, anchor: "end", cls: "t3" }));

  // one point: the size the context has held since that turn, drawn to "now"
  const pts = n === 1 ? [{ x: plot.l, p: s[0] }, { x: plot.r, p: s[0] }] : s.map((p, i) => ({ x: x(i), p }));
  const line = pts.map((q, i) => `${i ? "L" : "M"}${q.x.toFixed(1)},${y(q.p.total).toFixed(1)}`).join(" ");
  const area = `${line} L${pts[pts.length - 1].x.toFixed(1)},${plot.b} L${pts[0].x.toFixed(1)},${plot.b} Z`;
  let cache = "";
  pts.forEach((q, i) => { if (q.p.cache_read != null) cache += `${i === 0 || pts[i - 1].p.cache_read == null ? "M" : "L"}${q.x.toFixed(1)},${y(q.p.cache_read).toFixed(1)} `; });
  const lastQ = pts[pts.length - 1];
  const last = { x: lastQ.x, y: y(lastQ.p.total) };

  // x labels: where each turn starts; as many as fit, first and last kept
  const placed: TextItem[] = [];
  const yTexts = texts.filter((q) => q.id.startsWith("y"));
  const yValid = collisions(yTexts).length === 0;
  const tryPlace = (t: TextItem) => { if (yValid && !hasCollisionWith(t, placed) && !hasCollisionWith(t, yTexts)) { placed.push(t); return true; } return false; };
  const xb = H - 4;
  if (n === 1) {
    tryPlace({ id: "x0", text: `turn ${s[0].turn}`, x: plot.l, y: xb, size: SMALL, weight: 400, anchor: "start", cls: "t3" });
    tryPlace({ id: "x1", text: "now", x: plot.r, y: xb, size: SMALL, weight: 400, anchor: "end", cls: "t3" });
  } else {
    const starts = s.map((p, i) => (i === 0 || p.turn !== s[i - 1].turn ? i : -1)).filter((i) => i >= 0);
    const cap = Math.max(2, Math.floor((plot.r - plot.l) / 64));
    const step = Math.max(1, Math.ceil(starts.length / cap));
    const pick = starts.filter((_, k) => k % step === 0);
    const lastStart = starts[starts.length - 1];
    if (!pick.includes(lastStart)) pick.push(lastStart);
    const mk = (i: number, k: number): TextItem => {
      const anchor = k === 0 ? "start" : x(i) > plot.r - 20 ? "end" : "middle";
      return { id: `x${i}`, text: k === 0 ? `turn ${s[i].turn}` : String(s[i].turn), x: x(i), y: xb, size: SMALL, weight: 400, anchor, cls: "t3" };
    };
    // the last first, so it wins over a crowded neighbour
    tryPlace(mk(pick[0], 0));
    if (pick.length > 1) tryPlace(mk(pick[pick.length - 1], 1));
    pick.slice(1, -1).forEach((i) => tryPlace(mk(i, 1)));
    placed.sort((a, b) => a.x - b.x);
  }
  texts.push(...placed);

  // the value at the end of the line, then the trims that still fit
  const lv: TextItem = { id: "last", text: tokens(lastQ.p.total), x: last.x - 8, y: last.y - 8 < plot.t + 10 ? last.y + 17 : last.y - 8, size: NAME, weight: 600, anchor: "end", cls: "tb" };
  texts.push(lv);
  const tm: GrowthGeom["trims"] = [];
  for (const t of trims) {
    // the trim's own point (a turn has a point per API call); its turn's trimmed point otherwise
    const i = t.at != null && t.at >= 0 && t.at < s.length && s[t.at].trimmed ? t.at : s.findIndex((p) => p.turn === t.turn && p.trimmed);
    if (i < 0 || n < 2) continue;
    const prev = i > 0 ? s[i - 1].total : t.total + t.drop;
    const tx = x(i), ty = y(t.total), y0 = y(prev);
    tm.push({ x: tx, y: ty, y0 });
    const label: TextItem = { id: `trim${i}`, text: `trim −${tokens(t.drop)}`, x: Math.max(plot.l + 30, Math.min(plot.r - 30, tx)), y: Math.max(SMALL, Math.min(y0, ty) - 6), size: SMALL, weight: 400, anchor: "middle", cls: "t2" };
    if (collisions([...texts, label]).length === 0) texts.push(label);
  }
  // the turn bands: each turn from halfway before its first point to halfway after its last
  const bands: GrowthGeom["bands"] = [];
  if (n > 1) {
    const half = (plot.r - plot.l) / (n - 1) / 2;
    let i0 = 0;
    for (let i = 1; i <= n; i++) {
      if (i === n || s[i].turn !== s[i0].turn) {
        bands.push({ x1: Math.max(plot.l, x(i0) - half), x2: Math.min(plot.r, x(i - 1) + half), turn: s[i0].turn, alt: bands.length % 2 === 1 });
        i0 = i;
      }
    }
  } else bands.push({ x1: plot.l, x2: plot.r, turn: s[0].turn, alt: false });
  // compactions: a fall not flagged as a trim
  const compactions: GrowthGeom["compactions"] = [];
  for (let i = 1; i < n; i++) if (s[i].total < s[i - 1].total && !s[i].trimmed) compactions.push({ x: x(i), y: y(s[i].total), y0: y(s[i - 1].total) });
  const limitY = showLimit ? y(threshold!) : null;
  const coverage = (pts[pts.length - 1].x - pts[0].x) / (plot.r - plot.l);
  return { texts, coverage, top, plot, grid: shownTicks.map(([t]) => y(t)), line, area, cache: cache.trim(), last, trims: tm, bands, limitY, compactions };
}

// ---- lists in columns -------------------------------------------------------------------------------------------

/** At most cols × rows items, filled row by row: column c holds items c, c + cols, ... Empty columns are left out. */
export function fillColumns<T>(items: T[], cols: number, rows: number): T[][] {
  const c = Math.max(1, Math.floor(cols)), r = Math.max(1, Math.floor(rows));
  const shown = items.slice(0, c * r);
  return Array.from({ length: Math.min(c, shown.length) }, (_, k) => shown.filter((_, i) => i % c === k));
}
