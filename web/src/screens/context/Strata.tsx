// The core sample's pieces, shared by the Context window and the session's expandable context bar, so the two can never
// disagree: the core column (vertical), the core tape (sideways), the over-time chart, the headline, the provenance
// meter, the ledgers (what loads at start, turns and tools, MCP) and the ONE "not visible" line.
// Solid = measured by the agent, hatched = aura's estimate, the orange line = where THIS agent compacts.
import { memo, useContext, useId, useMemo, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";
import type { ContextVersionMark, ContextView } from "../../api/types";
import { layerRefOf, versionXs, type LayerRef } from "../../state/contextEdit";
import { LayerOpen } from "./Edit";
import { fillColumns, growthGeometry, type TextItem } from "../../state/contextGeometry";
import { contextModel, tk, type ContextModel } from "../../state/contextModel";
import { coreGeometry, stepGeometry } from "../../state/coreGeometry";
import { coreSample, headline, mcpInventoryNote, mcpLedger, notVisible, provOf, type Core, type Layer, type LayerKind, type Prov } from "../../state/coreSample";
import { useSize } from "./useSize";

/** A row that opens its layer's drawer (in the Context window; plain elsewhere). */
export function useOpener(): ((r: LayerRef) => { role: "button"; tabIndex: 0; onClick: () => void; onKeyDown: (e: KeyboardEvent) => void; "data-open": string }) | null {
  const open = useContext(LayerOpen);
  return useMemo(() => open && ((r: LayerRef) => ({
    role: "button" as const, tabIndex: 0 as const, "data-open": r.kind,
    onClick: () => open(r),
    onKeyDown: (e: KeyboardEvent) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); open(r); } },
  })), [open]);
}

/** A ledger row's height (px), >= 28 px hit target, shared with Context.tsx and context.css. */
export const ROW = 28;
const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
/** The model and the core sample of a view: what both the Context window and the session's context panel draw. */
export function useCore(view: ContextView | null, fallbackMax: number | null): { model: ContextModel | null; core: Core | null } {
  return useMemo(() => {
    const model = view ? contextModel(view, fallbackMax) : null;
    return { model, core: model && view ? coreSample(model, view) : null };
  }, [view, fallbackMax]);
}

/** The colour family of a layer. */
export const family = (k: LayerKind): "bedrock" | "deposit" | "turn" | "older" => (k === "bedrock" ? "bedrock" : k === "turn" ? "turn" : k === "older" ? "older" : "deposit");

/** The hatch patterns (one per colour family), under ids unique to this SVG. */
function Hatches({ id }: { id: string }) {
  return (
    <defs>
      {(["bedrock", "deposit", "turn", "older"] as const).map((f) => (
        <pattern key={f} id={`${id}-${f}`} width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
          <rect className={`hs-bg f-${f}`} width="6" height="6" />
          <line className={`hs-ln f-${f}`} x1="1" y1="0" x2="1" y2="6" />
        </pattern>
      ))}
    </defs>
  );
}

const Txt = ({ t }: { t: TextItem }) => <text className={`${t.cls ?? ""}${t.mono ? " mono" : ""}`} textAnchor={t.anchor === "start" ? undefined : t.anchor} x={t.x.toFixed(1)} y={t.y.toFixed(1)}>{t.text}</text>;

// ---- the core column (the Context window) ---------------------------------------------------------------------

