// The core sample's pieces, shared by the Context window and the session's expandable context bar, so the two can never
// disagree: the core column (vertical), the core tape (sideways), the over-time chart, the headline, the provenance
// meter, the ledgers (what loads at start, turns and tools, MCP) and the ONE "not visible" line.
// Solid = measured by the agent, hatched = aura's estimate, the orange line = where THIS agent compacts.
import { memo, useContext, useId, useMemo, type KeyboardEvent, type ReactNode } from "react";
import type { ContextVersionMark, ContextView } from "../../api/types";
import { layerRefOf, versionXs, type LayerRef } from "../../state/contextEdit";
import { LayerOpen } from "./Edit";
import { fillColumns, growthGeometry, type TextItem } from "../../state/contextGeometry";
import { contextModel, tk, type ContextModel } from "../../state/contextModel";
import { coreGeometry, stepGeometry } from "../../state/coreGeometry";
import { coreSample, headline, mcpLedger, notVisible, provOf, type Core, type Layer, type LayerKind, type Prov } from "../../state/coreSample";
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

/** A start-ledger row's drawer: a memory file by its path, the rest by the layer's id. */
function startRef(k: string, label: string, tokens: number): LayerRef {
  if (k === "mem-more") return { kind: "memory", name: "" };
  if (k.includes("/") || k.includes("\\") || k.startsWith("~")) return { kind: "memory", name: k };
  return layerRefOf(k, label, tokens);
}

/** A ledger row's height (px), as in context.css. */
const ROW = 22;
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
  const g = coreGeometry(core, Math.max(h, 320), Math.max(w, 280));
  const c = g.core;
  return (
    <div ref={ref} className="cs-colwrap">
      <svg width={g.width} height={g.height} className="cs-col" role="img" aria-label={core ? `Context: ${tk(core.total)} used${core.threshold != null ? `, compacts at ${tk(core.threshold)}` : ""}` : "Context: no turn yet"}>
        <Hatches id={pid} />
        {g.gauge && <g>
          <rect className="cs-gauge" x={g.gauge.x + 0.5} y={g.gauge.y + 0.5} width={g.gauge.w - 1} height={g.gauge.h - 1} />
          <rect className="cs-gauge-used" x={g.gauge.x} y={g.gauge.usedY} width={g.gauge.w} height={Math.max(1.5, g.gauge.y + g.gauge.h - g.gauge.usedY)} />
          {g.gauge.thrY != null && <line className="cs-limit" x1={g.gauge.x - 1} x2={g.gauge.x + g.gauge.w + 1} y1={g.gauge.thrY} y2={g.gauge.thrY} />}
        </g>}
        {c.bufferTop != null && c.limitY != null && <rect style={{ fill: `url(#${pid}-bedrock)` }} className="cs-buffer" x={c.x} y={c.bufferTop} width={c.w} height={c.limitY - c.bufferTop} />}
        {g.layers.map((l) => (
          <rect key={l.id} className={`cs-l f-${family(l.kind)}${l.alt ? " alt" : ""}${l.prov === "estimate" ? " est" : ""}${opener ? " act" : ""}`} style={l.prov === "estimate" ? { fill: `url(#${pid}-${family(l.kind)})` } : undefined} x={c.x} y={l.y} width={c.w} height={l.h} {...(opener ? { ...opener(layerRefOf(l.id, l.label, l.tokens)), tabIndex: -1 } : {})}>
            <title>{`${l.label}: ${l.prov === "estimate" ? "≈" : ""}${tk(l.tokens)} (${l.prov === "estimate" ? "aura estimate" : "measured"})`}</title>
          </rect>
        ))}
        {g.falls.map((y, i) => <path key={i} className="cs-fall" d={wavy(c.x, c.x + c.w, y)} />)}
        <rect className={`cs-outline${c.empty ? " empty" : ""}`} x={c.x + 0.5} y={(c.limitY ?? c.top) + 0.5} width={c.w - 1} height={c.bottom - (c.limitY ?? c.top) - 1} />
        {c.broken && c.breakY != null && <g className="cs-break">
          <rect className="cs-break-gap" x={c.x - 2} y={c.breakY - 4} width={c.w + 4} height={8} />
          <path d={zig(c.x - 2, c.x + c.w + 2, c.breakY - 4)} /><path d={zig(c.x - 2, c.x + c.w + 2, c.breakY + 4)} />
        </g>}
        {c.limitY != null && <line className={c.limit === "compaction" ? "cs-limit" : "cs-window"} x1={c.x - 4} x2={c.x + c.w + 4} y1={c.limitY} y2={c.limitY} />}
        {g.cache && <rect className="cs-cache" x={g.cache.x} y={g.cache.y1} width={3} height={g.cache.y2 - g.cache.y1} />}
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
export function CoreTape({ segs, size, compactAt, label }: { segs: TapeSeg[]; size: number; compactAt: number | null; label: string }) {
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
}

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
  if (!model) return "Each API call adds a point from the first turn on";
  if (model.series.length) return `${plural(model.series.length, "API call")} · ${plural(model.turns, "turn")} · one band per turn`;
  const est = (core?.layers ?? []).some((l) => (l.kind === "turn" || l.kind === "older") && l.prov === "estimate");
  return `per-call context not reported by ${who}; turns from ${est ? "aura's estimate" : `${who}'s totals`}`;
}

