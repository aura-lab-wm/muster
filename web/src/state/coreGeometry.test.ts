import { describe, expect, it } from "vitest";
import type { ContextPoint, ContextView } from "../api/types";
import sample from "../fixtures/context-sample.json";
import codexSample from "../fixtures/context-codex-sample.json";
import smallSample from "../fixtures/context-claude-small.json";
import { collisions, textBox } from "./contextGeometry";
import { contextModel } from "./contextModel";
import { coreCollisions, coreGeometry, LINE, mergeLayers, stepGeometry } from "./coreGeometry";
import { coreSample, type Core, type Layer } from "./coreSample";

const view = sample as unknown as ContextView;
const core = (v: ContextView): Core => coreSample(contextModel(v)!, v);
const pt = (turn: number, total: number, extra: Partial<ContextPoint> = {}): ContextPoint => ({ turn, t: turn, total, cache_read: null, trimmed: false, end: true, ...extra });

/** 300 turns of growth, no fall. */
const long = (): ContextView => {
  const s = Array.from({ length: 300 }, (_, i) => pt(i + 1, 140_000 + i * 2000, { cache_read: 100_000 + i * 1900 }));
  const l = view.latest!;
  return { ...view, series: s, latest: { ...l, total: 738_000, categories: l.categories.map((c) => (c.id === "messages" ? { ...c, tokens: 738_000 - 43_250 } : c)) } };
};
/** An agent that reports no window and no series (Grok, old transcript). */
const blind = (): ContextView => {
  const l = view.latest!;
  return { ...view, origin: "muster", origins: { total: "muster", categories: "muster", window: "none", compaction: "none", messages: "muster" }, series: [],
    latest: { ...l, total: 23_315, max: 0, autocompact_threshold: null, categories: [
      { id: "memory_files", name: "Memory files", tokens: 8771, kind: "used" }, { id: "skills", name: "Skills", tokens: 6630, kind: "used" },
      { id: "custom_agents", name: "Custom agents", tokens: 50, kind: "used" }, { id: "messages", name: "Messages", tokens: 7864, kind: "used" }] } };
};

const cases: [string, Core | null][] = [
  ["the design's sample: 24 turns, three trims", core(view)],
  ["the e2e Claude: a first turn", core(smallSample as unknown as ContextView)],
  ["the e2e Codex: one undivided row", core(codexSample as unknown as ContextView)],
  ["300 turns", core(long())],
  ["no window, no series", core(blind())],
  ["before the first turn", null],
];

describe("the core column", () => {
  for (const H of [360, 520, 640, 700, 800]) for (const W of [300, 372]) for (const [name, c] of cases) {
    it(`${name} at ${W}×${H}: no two labels collide, all inside the column`, () => {
      const g = coreGeometry(c, H, W);
      expect(coreCollisions(g)).toEqual([]);
      for (const t of g.texts) {
        const b = textBox(t);
        expect(b.x, t.text).toBeGreaterThanOrEqual(-0.5);
        expect(b.x + b.w, t.text).toBeLessThanOrEqual(g.width + 0.5);
        expect(b.y, t.text).toBeGreaterThanOrEqual(0);
        expect(b.y + b.h, t.text).toBeLessThanOrEqual(g.height);
      }
    });
  }

  it("the layers fill the used part exactly, bottom up, and the used part sits under the line", () => {
    for (const [, c] of cases) {
      if (!c) continue;
      const g = coreGeometry(c, 640, 372);
      const h = g.layers.reduce((a, l) => a + l.h, 0);
      expect(h).toBeCloseTo(g.core.bottom - g.core.usedTop, 6);
      for (let i = 1; i < g.layers.length; i++) expect(g.layers[i].y + g.layers[i].h).toBeCloseTo(g.layers[i - 1].y, 6);
      if (g.core.limitY != null) expect(g.core.usedTop).toBeGreaterThanOrEqual(g.core.limitY - 1e-6);
      // the tokens drawn are the tokens used
      expect(g.layers.reduce((a, l) => a + l.tokens, 0)).toBeCloseTo(c.total, 4);
    }
  });

  it("a small context is drawn at 60% of the core with the free part shortened (a break), a large one to scale", () => {
    const g = coreGeometry(core(view), 640, 372);
    expect(g.core.broken).toBe(true);
    expect(g.texts.some((t) => t.text === "not to scale")).toBe(true);
    const full = coreGeometry(core(long()), 640, 372);
    expect(full.core.broken).toBe(false);
  });

  it("the compaction line is orange-labelled with this agent's own limit; with no limit there is no line", () => {
    const g = coreGeometry(core(view), 640, 372);
    expect(g.core.limit).toBe("compaction");
    expect(g.texts.find((t) => t.id === "limit")).toMatchObject({ text: "compacts at 800k · 80%", cls: "attn" });
    const b = coreGeometry(core(blind()), 640, 372);
    expect(b.core.limitY).toBeNull();
    expect(b.texts.some((t) => t.cls === "attn")).toBe(false);
    expect(b.gauge).toBeNull();
  });

  it("300 turns: the oldest merge into a band so every turn layer keeps a readable height, the newest on top", () => {
    const g = coreGeometry(core(long()), 640, 372);
    const turns = g.layers.filter((l) => l.kind === "turn" || l.kind === "older");
    expect(turns.length).toBeLessThanOrEqual(Math.floor(634 / LINE));
    expect(turns[0].turns![0]).toBe(1);
    expect(turns.at(-1)!.turns).toEqual([300, 300]);
    expect(g.texts.filter((t) => t.id.startsWith("n-")).length).toBeGreaterThan(10);
  });

  it("a fall marks an unconformity and its band says so", () => {
    const g = coreGeometry(core(view), 640, 372);
    expect(g.falls.length).toBe(1);
    expect(g.texts.some((t) => /trimmed$/.test(t.text) || /trimmed…?$/.test(t.text))).toBe(true);
  });

  it("estimates carry ≈ and the estimate class (hatched); measured layers do not", () => {
    const g = coreGeometry(core(blind()), 640, 372);
    const v = g.texts.filter((t) => t.id.startsWith("v-") && !t.id.startsWith("v-cap"));
    expect(v.length).toBeGreaterThan(0);
    expect(v.every((t) => t.text.startsWith("≈"))).toBe(true);
    expect(g.layers.every((l) => l.prov === "estimate")).toBe(true);
    const m = coreGeometry(core(smallSample as unknown as ContextView), 640, 372);
    expect(m.texts.filter((t) => t.id.startsWith("v-") && !t.id.startsWith("v-cap")).some((t) => t.text.startsWith("≈"))).toBe(false);
  });
});