export const CoreColumn = memo(function CoreColumn({ core }: { core: Core | null }) {
  const opener = useOpener();
  const [ref, { w, h }] = useSize<HTMLDivElement>();
  const pid = useId().replace(/:/g, "");
  const g = useMemo(() => coreGeometry(core, Math.max(h, 320), Math.max(w, 280)), [core, h, w]);
  const c = g.core;
  const ch = c.bottom - (c.limitY ?? c.top);
  return (
    <div ref={ref} className="cs-colwrap">
      <svg width={g.width} height={g.height} className="cs-col" role="img" aria-label={core ? `Context: ${tk(core.total)} used${core.threshold != null ? `, compacts at ${tk(core.threshold)}` : ""}` : "Context: no turn yet"}>
        <Hatches id={pid} />
        {g.gauge && <g>
          <rect className="cs-gauge" x={g.gauge.x + 0.5} y={g.gauge.y + 0.5} width={g.gauge.w - 1} height={g.gauge.h - 1} rx="1.5" />
          <rect className="cs-gauge-used" x={g.gauge.x} y={g.gauge.usedY} width={g.gauge.w} height={Math.max(1.5, g.gauge.y + g.gauge.h - g.gauge.usedY)} rx="1" />
          {g.gauge.thrY != null && <line className="cs-limit" x1={g.gauge.x - 1} x2={g.gauge.x + g.gauge.w + 1} y1={g.gauge.thrY} y2={g.gauge.thrY} />}
        </g>}
        {c.empty && ch > 80 && <g className="cs-standby" aria-hidden="true">
          <line className="cs-limit ghost" x1={c.x - 3} x2={c.x + c.w + 3} y1={c.top + Math.round(ch * 0.14)} y2={c.top + Math.round(ch * 0.14)} />
          <line className="cs-st-div" x1={c.x + 1} x2={c.x + c.w - 1} y1={c.bottom - Math.round(ch * 0.48)} y2={c.bottom - Math.round(ch * 0.48)} />
          <line className="cs-st-div" x1={c.x + 1} x2={c.x + c.w - 1} y1={c.bottom - Math.round(ch * 0.22)} y2={c.bottom - Math.round(ch * 0.22)} />
          <circle className="cs-st-ring" cx={c.x + c.w / 2} cy={c.top + Math.round(ch * 0.33)} r="10" />
          <circle className="cs-st-dot" cx={c.x + c.w / 2} cy={c.top + Math.round(ch * 0.33)} r="2.5" />
        </g>}
        {c.bufferTop != null && c.limitY != null && <rect style={{ fill: `url(#${pid}-bedrock)` }} className="cs-buffer" x={c.x} y={c.bufferTop} width={c.w} height={c.limitY - c.bufferTop} />}
        {g.layers.map((l) => (
          <rect key={l.id} className={`cs-l f-${family(l.kind)}${l.alt ? " alt" : ""}${l.prov === "estimate" ? " est" : ""}${opener ? " act" : ""}`} style={l.prov === "estimate" ? { fill: `url(#${pid}-${family(l.kind)})` } : undefined} x={c.x} y={l.y} width={c.w} height={l.h} {...(opener ? { ...opener(layerRefOf(l.id, l.label, l.tokens)), tabIndex: -1 } : {})}>
            <title>{`${l.label}: ${l.prov === "estimate" ? "≈" : ""}${tk(l.tokens)} (${l.prov === "estimate" ? "Partita estimate" : "measured"})`}</title>
          </rect>
        ))}
        {g.falls.map((y, i) => <path key={i} className="cs-fall" d={wavy(c.x, c.x + c.w, y)} />)}
        <rect className={`cs-outline${c.empty ? " empty" : ""}`} x={c.x + 0.5} y={(c.limitY ?? c.top) + 0.5} width={c.w - 1} height={ch - 1} rx="2" />
        {c.broken && c.breakY != null && <g className="cs-break">
          <rect className="cs-break-gap" x={c.x - 2} y={c.breakY - 4} width={c.w + 4} height={8} />
          <path d={zig(c.x - 2, c.x + c.w + 2, c.breakY - 4)} /><path d={zig(c.x - 2, c.x + c.w + 2, c.breakY + 4)} />
        </g>}
        {c.limitY != null && <line className={c.limit === "compaction" ? "cs-limit" : "cs-window"} x1={c.x - 4} x2={c.x + c.w + 4} y1={c.limitY} y2={c.limitY} />}
        {g.cache && <rect className="cs-cache" x={g.cache.x} y={g.cache.y1} width={3.5} height={g.cache.y2 - g.cache.y1} rx="1.5" />}
        {g.leaders.map((d, i) => <path key={i} className="cs-ld" d={d} />)}
        {g.texts.map((t) => <Txt key={t.id} t={t} />)}
      </svg>
    </div>
  );
});

/** A wavy boundary (an unconformity): where a fall cut the older turns. */
function wavy(x1: number, x2: number, y: number): string {
  let d = `M${x1},${y}`;
  for (let x = x1; x < x2; x += 8) d += ` q2,-2.5 4,0 t4,0`;
  return d;
}
/** A zig-zag break across the core: the free part is drawn shorter than to scale. */
function zig(x1: number, x2: number, y: number): string {
  let d = `M${x1},${y}`;
  for (let x = x1, up = true; x < x2; x += 6, up = !up) d += ` L${Math.min(x + 6, x2)},${y + (up ? -2.5 : 2.5)}`;
  return d;
}

// ---- the core tape (sideways: the session's bar and the expanded panel) ---------------------------------------

export interface TapeSeg { key: string; kind: LayerKind; prov: Prov; tokens: number; alt?: boolean; live?: boolean; text?: string; title: string }

/** Layers sideways on the whole window: oldest at the left; the orange mark where this agent compacts (none if unknown). */
export const CoreTape = memo(function CoreTape({ segs, size, compactAt, label }: { segs: TapeSeg[]; size: number; compactAt: number | null; label: string }) {
  return (
    <div className="cs-tape" role="img" aria-label={label}>
      {segs.map((s) => {
        const w = (s.tokens / size) * 100;
        if (!(w > 0)) return null;
        return <span key={s.key} className={`cs-seg f-${family(s.kind)}${s.alt ? " alt" : ""}${s.prov === "estimate" ? " est" : ""}${s.live ? " live" : ""}`} style={{ width: `${Math.min(100, w)}%` }} title={s.title}>{w > 2.6 && s.text ? s.text : ""}</span>;
      })}
      {compactAt != null && <i className="cs-mk" style={{ left: `${compactAt * 100}%` }} aria-hidden="true" />}
    </div>
  );
});

/** A core's layers as tape segments. */
export function coreSegs(core: Core): TapeSeg[] {
  const nth: Record<string, number> = {};
  return core.layers.map((l) => ({
    key: l.id, kind: l.kind, prov: l.prov, tokens: l.tokens, alt: (nth[family(l.kind) === "older" ? "turn" : family(l.kind)] = (nth[family(l.kind) === "older" ? "turn" : family(l.kind)] ?? -1) + 1) % 2 === 1,
    text: l.turns ? (l.turns[0] === l.turns[1] ? String(l.turns[0]) : `${l.turns[0]}–${l.turns[1]}`) : undefined,
    title: `${l.label}: ${l.prov === "estimate" ? "≈" : ""}${tk(l.tokens)}`,
  }));
}

// ---- over time ----------------------------------------------------------------------------------------------------