/** Over time: context per API call; for an agent that reports none, the core's turn layers as steps; before the first
 *  turn, nothing (the card folds to its head line). */
export const OverTime = memo(function OverTime({ model, threshold, core = null, versions }: { model: ContextModel | null; threshold: number | null; core?: Core | null; versions?: ContextVersionMark[] }) {
  if (model && model.series.length === 0 && core) return <Steps core={core} />;
  return <PerCall model={model} threshold={threshold} versions={versions} />;
});

/** The core's turn layers over turns, one step each (a merged band is one step), hatched where aura estimated them. */
const Steps = memo(function Steps({ core }: { core: Core }) {
  const [ref, { w, h }] = useSize<HTMLDivElement>();
  const pid = useId().replace(/:/g, "");
  const W = Math.max(w, 240), H = Math.max(h, 60);
  const g = stepGeometry(core, W, H);
  return (
    <div ref={ref} className="cs-time">
      {h >= 44 && <svg width={W} height={H} role="img" aria-label={`Context over turns: ${g.steps.map((x) => `${x.label} ${tk(x.total)}`).join(", ")}`}>
        <Hatches id={pid} />
        {g.grid.map((y, i) => <line key={i} className="ot-gr" x1={g.plot.l} x2={g.plot.r} y1={y} y2={y} />)}
        {g.steps.map((x) => (
          <g key={x.id}>
            <rect className="ot-ar" x={x.x} y={x.y0} width={x.w} height={Math.max(0, g.plot.b - x.y0)} />
            <rect className={`cs-l f-${family(x.kind)}${x.alt ? " alt" : ""}${x.prov === "estimate" ? " est" : ""}`} style={x.prov === "estimate" ? { fill: `url(#${pid}-${family(x.kind)})` } : undefined} x={x.x} y={x.y1} width={x.w} height={Math.max(1, x.y0 - x.y1)} />
          </g>
        ))}
        {g.limitY != null && <line className="cs-limit" x1={g.plot.l} x2={g.plot.r} y1={g.limitY} y2={g.limitY} />}
        {g.texts.map((t) => <Txt key={t.id} t={t} />)}
      </svg>}
    </div>
  );
});

