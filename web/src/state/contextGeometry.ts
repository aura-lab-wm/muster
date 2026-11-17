// The Context window's drawing geometry, as pure functions: the memory map (left column) and the growth chart. Every
// label is placed with its measured width (state/textWidth.ts), so the tests can prove no two of them collide at any
// height, for any agent, before a pixel is drawn.
import type { ContextPoint } from "../api/types";
import { tokens } from "../format";
import { layoutLabels, MAX_TOKENS, pctText, rowHeights, tk, zoomFactor, type ContextModel, type RowKind, type Trim } from "./contextModel";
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

/**
 * Tops for blocks of these heights, each as near its wanted top as it can be, in order, `gap` apart, kept inside
 * top..bottom (when they cannot all fit, they keep their order and spacing from `top` on).
 */
export function stackBlocks(want: number[], h: number[], gap: number, top: number, bottom: number): number[] {
  const y: number[] = [];
  want.forEach((w, i) => y.push(i === 0 ? Math.max(w, top) : Math.max(w, y[i - 1] + h[i - 1] + gap)));
  const n = y.length;
  if (n && y[n - 1] + h[n - 1] > bottom) {
    y[n - 1] = bottom - h[n - 1];
    for (let i = n - 2; i >= 0; i--) y[i] = Math.min(y[i], y[i + 1] - gap - h[i]);
    if (y[0] < top) { y[0] = top; for (let i = 1; i < n; i++) y[i] = Math.max(y[i], y[i - 1] + h[i - 1] + gap); }
  }
  return y;
}

// ---- the memory map ---------------------------------------------------------------------------------------------

export interface MapRow { id: string; kind: RowKind; group: "base" | "messages"; y: number; h: number; merged?: number }
export interface MapGeom {
  width: number;
  texts: TextItem[];
  /** The full-scale bar; `known` false: the window's size is not known yet, only its outline is drawn. */
  bar: { x: number; y: number; w: number; h: number; usedY: number; usedH: number; limY: number | null; lineX1: number; known: boolean };
  ticks: { y: number }[];
  funnel: { x1: number; x2: number; y1: number; y2: number; sx1: number; sx2: number } | null;
  stack: { x: number; w: number; top: number; bottom: number; rows: MapRow[] };
  leaders: string[];
  bracket: { x: number; y1: number; y2: number } | null;
  ghost: { x: number; w: number; rects: { y: number; h: number }[] };
}

const W = 340;
const RIGHT = 332;
const NAME = 12, VAL = 11.5, SMALL = 11, CAP = 11;

/**
 * Everything the left column draws, from the model and the column's height. Labels are placed in two columns (beside
 * the full-scale bar, beside the zoomed stack) and never overlap; when the stack has more rows than labels fit, its
 * smallest base rows are drawn as one "N more" row.
 */