/** What the over-time card says it shows: per API call, or (no per-call context) the turn layers and their source. */
export function overTimeNote(model: ContextModel | null, core: Core | null, who: string): string {
  if (!model) return "0 API calls · waiting for turn 1";
  if (model.series.length) return `${plural(model.series.length, "API call")} · ${plural(model.turns, "turn")} · one band per turn`;
  const est = (core?.layers ?? []).some((l) => (l.kind === "turn" || l.kind === "older") && l.prov === "estimate");
  return `per-call context not reported by ${who}; turns from ${est ? "Partita's estimate" : `${who}'s totals`}`;
}

/** Over time: context per API call; for an agent that reports none, the core's turn layers as steps; before the first
 *  turn, a calibrated standby plot occupying the exact same space. */
export const OverTime = memo(function OverTime({ model, threshold, core = null, versions, fallbackMax = null }: { model: ContextModel | null; threshold: number | null; core?: Core | null; versions?: ContextVersionMark[]; fallbackMax?: number | null }) {
  if (model && model.series.length === 0 && core) return <Steps core={core} />;
  return <PerCall model={model} threshold={threshold} versions={versions} fallbackMax={core?.max || fallbackMax} />;
});

/** The core's turn layers over turns, one step each (a merged band is one step), hatched where aura estimated them. */
const Steps = memo(function Steps({ core }: { core: Core }) {
  const [ref, { w, h }] = useSize<HTMLDivElement>();
  const pid = useId().replace(/:/g, "");
  const W = Math.max(w, 240), H = Math.max(h, 60);
  const g = useMemo(() => stepGeometry(core, W, H), [core, W, H]);
  return (
    <div ref={ref} className="cs-time">
      {h >= 44 && <svg width={W} height={H} role="img" aria-label={`Context over turns: ${g.steps.map((x) => `${x.label} ${tk(x.total)}`).join(", ")}`}>
        <Hatches id={pid} />
        <defs>
          <linearGradient id={`${pid}-st-ar`} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" style={{ stopColor: "var(--core-fill)", stopOpacity: 0.2 }} />
            <stop offset="100%" style={{ stopColor: "var(--core-fill)", stopOpacity: 0.03 }} />
          </linearGradient>
        </defs>
        {g.grid.map((y, i) => <line key={i} className={i === 0 ? "ot-axis" : "ot-gr"} x1={g.plot.l} x2={g.plot.r} y1={y} y2={y} />)}
        {g.steps.map((x) => (
          <g key={x.id}>
            <rect style={{ fill: `url(#${pid}-st-ar)` }} x={x.x} y={x.y0} width={x.w} height={Math.max(0, g.plot.b - x.y0)} />
            <rect className={`cs-l f-${family(x.kind)}${x.alt ? " alt" : ""}${x.prov === "estimate" ? " est" : ""}`} style={x.prov === "estimate" ? { fill: `url(#${pid}-${family(x.kind)})` } : undefined} x={x.x} y={x.y1} width={x.w} height={Math.max(1.5, x.y0 - x.y1)} rx="1" />
          </g>
        ))}
        {g.limitY != null && <line className="cs-limit" x1={g.plot.l} x2={g.plot.r} y1={g.limitY} y2={g.limitY} />}
        {g.texts.map((t) => <Txt key={t.id} t={t} />)}
      </svg>}
    </div>
  );
});

/** One shared empty list, so a missing series or trim list keeps the memoized geometry. */
const NO_POINTS: never[] = [];