const PerCall = memo(function PerCall({ model, threshold, versions }: { model: ContextModel | null; threshold: number | null; versions?: ContextVersionMark[] }) {
  const opener = useOpener();
  const [ref, { w, h }] = useSize<HTMLDivElement>();
  const s = model?.series ?? [];
  const W = Math.max(w, 240), H = Math.max(h, 60);
  const g = growthGeometry(s, model?.trims ?? [], W, H, threshold);
  // the versions as horizons: a dashed line where each took effect, its number at the top
  const vx = versions?.length ? versionXs(s, versions, g.plot) : [];
  // a tag only where it does not touch the one before it (a version's line always shows; its title names it)
  let lastTag = -Infinity;
  const tags = new Set<number>();
  for (const v of [...vx].sort((a, b) => a.x - b.x)) { if (v.x - lastTag >= 26) { tags.add(v.n); lastTag = v.x; } }
  const tagX = (x: number) => Math.min(Math.max(x, g.plot.l + 11), W - 12);
  return (
    <div ref={ref} className="cs-time">
      {h >= 44 && <svg width={W} height={H} role="img" aria-label={s.length ? `Context per API call over ${plural(model?.turns ?? 0, "turn")}` : "No API call measured yet"}>
        {g.bands.map((b) => <rect key={b.turn} className={`ot-band${b.alt ? " alt" : ""}`} x={b.x1} y={g.plot.t} width={Math.max(0, b.x2 - b.x1)} height={Math.max(0, g.plot.b - g.plot.t)} />)}
        {g.grid.map((y, i) => <line key={i} className="ot-gr" x1={g.plot.l} x2={g.plot.r} y1={y} y2={y} />)}
        {g.limitY != null && <line className="cs-limit" x1={g.plot.l} x2={g.plot.r} y1={g.limitY} y2={g.limitY} />}
        {g.area && <path className="ot-ar" d={g.area} />}
        {g.cache && <path className="ot-cache" d={g.cache} />}
        {g.line && <path className="ot-line" d={g.line} />}
        {g.trims.map((t, i) => <g key={`t${i}`}><line className="ot-tl" x1={t.x} x2={t.x} y1={Math.min(t.y0, t.y) - 2} y2={t.y} /><circle className="ot-td" cx={t.x} cy={t.y} r="3" /></g>)}
        {g.compactions.map((t, i) => <g key={`c${i}`}><line className="ot-cl" x1={t.x} x2={t.x} y1={t.y0} y2={t.y} /><rect className="ot-cd" x={t.x - 3} y={t.y - 3} width="6" height="6" /></g>)}
        {g.last && <circle className="ot-last" cx={g.last.x} cy={g.last.y} r="3.5" />}
        {vx.map((v) => (
          <g key={`v${v.n}`} className="ot-v" data-version={v.n} {...(opener ? opener({ kind: "versions", n: v.n }) : {})}>
            <title>{`v${v.n}: ${v.summary}`}</title>
            <line className="ot-vl" x1={v.x} x2={v.x} y1={g.plot.t - 14} y2={g.plot.b} />
            {tags.has(v.n) && <rect className="ot-vt" x={tagX(v.x) - 11} y={g.plot.t - 21} width={22} height={13} rx={2} />}
            {tags.has(v.n) && <text className="ot-vn" textAnchor="middle" x={tagX(v.x)} y={g.plot.t - 11}>{`v${v.n}`}</text>}
          </g>
        ))}
        {g.texts.map((t) => <Txt key={t.id} t={t} />)}
        {s.length === 0 && <text className="t3" textAnchor="middle" x={W / 2} y={H / 2 + 4}>{model ? "The agent reports no context per API call" : "Each API call adds a point from the first turn on"}</text>}
      </svg>}
    </div>
  );
});

// ---- headline + provenance ----------------------------------------------------------------------------------------

export function Headline({ core }: { core: Core | null }) {
  if (!core) return <div className="cs-head"><b className="num">–</b><span className="rest">The context shows here after the first turn</span></div>;
  const h = headline(core);
  return <div className="cs-head" data-testid="context-headline"><b className="num">{h.used}</b><span className="rest">{h.rest.map((r, i) => <span key={i} className={r.startsWith("compacts") ? "cmp" : undefined}>{i > 0 ? " · " : ""}{r}</span>)}</span></div>;
}

/** How much of the context is measured by the agent vs estimated by aura: the signature, in one bar. */
export function ProvMeter({ core, who }: { core: Core | null; who: string }) {
  const m = core && core.total > 0 ? Math.round((core.measured * 100) / core.total) : null;
  return (
    <div className="cs-prov" title="Solid: measured by the agent. Hatched: aura's estimate.">
      <span className="cs-pbar" aria-hidden="true">{m != null && <><i className="m" style={{ width: `${m}%` }} /><i className="e" style={{ width: `${100 - m}%` }} /></>}</span>
      <span>{m == null ? "–" : core!.measured >= core!.total ? `all measured by ${who}` : core!.measured <= 0 ? "all aura estimates" : m === 0 ? <><b>&lt;1%</b> measured by {who} · <b>&gt;99%</b> aura estimate</> : m === 100 ? <><b>&gt;99%</b> measured by {who} · <b>&lt;1%</b> aura estimate</> : <><b>{m}%</b> measured by {who} · <b>{100 - m}%</b> aura estimate</>}</span>
    </div>
  );
}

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

