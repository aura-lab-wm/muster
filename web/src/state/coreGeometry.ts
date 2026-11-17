// The core sample's drawing geometry (the Context window's column), as a pure function: the full-scale gauge, the core
// (bedrock at the bottom, the deposits, the turn layers up to the high-water line), the cache rule, the leader-line
// labels. Every label is placed with its measured width, so the tests prove that no two collide at any height.
import { tk } from "./contextModel";
import { collisions, fit, monoWidth, type TextItem } from "./contextGeometry";
import { rowHeights, layoutLabels } from "./contextModel";
import type { Core, Fall, Layer, LayerKind, Prov } from "./coreSample";

export interface CoreLayerGeom { id: string; kind: LayerKind; prov: Prov; y: number; h: number; alt: boolean; label: string; tokens: number; turns?: [number, number]; fall?: Fall }
export interface CoreGeom {
  width: number;
  height: number;
  texts: TextItem[];
  /** The full-scale gauge (the whole window, to scale); null when the window is not known. */
  gauge: { x: number; y: number; w: number; h: number; usedY: number; thrY: number | null } | null;
  core: {
    x: number; w: number; top: number; bottom: number; usedTop: number;
    /** The high-water line: where the agent compacts, else the window's edge; null when neither is known. */
    limitY: number | null; limit: "compaction" | "window" | null;
    /** The autocompact buffer above the line (from top to limitY). */
    bufferTop: number | null;
    /** The free part is drawn shorter than to scale (a break across the core). */
    broken: boolean; breakY: number | null;
    empty: boolean;
  };
  layers: CoreLayerGeom[];
  leaders: string[];
  /** Unconformities: where a trim or a compaction cut the older turns. */
  falls: number[];
  cache: { x: number; y1: number; y2: number } | null;
}

/** One label line. */
export const LINE = 16;
const NAME = 12, VAL = 11.5, CAP = 10.5, SMALL = 11, NUM = 10.5;
/** Below this share of the space to the line, the used part is drawn at this share and the free part shortened. */
const MIN_USED = 0.6;

const groupOf = (k: LayerKind): "bedrock" | "start" | "turns" => (k === "bedrock" ? "bedrock" : k === "turn" || k === "older" ? "turns" : "start");
const CAPTION = { bedrock: "Bedrock", start: "Loaded at start", turns: "Turns" } as const;
const isTurn = (l: Layer) => l.kind === "turn" || l.kind === "older";
const span = (a: [number, number] | undefined, b: [number, number] | undefined): [number, number] => [Math.min(a?.[0] ?? 0, b?.[0] ?? 0), Math.max(a?.[1] ?? 0, b?.[1] ?? 0)];
const turnsLabel = (t: [number, number]) => (t[0] === t[1] ? `Turn ${t[0]}` : `Turns ${t[0]}–${t[1]}`);

/** The layers merged until `allowed` labels fit: the oldest turns first (into one band), then the smallest deposits. */
export function mergeLayers(layers: Layer[], allowed: number): Layer[] {
  let out = layers.slice();
  const cap = Math.max(1, allowed);
  while (out.length > cap) {
    const turns = out.map((l, i) => [l, i] as const).filter(([l]) => isTurn(l));
    if (turns.length >= 2) {
      const [[a, i], [b]] = turns;
      const t = span(a.turns, b.turns);
      const m: Layer = { id: `band-${t[0]}-${t[1]}`, label: turnsLabel(t), tokens: a.tokens + b.tokens, kind: "older", prov: a.prov === "measured" && b.prov === "measured" ? "measured" : "estimate", turns: t, ...(b.fall ?? a.fall ? { fall: b.fall ?? a.fall } : {}) };
      out = [...out.slice(0, i), m, ...out.slice(i + 2)];
      continue;
    }
    const deps = out.map((l, i) => [l, i] as const).filter(([l]) => l.kind === "deposit").sort((x, y) => x[0].tokens - y[0].tokens);
    if (deps.length >= 2) {
      const [[a], [b]] = deps;
      const n = (x: Layer) => Number(/^(\d+) more/.exec(x.label)?.[1] ?? 1);
      const m: Layer = { id: `more-${a.id}-${b.id}`, label: `${n(a) + n(b)} more at start`, tokens: a.tokens + b.tokens, kind: "deposit", prov: a.prov === "measured" && b.prov === "measured" ? "measured" : "estimate" };
      const keep = out.filter((l) => l !== a && l !== b);
      const at = keep.findIndex((l) => isTurn(l));
      out = at < 0 ? [...keep, m] : [...keep.slice(0, at), m, ...keep.slice(at)];
      continue;
    }
    break;
  }
  return out;
}