export function mapGeometry(model: ContextModel | null, H0: number, note: string | null = null): MapGeom {
  const H = Math.max(H0, 600);
  const texts: TextItem[] = [];
  const T = (id: string, text: string, x: number, y: number, size: number, weight: number, cls: string, anchor: TextItem["anchor"] = "start", extra: Partial<TextItem> = {}) =>
    texts.push({ id, text, x, y, size, weight, anchor, cls, ...extra });
  const max = model?.max || 0;
  const total = model?.total ?? 0;
  const barX = 134, barW = 20, barTop = 58;
  const barH = Math.round(Math.min(250, Math.max(196, H * 0.27)));
  const barBot = barTop + barH;
  const stackX = 104, stackW = 80, stackTop = barBot + 58, stackBot = H - 16, S = stackBot - stackTop;
  const lx = barX + barW + 10;

  T("cap", "Context window", 20, 26, CAP, 600, "cap", "start", { track: 0.07, caps: true });
  if (note) T("src", fit(note, 150, SMALL, 400), RIGHT, 26, SMALL, 400, "t3 src", "end");
  T("sub", max > 0 ? `${tokens(max)} tokens, full scale at top` : "window size not reported yet", 20, 42, SMALL, 400, "t3");

  // the full-scale bar and its labels
  let bar: MapGeom["bar"] = { x: barX, y: barTop, w: barW, h: barH, usedY: barBot, usedH: 0, limY: null, lineX1: 20, known: false };
  const ticks: MapGeom["ticks"] = [];
  if (max > 0) {
    const usedH = total > 0 ? Math.max(3, barH * Math.min(1, total / max)) : 0;
    const usedY = barBot - usedH;
    const limY = model?.compaction && model.compactAt != null && model.compactAt < 1 ? barTop + barH * (1 - model.compactAt) : null;
    for (const t of [max, max / 2, max / 4, 0]) {
      const ty = barBot - (t / max) * barH;
      ticks.push({ y: ty });
      T(`tick-${t}`, t === 0 ? "0" : tokens(t), barX - 9, ty + 4, SMALL, 400, "t3", "end");
    }
    // the limit runs across the column, but stops short of a tick label it would cross
    const crosses = limY != null && ticks.some((t) => Math.abs(t.y - limY) < 9);
    bar = { x: barX, y: barTop, w: barW, h: barH, usedY, usedH, limY, lineX1: crosses ? barX - 4 : 20, known: true };
    if (model) {
      // blocks beside the bar, top to bottom; each wants a top, and they are stacked apart in that order
      const blocks: { want: number; lines: [string, number, number, string][]; anchor?: "end" }[] = [];
      const free = model.threshold != null ? Math.max(0, model.threshold - total) : 0;
      const buf = model.buffer > 0 && limY != null ? { want: barTop - 4, lines: [[`autocompact buffer · ${tk(model.buffer)}`, SMALL, 400, "t3"], ["hatched, above the limit", SMALL, 400, "t3"]] as [string, number, number, string][] } : null;
      const tight = limY != null && limY - barTop < 30;
      if (buf && !tight) blocks.push(buf);
      if (limY != null) blocks.push({ want: limY + 4, lines: [[`COMPACTS AT ${Math.round((model.compactAt ?? 0) * 100)}% · ${tk(model.threshold ?? 0)}`, SMALL, 600, "attn"]], anchor: "end" });
      else blocks.push({ want: barTop - 4, lines: [["no compaction limit reported", SMALL, 400, "t3"]] });
      if (buf && tight) blocks.push(buf);
      if (limY != null && free > 0 && usedY - limY > 60) blocks.push({ want: (limY + usedY) / 2 - 14, lines: [[`${tk(free)} free`, NAME, 600, "tb"], ["to compaction", SMALL, 400, "t3"]] });
      blocks.push({ want: usedY - 6, lines: [[`${tokens(total)} used`, NAME, 600, "tb"], [`${pctText((total * 100) / max)} of the window`, SMALL, 400, "t3"]] });
      const hOf = (b: (typeof blocks)[number]) => b.lines.length * 14;
      const tops = stackBlocks(blocks.map((b) => b.want), blocks.map(hOf), 6, barTop - 8, barBot + 10);
      blocks.forEach((b, i) => b.lines.forEach(([s, size, wt, cls], k) =>
        T(`bar-${i}-${k}`, fit(s, RIGHT - lx, size, wt), b.anchor === "end" ? RIGHT : lx, tops[i] + 10 + k * 14, size, wt, cls, b.anchor ?? "start", cls === "attn" ? { track: 0.05 } : {})));
    }
  }

  // the zoomed stack
  const rowsIn = model?.stack ?? [];
  const maxLabels = Math.max(1, Math.floor((S - 24) / 27) + 1);
  let rows = rowsIn.map((r) => ({ ...r, merged: 0 }));
  if (rows.length > maxLabels) {
    // merge the smallest base rows into one, until the labels fit
    const base = rows.filter((r) => r.group === "base").sort((a, b) => a.tokens - b.tokens);
    const k = Math.min(base.length, rows.length - maxLabels + 1);
    const out = new Set(base.slice(0, k).map((r) => r.id));
    const m = base.slice(0, k);
    const mergedRow = { id: "merged", label: `${k} more parts`, tokens: m.reduce((a, r) => a + r.tokens, 0), pctWindow: m.reduce((a, r) => a + r.pctWindow, 0), group: "base" as const, kind: "cfg" as RowKind, merged: k };
    const firstMsg = rows.findIndex((r) => r.group === "messages");
    rows = rows.filter((r) => !out.has(r.id));
    const at = firstMsg < 0 ? rows.length : rows.findIndex((r) => r.group === "messages");
    rows.splice(at < 0 ? rows.length : at, 0, mergedRow);
  }
  const hs = rowHeights(rows.map((r) => r.tokens), S, 3);
  let acc = stackBot;
  const drawn = rows.map((r, i) => { const y1 = acc; acc -= hs[i]; return { r, y: acc, h: hs[i], c: acc + hs[i] / 2, y1 }; });
  const stack: MapGeom["stack"] = { x: stackX, w: stackW, top: stackTop, bottom: stackBot, rows: drawn.map((q) => ({ id: q.r.id, kind: q.r.kind, group: q.r.group, y: q.y, h: q.h, ...(q.r.merged ? { merged: q.r.merged } : {}) })) };
  const leaders: string[] = [];
  let bracket: MapGeom["bracket"] = null;
  let funnel: MapGeom["funnel"] = null;
  const labelX = stackX + stackW + 20;
  funnel = { x1: barX, x2: barX + barW, y1: barBot, y2: stackTop, sx1: stackX, sx2: stackX + stackW };
  if (model && rows.length > 0) {
    const zoom = zoomFactor(total, max, barH, S);
    if (max > 0) T("zoom", `zoomed ×${zoom >= 10 ? Math.round(zoom) : +zoom.toFixed(1)}, used part only`, RIGHT, (barBot + stackTop) / 2 + 12, SMALL, 400, "t3", "end");
    const topDown = [...drawn].reverse();
    const ly = layoutLabels(topDown.map((q) => q.c), 27, stackTop + 10, stackBot - 15);
    topDown.forEach((q, i) => {
      const y = ly[i];
      leaders.push(`M${stackX + stackW},${q.c.toFixed(1)} L${stackX + stackW + 8},${q.c.toFixed(1)} L${stackX + stackW + 14},${y.toFixed(1)} L${labelX - 3},${y.toFixed(1)}`);
      T(`l-${q.r.id}`, fit(q.r.label, RIGHT - labelX, NAME, 600), labelX, y - 1, NAME, 600, "tb");
      const v = tk(q.r.tokens);
      const est = "est" in q.r && q.r.est && !v.startsWith("<") ? "≈" : "";
      // a share of the window only when the window is known (else every row read "<0.1%")
      T(`v-${q.r.id}`, fit(`${est}${v}${max > 0 ? ` · ${pctText(q.r.pctWindow)}` : ""}`, RIGHT - labelX, VAL, 400), labelX, y + 12, VAL, 400, "tv");
    });
    const msg = drawn.filter((q) => q.r.group === "messages");
    if (msg.length > 0) {
      const y1 = msg[msg.length - 1].y, y2 = msg[0].y1;
      bracket = { x: stackX - 5, y1, y2 };
      const text = `MESSAGES · ${tk(model.messagesTotal)}${max > 0 ? ` · ${pctText((model.messagesTotal * 100) / max)}` : ""}`;
      const len = textWidth(text, SMALL, 600, 0.04);
      // centred on the group, but never past the stack's ends (above it sit the captions)
      const cy = Math.min(stackBot - len / 2 - 2, Math.max(stackTop + len / 2 + 2, (y1 + y2) / 2));
      T("msgs", text, stackX - 14, cy + 4, SMALL, 600, "tb2", "middle", { track: 0.04, rotate: true });
    }
  } else {
    // the stack's outline stays; its labels say why it is empty
    const [l1, l2] = model ? ["No breakdown", "reported yet"] : ["The stack appears", "after the first turn"];
    T("nostack1", l1, labelX, stackTop + 14, SMALL, 400, "t3");
    T("nostack2", l2, labelX, stackTop + 28, SMALL, 400, "t3");
  }

  // the deferred ghost, left of the stack
  const ghost: MapGeom["ghost"] = { x: 16, w: 56, rects: [] };
  if (model) {
    T("dcap1", "Deferred", 16, stackTop - 24, CAP, 600, "cap", "start", { track: 0.07, caps: true });
    T("dcap2", "on demand", 16, stackTop - 11, CAP, 600, "cap", "start", { track: 0.07, caps: true });
    const def = model.deferred;
    if (def.length === 0) {
      const nr = model.notReported.has("deferred");
      T("dnone1", nr ? "not" : "none", 16, stackTop + 12, SMALL, 400, "t3");
      if (nr) T("dnone2", "reported", 16, stackTop + 25, SMALL, 400, "t3");
    } else {
      const dh = rowHeights(def.map((d) => d.tokens), S, 34);
      let dy = stackTop;
      def.forEach((d, i) => {
        const h = dh[i], y = dy;
        dy += h;
        ghost.rects.push({ y, h });
        const words = d.label.split(" ");
        const one = textWidth(d.label, SMALL, 400) <= ghost.w - 6;
        const lines = one ? [d.label] : words.length > 1 && h >= 44 ? [words.slice(0, -1).join(" "), words[words.length - 1]].map((s) => fit(s, ghost.w - 6, SMALL)) : h >= 36 ? [fit(d.label, ghost.w - 6, SMALL)] : [];
        const blockH = lines.length * 12 + 13;
        const top = y + (h - blockH) / 2;
        lines.forEach((s, k) => T(`d-${d.id}-${k}`, s, 44, top + 9 + k * 12, SMALL, 400, "t3", "middle"));
        T(`dv-${d.id}`, tk(d.tokens), 44, top + 9 + lines.length * 12 + 1, NAME, 600, "tb", "middle");
      });
    }
  }
  return { width: W, texts, bar, ticks, funnel, stack, leaders, bracket, ghost };
}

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
  const tryPlace = (t: TextItem) => { if (collisions([...placed, t, ...texts.filter((q) => q.id.startsWith("y"))]).length === 0) { placed.push(t); return true; } return false; };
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