interface StartRow { k: string; kind: LayerKind; prov: Prov; name: ReactNode; detail?: string; tokens: number | null }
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
  for (const f of memShown) rows.push({ k: f.path, kind: "deposit", prov: provOf(o?.memory, vo), name: <span className="code">{f.path.replace(/^.*[\\/]/, "")}</span>, detail: f.kind, tokens: f.tokens });
  if (mem.length > memShown.length) {
    const rest = mem.slice(memShown.length);
    rows.push({ k: "mem-more", kind: "deposit", prov: provOf(o?.memory, vo), name: `+${plural(rest.length, "more memory file")}`, tokens: rest.reduce((a, f) => a + f.tokens, 0) });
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
  const { rows, deferred } = startRows(model, view, core);
  const total = (core?.layers ?? []).filter((l) => l.kind !== "turn" && l.kind !== "older").reduce((a, l) => a + l.tokens, 0);
  return (
    <Card cls="cx-start" label="Before the first prompt" sum={core ? `${tk(total)} in context` : null} testid="ledger-start">
      <div className="cx-rows fill">
        {rows.map((r) => <div className={`cx-r${opener ? " act" : ""}`} key={r.k} {...(opener ? opener(startRef(r.k, typeof r.name === "string" ? r.name : r.k, r.tokens ?? 0)) : {})}><Sw kind={r.kind} prov={r.prov} /><span className="nm">{r.name}</span><span className="dt">{r.detail}</span><span className="num">{r.tokens == null ? "" : val(r.tokens, r.prov)}</span></div>)}
        {deferred > 0 && <div className={`cx-r${opener ? " act" : ""}`} {...(opener ? opener({ kind: "mcp_all" }) : {})}><i className="cs-sw ghost" aria-hidden="true" /><span className="nm">On demand</span><span className="dt">deferred, not in context</span><span className="num">{tk(deferred)}</span></div>}
        {rows.length === 0 && deferred === 0 && <div className="cx-none">{model ? "Nothing reported for the session's start" : "Shows here after the first turn"}</div>}
      </div>
    </Card>
  );
});