describe("merging layers", () => {
  const L = (id: string, kind: Layer["kind"], tokens: number, turns?: [number, number]): Layer => ({ id, label: id, tokens, kind, prov: "measured", ...(turns ? { turns } : {}) });
  it("keeps the order, merges the oldest turns first, keeps the total", () => {
    const ls = [L("sp", "bedrock", 5), L("m", "deposit", 3), L("s", "deposit", 1), L("t1", "turn", 4, [1, 1]), L("t2", "turn", 2, [2, 2]), L("t3", "turn", 6, [3, 3])];
    const m = mergeLayers(ls, 5);
    expect(m.map((l) => l.label)).toEqual(["sp", "m", "s", "Turns 1–2", "t3"]);
    expect(m.reduce((a, l) => a + l.tokens, 0)).toBe(21);
    const m2 = mergeLayers(ls, 3);
    expect(m2.map((l) => l.label)).toEqual(["sp", "2 more at start", "Turns 1–3"]);
  });
});

describe("over time without per-call points: steps", () => {
  const cs: [string, Core][] = [["no window, no series (Grok)", core(blind())], ["the design's sample", core(view)], ["300 turns", core(long())], ["the e2e Codex", core(codexSample as unknown as ContextView)]];
  for (const [name, c] of cs) for (const [W, H] of [[300, 80], [700, 140], [1100, 300]] as const) {
    it(`${name} at ${W}×${H}: steps cover the plot, end at the total, labels never collide or leave the chart`, () => {
      const g = stepGeometry(c, W, H);
      expect(collisions(g.texts)).toEqual([]);
      for (const t of g.texts) { const b = textBox(t); expect(b.x).toBeGreaterThanOrEqual(-0.5); expect(b.x + b.w).toBeLessThanOrEqual(Math.max(W, 240) + 0.5); expect(b.y + b.h).toBeLessThanOrEqual(H + 0.5); }
      expect(g.steps.length).toBeGreaterThan(0);
      expect(g.steps[0].x).toBeCloseTo(g.plot.l, 6);
      expect(g.steps.at(-1)!.x + g.steps.at(-1)!.w).toBeCloseTo(g.plot.r, 6);
      expect(g.steps.at(-1)!.total).toBeCloseTo(c.total, 4);
      for (let i = 1; i < g.steps.length; i++) expect(g.steps[i].y0).toBeCloseTo(g.steps[i - 1].y1, 6);
    });
  }
  it("Grok-like: the start, then all its turns as ONE hatched step (a merged band stays one step)", () => {
    const g = stepGeometry(core(blind()), 700, 140);
    // (the fixture's latest snapshot is at turn 24: all its turns are one estimated layer)
    expect(g.steps.map((s) => [s.label, s.prov])).toEqual([["start", "estimate"], ["turns 1–24", "estimate"]]);
    expect(g.limitY).toBeNull();
  });
});