export function coreGeometry(c: Core | null, H0: number, W0: number): CoreGeom {
  const H = Math.max(H0, 320), W = Math.max(W0, 280);
  const texts: TextItem[] = [];
  const T = (id: string, text: string, x: number, y: number, size: number, weight: number, cls: string, anchor: TextItem["anchor"] = "start", extra: Partial<TextItem> = {}) =>
    texts.push({ id, text, x, y, size, weight, anchor, cls, ...extra });
  const top = 8, bottom = H - 6;
  const coreX = 16, coreW = Math.round(Math.min(110, Math.max(72, W * 0.26)));
  const labelX = coreX + coreW + 24, right = W - 2;
  const g: CoreGeom = {
    width: W, height: H, texts, gauge: null,
    core: { x: coreX, w: coreW, top, bottom, usedTop: bottom, limitY: null, limit: null, bufferTop: null, broken: false, breakY: null, empty: true },
    layers: [], leaders: [], falls: [], cache: null,
  };
  if (!c) {
    ["The core fills from the first turn:", "bedrock is what the agent loads,", "then what the session loads at start,", "then one layer per turn."]
      .forEach((s, i) => T(`intro-${i}`, fit(s, right - labelX, SMALL), labelX, top + 14 + i * LINE, SMALL, 400, "t3"));
    return g;
  }

  // the high-water line: compaction, else the window's edge
  const limit = c.threshold ?? (c.max > 0 ? c.max : null);
  const kind: CoreGeom["core"]["limit"] = c.threshold != null ? "compaction" : c.max > 0 ? "window" : null;
  const buffer = c.threshold != null && c.max > c.threshold;
  const limitY = kind ? top + (buffer ? 10 : 0) : null;
  const usedFloor = limitY ?? top;
  const avail = bottom - usedFloor;
  const ratio = limit ? Math.min(1, c.total / limit) : 1;
  const broken = !!limit && ratio < MIN_USED && c.total > 0;
  const usedH = c.total > 0 ? avail * (broken ? MIN_USED : ratio) : 0;
  const usedTop = bottom - usedH;
  g.core = { ...g.core, usedTop, limitY, limit: kind, bufferTop: buffer ? top : null, broken, breakY: broken ? (usedFloor + usedTop) / 2 : null, empty: false };
  if (c.max > 0) {
    const gh = bottom - top;
    g.gauge = { x: 0, y: top, w: 6, h: gh, usedY: bottom - gh * Math.min(1, c.total / c.max), thrY: c.threshold != null ? bottom - gh * Math.min(1, c.threshold / c.max) : null };
  }

  // labels: how many lines the column holds, less the fixed ones (the line, the cache, the captions)
  const groups0 = new Set(c.layers.map((l) => groupOf(l.kind)));
  const fixed = (kind ? 1 : 0) + (c.cache != null && usedH > 0 ? 1 : 0) + groups0.size;
  const capacity = Math.floor((bottom - top - 6) / LINE) + 1;
  const layers = mergeLayers(c.layers, capacity - fixed);
  const hs = rowHeights(layers.map((l) => l.tokens), usedH, 3);
  let acc = bottom;
  const nth: Record<string, number> = {};
  g.layers = layers.map((l, i) => {
    const h = hs[i];
    acc -= h;
    // neighbours of one family alternate two shades, so each layer reads on its own
    const f = isTurn(l) ? "turn" : groupOf(l.kind);
    const alt = (nth[f] = (nth[f] ?? -1) + 1) % 2 === 1;
    return { id: l.id, kind: l.kind, prov: l.prov, y: acc, h, alt, label: l.label, tokens: l.tokens, ...(l.turns ? { turns: l.turns } : {}), ...(l.fall ? { fall: l.fall } : {}) };
  });
  g.falls = g.layers.filter((l) => l.kind === "older" && l.fall).map((l) => l.y);
  /** The y of a token count from the bottom, along the drawn (min-height) layers. */
  const yOf = (t: number): number => {
    let left = t;
    for (const l of g.layers) { if (left <= l.tokens) return l.y + l.h - (l.tokens > 0 ? (left / l.tokens) * l.h : 0); left -= l.tokens; }
    return usedTop;
  };
  if (c.cache != null && usedH > 0) g.cache = { x: coreX + coreW + 2, y1: yOf(c.cache), y2: bottom };

  // the label column: every item wants a baseline; they are laid out top-down, LINE apart, in order
  type Item = { want: number; order: number; grp: number; draw: (y: number) => void; leader?: number };
  const items: Item[] = [];
  const val = (l: { tokens: number; prov: Prov }) => `${l.prov === "estimate" ? "≈" : ""}${tk(l.tokens)}`;
  const named = (id: string, name: string, value: string, y: number, cls: string, vcls: string, size = NAME, weight = 500) => {
    const vw = monoWidth(value, VAL);
    T(`n-${id}`, fit(name, right - labelX - vw - 10, size, weight), labelX, y, size, weight, cls);
    T(`v-${id}`, value, right, y, VAL, 400, vcls, "end", { mono: true });
  };
  if (kind && limitY != null && limit != null) {
    const text = kind === "compaction" ? `compacts at ${tk(limit)}${c.max > 0 ? ` · ${Math.round((limit * 100) / c.max)}%` : ""}` : `window ${tk(limit)}`;
    items.push({ want: limitY + 4, order: 0, grp: 0, draw: (y) => T("limit", fit(text, right - labelX, SMALL, 600), labelX, y, SMALL, 600, kind === "compaction" ? "attn" : "t3"), leader: limitY });
  }
  const groupTop: Record<string, number> = {};
  const groupSum: Record<string, number> = {};
  for (const l of g.layers) { const k = groupOf(l.kind); groupTop[k] = Math.min(groupTop[k] ?? Infinity, l.y); groupSum[k] = (groupSum[k] ?? 0) + l.tokens; }
  const GRP = { turns: 1, start: 2, bedrock: 3 } as const;
  for (const k of ["turns", "start", "bedrock"] as const) {
    if (groupTop[k] == null) continue;
    items.push({ want: groupTop[k] + 2, order: 1, grp: GRP[k], draw: (y) => named(`cap-${k}`, CAPTION[k], tk(groupSum[k]), y, "cap", "tv cap-v", CAP, 600) });
  }
  for (const l of g.layers) {
    const ctr = l.y + l.h / 2;
    items.push({ want: ctr + 4, order: 2, grp: GRP[groupOf(l.kind)], leader: ctr, draw: (y) => named(l.id, l.fall ? `${l.label}, ${l.fall.kind === "trim" ? "trimmed" : "compacted"}` : l.label, val(l), y, l.prov === "estimate" ? "tb est" : "tb", "tv") });
  }
  if (g.cache) {
        // last, at the bottom where the rule starts (a label in the middle of the turns read as one of them)
    items.push({ want: bottom + LINE * 4, order: 3, grp: 4, leader: g.cache.y2 - 2, draw: (y) => named("cache", "read from cache", tk(c.cache ?? 0), y, "cache", "tv cache") });
  }
  // top-down by group (the groups are stacked), the caption first, then by height: a thin layer at a group's edge
  // never reads as one of the neighbouring group
  items.sort((a, b) => a.grp - b.grp || a.order - b.order || a.want - b.want);
  const ys = layoutLabels(items.map((i) => i.want), LINE, top + 9, bottom - 3);
  items.forEach((it, i) => {
    it.draw(ys[i]);
    if (it.leader != null) {
      const x0 = it.order === 3 ? coreX + coreW + 5 : coreX + coreW;
      g.leaders.push(`M${x0},${it.leader.toFixed(1)} L${coreX + coreW + 9},${it.leader.toFixed(1)} L${labelX - 8},${(ys[i] - 4).toFixed(1)} L${labelX - 3},${(ys[i] - 4).toFixed(1)}`);
    }
  });

  // inside the core: the turn numbers, and what is free up to the line
  for (const l of g.layers) {
    if (!(isTurn(l) && l.turns && l.h >= 14)) continue;
    const s = l.turns[0] === l.turns[1] ? String(l.turns[0]) : `${l.turns[0]}–${l.turns[1]}`;
    if (monoWidth(s, NUM) <= coreW - 8) T(`tn-${l.id}`, s, coreX + coreW / 2, l.y + l.h / 2 + 4, NUM, 400, l.prov === "estimate" ? "tn est" : "tn", "middle", { mono: true });
  }
  const freeH = usedTop - usedFloor;
  if (limit != null && freeH >= 40) {
    const free = Math.max(0, limit - c.total);
    const lines = [`${tk(free)} free`, kind === "compaction" ? "to compaction" : "in the window", ...(broken && freeH >= 64 ? ["not to scale"] : [])];
    const y0 = (broken ? g.core.breakY! - 10 - lines.length * 13 : usedFloor + freeH / 2 - (lines.length * 13) / 2 + 10);
    lines.forEach((s, i) => { if (y0 + i * 13 - 9 > usedFloor + 2) T(`free-${i}`, fit(s, coreW - 8, SMALL, i === 0 ? 600 : 400), coreX + coreW / 2, y0 + i * 13, SMALL, i === 0 ? 600 : 400, i === 0 ? "t2" : "t3", "middle"); });
  }
  return g;
}

/** For tests: the label boxes that collide (none, at any height). */
export const coreCollisions = (g: CoreGeom) => collisions(g.texts);