/** Each turn's layer with its tool and MCP calls (newest first), then the tools by calls. */
export const TurnsLedger = memo(function TurnsLedger({ model, view, core }: { model: ContextModel | null; view: ContextView | null; core: Core | null }) {
  const opener = useOpener();
  const [ref, { h }] = useSize<HTMLDivElement>();
  const max = Math.max(2, Math.floor(h / ROW));
  const turns = (core?.layers ?? []).filter((l) => l.kind === "turn" || l.kind === "older").slice().reverse();
  const calls = new Map((view?.turn_tools ?? []).map((t) => [t.turn, t]));
  const callsIn = (l: Layer) => { let c = 0, m = 0; for (let t = l.turns?.[0] ?? 0; t <= (l.turns?.[1] ?? -1); t++) { c += calls.get(t)?.calls ?? 0; m += calls.get(t)?.mcp_calls ?? 0; } return [c, m]; };
  const tools = model?.tools ?? [];
  const nT = Math.min(turns.length, Math.max(1, max - Math.min(tools.length, 3) - (tools.length ? 1 : 0)));
  const shownTurns = turns.slice(0, nT);
  const restTurns = turns.slice(nT);
  const nTools = Math.max(0, max - shownTurns.length - (restTurns.length ? 1 : 0) - 1);
  const totalCalls = model?.kpis.toolCalls ?? 0;
  let ti = turns.length;
  return (
    <Card cls="cx-turns" label="Turns and tools" sum={core ? `${plural(Math.max(model?.turn ?? 0, ...turns.map((l) => l.turns?.[1] ?? 0)), "turn")} · ${plural(totalCalls, "tool call")}` : null} testid="ledger-turns">
      <div className="cx-rows fill" ref={ref}>
        {shownTurns.map((l) => {
          const [c, m] = callsIn(l);
          ti--;
          return <div className={`cx-r${opener ? " act" : ""}`} key={l.id} {...(opener ? opener({ kind: "turn", label: l.label, tokens: l.tokens }) : {})}><Sw kind={l.kind} prov={l.prov} alt={ti % 2 === 1} /><span className="nm">{l.fall ? `${l.label}, ${l.fall.kind === "trim" ? "trimmed" : "compacted"}` : l.label}</span><span className="dt">{c > 0 ? `${plural(c, "call")}${m > 0 ? ` · ${m} MCP` : ""}` : ""}</span><span className="num">{l.prov === "estimate" ? "≈" : ""}+{tk(l.tokens)}</span></div>;
        })}
        {restTurns.length > 0 && <div className="cx-r more"><span className="nm">+{plural(restTurns.length, "older layer")}</span><span className="num">+{tk(restTurns.reduce((a, l) => a + l.tokens, 0))}</span></div>}
        {tools.length > 0 && nTools > 0 && <>
          <div className="cx-sub">Tools by calls{model?.toolTokensEst ? " · tokens are aura estimates" : ""}</div>
          {tools.slice(0, nTools).map((t) => <div className="cx-r" key={t.label}><i className="cs-sw tool" aria-hidden="true" /><span className="nm code">{t.label}</span><span className="dt">{plural(t.calls, "call")}</span><span className="num">{t.tokens > 0 ? `${t.est ? "≈" : ""}${tk(t.tokens)}` : ""}</span></div>)}
          {tools.length > nTools && <div className="cx-r more"><span className="nm">+{plural(tools.length - nTools, "more tool")}</span></div>}
        </>}
        {turns.length === 0 && <div className="cx-none">{model ? "No turn has grown the context yet" : "Shows here after the first turn"}</div>}
        {turns.length > 0 && tools.length === 0 && <div className="cx-none">No tool call this session</div>}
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
  const g = view?.latest ? mcpLedger(view) : null;
  const est = view ? provOf(view.origins?.mcp, view.origin) === "estimate" : false;
  const tokKnown = !!g?.rows.some((r) => r.tokens > 0);
  const cols = w >= 620 ? 2 : 1;
  // content-sized: as many rows as the servers need (at most maxRows); filling: as many as the height holds
  const want = Math.max(1, Math.min(Math.max(minRows, maxRows), Math.max(minRows, Math.ceil((g?.rows.length ?? 0) / cols))));
  const per = fill ? Math.max(1, Math.floor(Math.max(0, h) / ROW)) : want;
  const columns = g ? fillColumns(g.rows, cols, per) : [];
  const shown = columns.reduce((a, c) => a + c.length, 0);
  const down = g ? [g.down.needsAuth && `${g.down.needsAuth} need login`, g.down.failed && `${g.down.failed} failed`, g.down.disabled && `${g.down.disabled} disabled`].filter(Boolean).join(" · ") : "";
  const sum = !g ? null : g.rows.length + g.down.needsAuth + g.down.failed + g.down.disabled === 0 ? `no MCP server for ${who}` : <>{plural(g.rows.length, "server")} up · <b>{g.called}</b> called · <b className="idle">{g.idle}</b> never called{g.idleTokens > 0 ? ` · ${est ? "≈" : ""}${tk(g.idleTokens)} idle` : ""}</>;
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
        {g && g.rows.length === 0 && <div className="cx-none">{down ? "No server is up" : "No MCP server"}</div>}
        {!g && <div className="cx-none">Shows here after the first turn</div>}
      </div>
      <div className="cx-mfoot">{[g && g.rows.length > shown ? `+${g.rows.length - shown} more servers` : "", down ? `Not connected: ${down}` : "", g && !tokKnown && g.rows.length > 0 ? `tokens per server: not reported by ${who}` : ""].filter(Boolean).join(" · ") || " "}</div>
    </Card>
  );
});

/** The legend and the ONE line of what nobody reports for this agent. */
export function NotVisible({ view, model, who, compact = false }: { view: ContextView | null; model: ContextModel | null; who: string; compact?: boolean }) {
  const nv = view ? notVisible(view, model) : [];
  return (
    <div className="cs-foot" data-testid="not-visible">
      <span className="lg"><i className="cs-sw f-turn" />{compact ? "measured" : `measured by ${who}`}</span>
      <span className="lg"><i className="cs-sw f-turn est" />aura estimate</span>
      <span className="lg"><i className="cs-lim" />compaction</span>
      <span className="nv">{!view ? " " : nv.length ? <>Not visible for {who}: {nv.join(", ")}</> : <>Everything here is visible for {who}</>}</span>
    </div>
  );
}