const PerCall = memo(function PerCall({ model, threshold, versions, fallbackMax }: { model: ContextModel | null; threshold: number | null; versions?: ContextVersionMark[]; fallbackMax?: number | null }) {
  const opener = useOpener();
  const [ref, { w, h }] = useSize<HTMLDivElement>();
  const [hover, setHover] = useState<number | null>(null);
  const pid = useId().replace(/:/g, "");
  const s = model?.series ?? NO_POINTS;
  const trims = model?.trims ?? NO_POINTS;
  const W = Math.max(w, 240), H = Math.max(h, 60);
  // the geometry and every static mark are computed once per data or size change; hovering only redraws the crosshair
  const g = useMemo(() => growthGeometry(s, trims, W, H, threshold), [s, trims, W, H, threshold]);
  // the versions as horizons: a dashed line where each took effect, its number at the top
  const vx = useMemo(() => (versions?.length ? versionXs(s, versions, g.plot) : []), [s, versions, g]);
  const n = s.length;
  const xAt = (i: number) => (n <= 1 ? g.plot.r : g.plot.l + (i / (n - 1)) * (g.plot.r - g.plot.l));
  const yAt = (v: number) => (g.top > 0 ? g.plot.t + (1 - Math.min(v, g.top) / g.top) * (g.plot.b - g.plot.t) : g.plot.b);
  const onMove = (ev: PointerEvent<SVGSVGElement>) => {
    if (n === 0) return;
    const rect = ev.currentTarget.getBoundingClientRect();
    const ox = ev.clientX - rect.left;
    if (ox < g.plot.l - 6 || ox > g.plot.r + 6) { if (hover !== null) setHover(null); return; }
    const idx = n <= 1 ? 0 : Math.max(0, Math.min(n - 1, Math.round(((ox - g.plot.l) / Math.max(1, g.plot.r - g.plot.l)) * (n - 1))));
    if (idx !== hover) setHover(idx);
  };
  const hi = hover != null && hover >= 0 && hover < n ? hover : null;
  const hp = hi != null ? s[hi] : null;
  const hx = hi != null ? xAt(hi) : 0, hy = hp ? yAt(hp.total) : 0;
  const ph = g.plot.b - g.plot.t, pw = g.plot.r - g.plot.l;
  const cx = (g.plot.l + g.plot.r) / 2, cy = (g.plot.t + g.plot.b) / 2;
  const standbyMax = threshold ?? (fallbackMax && fallbackMax > 0 ? fallbackMax : null);
  const tipText = hp ? `Turn ${hp.turn} · call ${(hi ?? 0) + 1}/${n} · ${tk(hp.total)}${hp.cache_read != null ? ` · ${tk(hp.cache_read)} cache` : ""}${hp.trimmed ? " · trimmed" : ""}` : "";
  const tipW = tipText ? Math.min(pw - 8, Math.max(120, tipText.length * 6.5 + 16)) : 0;
  const tipX = tipText ? Math.max(g.plot.l + 4, Math.min(g.plot.r - tipW - 4, hx - tipW / 2)) : 0;
  const marks = useMemo(() => {
    // a tag only where it does not touch the one before it (a version's line always shows; its title names it)
    let lastTag = -Infinity;
    const tags = new Set<number>();
    for (const v of [...vx].sort((a, b) => a.x - b.x)) { if (v.x - lastTag >= 30) { tags.add(v.n); lastTag = v.x; } }
    const tagX = (x: number) => Math.min(Math.max(x, g.plot.l + 14), W - 14);
    return (
      <>
          <defs>
            <linearGradient id={`${pid}-ot-ar`} x1="0" y1="0" x2="0" y2="1">
              <stop offset="0%" style={{ stopColor: "var(--core-fill)", stopOpacity: 0.24 }} />
              <stop offset="100%" style={{ stopColor: "var(--core-fill)", stopOpacity: 0.02 }} />
            </linearGradient>
          </defs>
          {g.bands.map((b, i) => (
            <g key={b.turn}>
              <rect className={`ot-band${b.alt ? " alt" : ""}`} x={b.x1} y={g.plot.t} width={Math.max(0, b.x2 - b.x1)} height={Math.max(0, ph)} />
              {i > 0 && <line className="ot-bsep" x1={b.x1} x2={b.x1} y1={g.plot.t} y2={g.plot.b} />}
            </g>
          ))}
          {n === 0 && ph >= 24 && <g aria-hidden="true">
            {[0.25, 0.5, 0.75, 1].map((f) => <line key={f} className="ot-gr" x1={g.plot.l} x2={g.plot.r} y1={g.plot.b - ph * f} y2={g.plot.b - ph * f} />)}
            {[0.25, 0.5, 0.75].map((f) => <line key={f} className="ot-bsep" x1={g.plot.l + pw * f} x2={g.plot.l + pw * f} y1={g.plot.t} y2={g.plot.b} />)}
          </g>}
          {g.grid.map((y, i) => <line key={i} className={i === 0 ? "ot-axis" : "ot-gr"} x1={g.plot.l} x2={g.plot.r} y1={y} y2={y} />)}
          {g.limitY != null && <line className="cs-limit" x1={g.plot.l} x2={g.plot.r} y1={g.limitY} y2={g.limitY} />}
          {g.area && <path className="ot-ar" style={{ fill: `url(#${pid}-ot-ar)` }} d={g.area} />}
          {g.cache && <path className="ot-cache" d={g.cache} />}
          {g.line && <path className="ot-line" d={g.line} />}
          {n >= 2 && n <= 40 && s.slice(0, -1).map((p, i) => <circle key={`p${i}`} className="ot-pt" cx={xAt(i)} cy={yAt(p.total)} r="2" />)}
          {g.trims.map((t, i) => <g key={`t${i}`}><line className="ot-tl" x1={t.x} x2={t.x} y1={Math.min(t.y0, t.y) - 2} y2={t.y} /><circle className="ot-td" cx={t.x} cy={t.y} r="3" /></g>)}
          {g.compactions.map((t, i) => <g key={`c${i}`}><line className="ot-cl" x1={t.x} x2={t.x} y1={t.y0} y2={t.y} /><rect className="ot-cd" x={t.x - 3} y={t.y - 3} width="6" height="6" /></g>)}
          {g.last && <g>
            <circle className="ot-last-ring" cx={g.last.x} cy={g.last.y} r="6" />
            <circle className="ot-last" cx={g.last.x} cy={g.last.y} r="3.2" />
          </g>}
          {vx.map((v) => (
            <g key={`v${v.n}`} className="ot-v" data-version={v.n} {...(opener ? opener({ kind: "versions", n: v.n }) : {})}>
              <title>{`v${v.n}: ${v.summary}`}</title>
              <line className="ot-vl" x1={v.x} x2={v.x} y1={g.plot.t - 6} y2={g.plot.b} />
              <circle className="ot-vd" cx={v.x} cy={g.plot.b} r="2.2" />
              {tags.has(v.n) && <rect className="ot-vt" x={tagX(v.x) - 13} y={g.plot.t - 21} width={26} height={15} rx={3} />}
              {tags.has(v.n) && <text className="ot-vn" textAnchor="middle" x={tagX(v.x)} y={g.plot.t - 10}>{`v${v.n}`}</text>}
            </g>
          ))}
          {g.texts.map((t) => <Txt key={t.id} t={t} />)}
          {n === 0 && <>
            {ph >= 28 && <text className="t3" textAnchor="end" x={g.plot.l - 6} y={g.plot.b + 3}>0</text>}
            {ph >= 36 && standbyMax != null && <text className="t3" textAnchor="end" x={g.plot.l - 6} y={g.plot.t + 4}>{tk(standbyMax)}</text>}
            {ph >= 64 && <g aria-hidden="true">
              <line className="ot-bsep" x1={cx - 34} x2={cx - 13} y1={cy - 10} y2={cy - 10} />
              <line className="ot-bsep" x1={cx + 13} x2={cx + 34} y1={cy - 10} y2={cy - 10} />
              <circle className="ot-empty-ring" cx={cx} cy={cy - 10} r="9" />
              <circle className="ot-empty-dot" cx={cx} cy={cy - 10} r="2.5" />
            </g>}
            <text className="t3" textAnchor="middle" x={cx} y={ph >= 64 ? cy + 14 : cy + 4}>{model ? "No per-call context reported" : "API calls & cache reads plot from turn 1"}</text>
          </>}
      </>
    );
  }, [g, vx, n, s, W, pid, opener, model, standbyMax, ph, pw, cx, cy]); // xAt / yAt read only g and n; hover is not a dependency
  return (
    <div ref={ref} className="cs-time">
      {h >= 44 && <svg width={W} height={H} role="img" aria-label={s.length ? `Context per API call over ${plural(model?.turns ?? 0, "turn")}` : "No API call measured yet"} onPointerMove={n > 0 ? onMove : undefined} onPointerLeave={hover !== null ? () => setHover(null) : undefined}>
        {marks}
        {hp && <g className="ot-hv" pointerEvents="none">
          <line className="ot-hv-ln" x1={hx} x2={hx} y1={g.plot.t} y2={g.plot.b} />
          <circle className="ot-hv-pt" cx={hx} cy={hy} r="5" />
          <rect className="ot-hv-bg" x={tipX} y={g.plot.t + 3} width={tipW} height={18} rx={3} />
          <text className="ot-hv-tx" x={tipX + tipW / 2} y={g.plot.t + 15.5} textAnchor="middle">{tipText}</text>
        </g>}
      </svg>}
    </div>
  );
});

// ---- headline + provenance ----------------------------------------------------------------------------------------

export const Headline = memo(function Headline({ core, fallbackMax }: { core: Core | null; fallbackMax?: number | null }) {
  if (!core) {
    const win = fallbackMax && fallbackMax > 0 ? headline({ total: 0, max: fallbackMax, threshold: null, turnsLeft: null }).rest[0].replace(/^of /, "") : null;
    return <div className="cs-head"><b className="num">–</b><span className="rest">{win ? <><span className="win">{win} window</span> · </> : null}Context shows here after the first turn</span></div>;
  }
  const h = headline(core);
  return <div className="cs-head" data-testid="context-headline"><b className="num">{h.used}</b><span className="rest">{h.rest.map((r, i) => <span key={i} className={r.startsWith("compacts") || r.startsWith("at the compaction") ? "cmp" : undefined}>{i > 0 ? " · " : ""}{r}</span>)}</span></div>;
});

/** How much of the context is measured by the agent vs estimated by AURA: the signature, in one bar. */
export const ProvMeter = memo(function ProvMeter({ core, who }: { core: Core | null; who: string }) {
  const m = core && core.total > 0 ? Math.round((core.measured * 100) / core.total) : null;
  return (
    <div className="cs-prov" title="Solid: measured by the agent. Hatched: Partita's estimate.">
      <span className={`cs-pbar${m == null ? " standby" : ""}`} aria-hidden="true">{m != null ? <><i className="m" style={{ width: `${m}%` }} /><i className="e" style={{ width: `${100 - m}%` }} /></> : <><i className="m" style={{ width: "55%" }} /><i className="e" style={{ width: "45%" }} /></>}</span>
      <span>{m == null ? "solid = measured · hatched = estimate" : core!.measured >= core!.total ? `all measured by ${who}` : core!.measured <= 0 ? "all Partita estimates" : m === 0 ? <><b>&lt;1%</b> measured by {who} · <b>&gt;99%</b> Partita estimate</> : m === 100 ? <><b>&gt;99%</b> measured by {who} · <b>&lt;1%</b> Partita estimate</> : <><b>{m}%</b> measured by {who} · <b>{100 - m}%</b> Partita estimate</>}</span>
    </div>
  );
});

// ---- the ledgers --------------------------------------------------------------------------------------------------

function Card({ cls, label, sum, children, testid }: { cls: string; label: string; sum?: ReactNode; children: ReactNode; testid?: string }) {
  return (
    <section className={`cx-card ${cls}`} aria-label={label} data-testid={testid}>
      <div className="cx-ct"><span className="lab">{label}</span>{sum != null && <span className="sum">{sum}</span>}</div>
      {children}
    </section>
  );
}

const Sw = ({ kind, prov, alt = false }: { kind: LayerKind; prov: Prov; alt?: boolean }) => <i className={`cs-sw f-${family(kind)}${alt ? " alt" : ""}${prov === "estimate" ? " est" : ""}`} aria-hidden="true" />;
const val = (n: number, prov: Prov) => `${prov === "estimate" ? "≈" : ""}${tk(n)}`;

interface StartRow { k: string; target?: LayerRef; kind: LayerKind; prov: Prov; name: ReactNode; detail?: string; tokens: number | null }
const COVERED = new Set(["memory_files", "skills", "custom_agents", "slash_commands"]);

/** What is in context before the first prompt, as ledger rows: bedrock, the other start layers (MCP, an unsplit
 *  start), memory files, skills, custom agents, commands; and the deferred total (not in context). */
export function startRows(model: ContextModel | null, view: ContextView | null, core: Core | null): { rows: StartRow[]; deferred: number } {
  const o = view?.origins;
  const vo = view?.origin;
  const rows: StartRow[] = [];
  const nr = model?.notReported ?? new Set<string>();
  for (const l of core?.layers ?? []) if (l.kind === "bedrock") rows.push({ k: l.id, kind: l.kind, prov: l.prov, name: l.label, detail: "the agent's own", tokens: l.tokens });
  for (const l of core?.layers ?? []) if ((l.kind === "deposit" || l.kind === "start") && !COVERED.has(l.id)) rows.push({ k: l.id, kind: l.kind, prov: l.prov, name: l.label, tokens: l.tokens });
  const mem = model?.memory ?? [];
  const memShown = mem.length > 3 ? mem.slice(0, 2) : mem;
  for (const f of memShown) rows.push({ k: `memory:${f.path}`, target: { kind: "memory", name: f.path }, kind: "deposit", prov: provOf(o?.memory, vo), name: <span className="code">{f.path.replace(/^.*[\\/]/, "")}</span>, detail: f.kind, tokens: f.tokens });
  if (mem.length > memShown.length) {
    const rest = mem.slice(memShown.length);
    rows.push({ k: "mem-more", target: { kind: "memory", name: "" }, kind: "deposit", prov: provOf(o?.memory, vo), name: `+${plural(rest.length, "more memory file")}`, tokens: rest.reduce((a, f) => a + f.tokens, 0) });
  }
  const layerIds = new Set((core?.layers ?? []).map((l) => l.id));
  const stat = (k: string, label: string, one: string, v: { count: number; tokens: number } | null, sec: string, id: string) => {
    if (!v || nr.has(id)) return;
    // tokens only when they are a layer of the core (else they are not part of what is in context, e.g. an unsplit start)
    rows.push({ k, kind: "deposit", prov: provOf(o?.[sec], vo), name: label, detail: plural(v.count, one), tokens: v.tokens > 0 && layerIds.has(id) ? v.tokens : null });
  };
  stat("skills", "Skills", "skill", model?.skills ?? null, "skills", "skills");
  stat("agents", "Custom agents", "agent", model?.agents ?? null, "agents", "custom_agents");
  stat("commands", "Commands", "command", model?.commands ?? null, "commands", "slash_commands");
  return { rows, deferred: (model?.deferred ?? []).reduce((a, d) => a + d.tokens, 0) };
}

/** The rows the turns ledger wants: one per turn layer, then a head and one per tool (or one "no tool" line). */
export function turnRowsWanted(model: ContextModel | null, core: Core | null): number {
  const turns = (core?.layers ?? []).filter((l) => l.kind === "turn" || l.kind === "older").length;
  const tools = model?.tools.length ?? 0;
  return Math.max(1, turns) + (tools ? 1 + tools : 1);
}

/** What is in context before the first prompt: the agent's bedrock and what the session loaded; and what waits deferred. */
export const StartLedger = memo(function StartLedger({ model, view, core }: { model: ContextModel | null; view: ContextView | null; core: Core | null }) {
  const opener = useOpener();
  const { rows, deferred } = useMemo(() => startRows(model, view, core), [model, view, view?.origins, view?.origin, core]);
  const total = useMemo(
    () => (core?.layers ?? []).filter((l) => l.kind !== "turn" && l.kind !== "older").reduce((a, l) => a + l.tokens, 0),
    [core],
  );
  const empty = rows.length === 0 && deferred === 0;
  return (
    <Card cls="cx-start" label="Before the first prompt" sum={core ? `${tk(total)} in context` : "waiting for turn 1"} testid="ledger-start">
      <div className="cx-rows fill">
        {rows.map((r) => <div className={`cx-r${opener ? " act" : ""}`} key={r.k} {...(opener ? opener(r.target ?? layerRefOf(r.k, typeof r.name === "string" ? r.name : r.k, r.tokens ?? 0)) : {})}><Sw kind={r.kind} prov={r.prov} /><span className="nm">{r.name}</span><span className="dt">{r.detail}</span><span className="num">{r.tokens == null ? "" : val(r.tokens, r.prov)}</span></div>)}
        {deferred > 0 && <div className={`cx-r${opener ? " act" : ""}`} {...(opener ? opener({ kind: "mcp_all" }) : {})}><i className="cs-sw ghost" aria-hidden="true" /><span className="nm">On demand</span><span className="dt">deferred, not in context</span><span className="num">{tk(deferred)}</span></div>}
        {empty && (model ? <div className="cx-none">Nothing reported for the session's start</div> : <>
          <div className="cx-r standby"><Sw kind="bedrock" prov="measured" /><span className="nm">System prompt &amp; tools</span><span className="dt">agent bedrock</span><span className="num">–</span></div>
          <div className="cx-r standby"><Sw kind="deposit" prov="measured" /><span className="nm">MCP tools &amp; instructions</span><span className="dt">loaded at start</span><span className="num">–</span></div>
          <div className="cx-r standby"><Sw kind="deposit" prov="estimate" /><span className="nm">Memory, skills &amp; agents</span><span className="dt">project &amp; user</span><span className="num">–</span></div>
          <div className="cx-r standby"><i className="cs-sw ghost" aria-hidden="true" /><span className="nm">On demand</span><span className="dt">deferred tools</span><span className="num">–</span></div>
        </>)}
      </div>
    </Card>
  );
});

/** Each turn's layer with its tool and MCP calls (newest first), then the tools by calls. */
export const TurnsLedger = memo(function TurnsLedger({ model, view, core }: { model: ContextModel | null; view: ContextView | null; core: Core | null }) {
  const opener = useOpener();
  const [ref, { h }] = useSize<HTMLDivElement>();
  const max = Math.max(2, Math.floor(h / ROW));
  const turns = useMemo(() => (core?.layers ?? []).filter((l) => l.kind === "turn" || l.kind === "older").slice().reverse(), [core]);
  const calls = useMemo(() => new Map((view?.turn_tools ?? []).map((t) => [t.turn, t])), [view?.turn_tools]);
  const callsIn = (l: Layer) => { let c = 0, m = 0; for (let t = l.turns?.[0] ?? 0; t <= (l.turns?.[1] ?? -1); t++) { c += calls.get(t)?.calls ?? 0; m += calls.get(t)?.mcp_calls ?? 0; } return [c, m]; };
  const tools = model?.tools ?? [];
  const nT = Math.min(turns.length, Math.max(1, max - Math.min(tools.length, 3) - (tools.length ? 1 : 0)));
  const shownTurns = turns.slice(0, nT);
  const restTurns = turns.slice(nT);
  const nTools = Math.max(0, max - shownTurns.length - (restTurns.length ? 1 : 0) - 1);
  const totalCalls = model?.kpis.toolCalls;
  let ti = turns.length;
  return (
    <Card cls="cx-turns" label="Turns and tools" sum={core ? `${plural(Math.max(model?.turn ?? 0, ...turns.map((l) => l.turns?.[1] ?? 0)), "turn")}${totalCalls != null ? ` · ${plural(totalCalls, "tool call")}` : ""}` : "Awaiting counts"} testid="ledger-turns">
      <div className="cx-rows fill" ref={ref}>
        {shownTurns.map((l) => {
          const [c, m] = callsIn(l);
          ti--;
          return <div className={`cx-r${opener ? " act" : ""}`} key={l.id} {...(opener ? opener({ kind: "turn", label: l.label, tokens: l.tokens }) : {})}><Sw kind={l.kind} prov={l.prov} alt={ti % 2 === 1} /><span className="nm">{l.fall ? `${l.label}, ${l.fall.kind === "trim" ? "trimmed" : "compacted"}` : l.label}</span><span className="dt">{c > 0 ? `${plural(c, "call")}${m > 0 ? ` · ${m} MCP` : ""}` : ""}</span><span className="num">{l.prov === "estimate" ? "≈" : ""}+{tk(l.tokens)}</span></div>;
        })}
        {restTurns.length > 0 && <div className="cx-r more"><span className="nm">+{plural(restTurns.length, "older layer")}</span><span className="num">+{tk(restTurns.reduce((a, l) => a + l.tokens, 0))}</span></div>}
        {tools.length > 0 && nTools > 0 && <>
          <div className="cx-sub">Tools by calls{model?.toolTokensEst ? " · tokens are Partita estimates" : ""}</div>
          {tools.slice(0, nTools).map((t) => <div className="cx-r" key={t.label}><i className="cs-sw tool" aria-hidden="true" /><span className="nm code">{t.label}</span><span className="dt">{plural(t.calls, "call")}</span><span className="num">{t.tokens > 0 ? `${t.est ? "≈" : ""}${tk(t.tokens)}` : ""}</span></div>)}
          {tools.length > nTools && <div className="cx-r more"><span className="nm">+{plural(tools.length - nTools, "more tool")}</span></div>}
        </>}
        {turns.length === 0 && (model ? <div className="cx-none">No turn has grown the context yet</div> : <>
          <div className="cx-r standby"><Sw kind="turn" prov="measured" /><span className="nm">Turn 1</span><span className="dt">waiting for prompt</span><span className="num">–</span></div>
          <div className="cx-r standby"><Sw kind="turn" prov="measured" alt /><span className="nm">Later turns</span><span className="dt">one layer per turn</span><span className="num">–</span></div>
          <div className="cx-sub">Tools by calls</div>
          <div className="cx-r standby"><i className="cs-sw tool" aria-hidden="true" /><span className="nm">Tool &amp; MCP calls</span><span className="dt">counted per turn</span><span className="num">–</span></div>
        </>)}
        {turns.length > 0 && totalCalls === 0 && tools.length === 0 && <div className="cx-none">No tool call this session</div>}
      </div>
    </Card>
  );
});

const STATUS: Record<string, string> = { connected: "connected", configured: "configured", used: "used", pending: "pending" };

/** The MCP ledger: what each server costs (its tool definitions) vs whether it was called this session. */
export const McpLedger = memo(function McpLedger({ view, who, fill = false, maxRows = 10, minRows = 2 }: { view: ContextView | null; who: string; fill?: boolean; maxRows?: number; minRows?: number }) {
  const opener = useOpener();
  const [hd, { w }] = useSize<HTMLDivElement>();
  const [ref, { h }] = useSize<HTMLDivElement>();
  const note = useMemo(() => mcpInventoryNote(view, who), [view, view?.origins, view?.origin, view?.latest, who]);
  const g = useMemo(() => (view?.latest && !note ? mcpLedger(view) : null), [view, view?.latest, note]);
  const est = useMemo(() => (view ? provOf(view.origins?.mcp, view.origin) === "estimate" : false), [view, view?.origins, view?.origin]);
  const tokKnown = useMemo(() => !!g?.rows.some((r) => r.tokens > 0), [g]);
  const cols = w >= 620 ? 2 : 1;
  // content-sized: as many rows as the servers need (at most maxRows); filling: as many as the height holds
  const want = Math.max(1, Math.min(Math.max(minRows, maxRows), Math.max(minRows, Math.ceil((g?.rows.length ?? 0) / cols))));
  const per = fill ? Math.max(1, Math.floor(Math.max(0, h) / ROW)) : want;
  const columns = useMemo(() => (g ? fillColumns(g.rows, cols, per) : []), [g, cols, per]);
  const shown = useMemo(() => columns.reduce((a, c) => a + c.length, 0), [columns]);
  const down = useMemo(
    () => (g ? [g.down.needsAuth && `${g.down.needsAuth} need login`, g.down.failed && `${g.down.failed} failed`, g.down.disabled && `${g.down.disabled} disabled`].filter(Boolean).join(" · ") : ""),
    [g],
  );
  const sum = !g ? note : g.total === 0 ? "0 servers" : <>{plural(g.total, "server")} · <b>{g.called}</b> called · <b className={g.idle > 0 ? "idle" : undefined}>{g.idle}</b> never called{g.idleTokens > 0 ? ` · ${est ? "≈" : ""}${tk(g.idleTokens)} idle` : ""}</>;
  return (
    <Card cls="cx-mcp" label="MCP: cost vs use" sum={sum} testid="ledger-mcp">
      <div ref={hd} className="cx-mhd" style={{ gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))` }}>
        {Array.from({ length: cols }, (_, i) => <div className="cx-mr hd" key={i}><span>Server</span><span className="r">Tools</span><span className="r">Tokens</span><span className="r">Calls</span><span /></div>)}
      </div>
      <div ref={ref} className={`cx-mlist${fill ? " fill" : ""}`} style={{ gridTemplateColumns: `repeat(${cols}, minmax(0, 1fr))`, ...(fill ? {} : { height: per * ROW }) }}>
        {columns.map((col, i) => (
          <div key={i}>
            {col.map((r) => (
              <div className={`cx-mr${r.idle ? " idle" : ""}${opener ? " act" : ""}`} key={r.name} {...(opener ? opener({ kind: "mcp", name: r.name }) : {})} title={`${r.name} · ${STATUS[r.status] ?? r.status}${r.idle ? " · never called this session: a candidate to switch off" : ""}`}>
                <span className="nm"><i className={`dot ${r.status === "connected" || r.status === "used" ? "on" : "cf"}`} aria-hidden="true" />{r.name}</span>
                <span className="cnt">{r.tools > 0 ? r.tools : "–"}</span>
                <span className="num">{r.tokens > 0 ? `${est ? "≈" : ""}${tk(r.tokens)}` : "–"}</span>
                <span className="num">{r.calls}</span>
                <span className="flag">{r.idle ? "never called" : ""}</span>
              </div>
            ))}
          </div>
        ))}
        {g && g.rows.length === 0 && <div className="cx-none">{down ? "No server is up" : "No MCP servers listed"}</div>}
        {!g && !view?.latest && view?.supported !== false && <>
          <div>
            <div className="cx-mr standby"><span className="nm"><i className="dot cf" aria-hidden="true" />Connected MCP servers</span><span className="cnt">–</span><span className="num">–</span><span className="num">–</span><span className="flag">after turn 1</span></div>
            {per >= 2 && <div className="cx-mr standby"><span className="nm"><i className="dot cf" aria-hidden="true" />Idle tool definitions</span><span className="cnt">–</span><span className="num">–</span><span className="num">–</span><span className="flag">cost vs calls</span></div>}
          </div>
          {cols >= 2 && <div>
            <div className="cx-mr standby"><span className="nm"><i className="dot cf" aria-hidden="true" />Deferred MCP tools</span><span className="cnt">–</span><span className="num">–</span><span className="num">–</span><span className="flag">on demand</span></div>
            {per >= 2 && <div className="cx-mr standby"><span className="nm"><i className="dot cf" aria-hidden="true" />Switch off unused</span><span className="cnt">–</span><span className="num">–</span><span className="num">–</span><span className="flag">live toggle</span></div>}
          </div>}
        </>}
      </div>
      <div className="cx-mfoot">{[g && g.rows.length > shown ? `+${g.rows.length - shown} more servers` : "", down ? `Not connected: ${down}` : "", g && !tokKnown && g.rows.length > 0 ? `tokens per server: not reported by ${who}` : ""].filter(Boolean).join(" · ") || " "}</div>
    </Card>
  );
});

/** The legend and the ONE line of what nobody reports for this agent. */
export const NotVisible = memo(function NotVisible({ view, model, who, compact = false }: { view: ContextView | null; model: ContextModel | null; who: string; compact?: boolean }) {
  const nv = useMemo(() => (view ? notVisible(view, model) : []), [view, model]);
  return (
    <div className="cs-foot" data-testid="not-visible">
      <span className="lg"><i className="cs-sw f-turn" />{compact ? "measured" : `measured by ${who}`}</span>
      <span className="lg"><i className="cs-sw f-turn est" />Partita estimate</span>
      <span className="lg"><i className="cs-lim" />compaction</span>
      <span className="nv">{!view ? " " : nv.length ? <>Not visible for {who}: {nv.join(", ")}</> : <>Everything here is visible for {who}</>}</span>
    </div>
  );
});
