// The session's context bar, expanded: the same core sample as the Context window (screens/context/Strata.tsx), in
// one full-width panel. 1. Over time: context per API call, one numbered band per turn, the cache line, compaction and
// trim marks. 2. What fills it: bedrock, what loaded at start, then the turn layers, each with its tokens, solid when
// measured, hatched when aura's estimate. 3. The headline, the tool and MCP counts, the MCP servers never called, and
// ONE "not visible" line. It reads the view only while it is open (useContextView); the collapsed bar reads nothing.
import { memo, useEffect } from "react";
import { tk } from "../../state/contextModel";
import { mergeLayers } from "../../state/coreGeometry";
import { mcpLedger, type Core } from "../../state/coreSample";
import type { PanelMode } from "../../state/ctxPanel";
import { useContextView } from "../../state/useContextView";
import { CoreTape, coreSegs, family, Headline, NotVisible, OverTime, ProvMeter, useCore, type TapeSeg } from "./Strata";

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
/** Layers the log lists at most (the oldest turns fold into one band beyond). */
const LOG_MAX = 12;

/** The core's layers as a log: swatch (solid or hatched), name, tokens; bedrock first, newest turn last. */
const LayerLog = memo(function LayerLog({ core }: { core: Core }) {
  const layers = mergeLayers(core.layers, LOG_MAX);
  const nth: Record<string, number> = {};
  return (
    <div className="cp-log">
      {layers.map((l) => {
        const f = family(l.kind) === "older" ? "turn" : family(l.kind);
        const alt = (nth[f] = (nth[f] ?? -1) + 1) % 2 === 1;
        return (
          <div className="cp-lr" key={l.id} title={`${l.label}: ${l.prov === "estimate" ? "aura estimate" : "measured"}`}>
            <i className={`cs-sw f-${family(l.kind)}${alt ? " alt" : ""}${l.prov === "estimate" ? " est" : ""}`} aria-hidden="true" />
            <span className="nm">{l.fall ? `${l.label}, ${l.fall.kind === "trim" ? "trimmed" : "compacted"}` : l.label}</span>
            <span className="num">{l.prov === "estimate" ? "≈" : ""}{l.kind === "turn" || l.kind === "older" ? "+" : ""}{tk(l.tokens)}</span>
          </div>
        );
      })}
    </div>
  );
});

/** What the open panel knows, for the bar above it: while the panel is open the bar draws the same core (so the two
 *  never disagree, even when the agent's per-call usage and its own breakdown differ). */
export interface PanelView { threshold: number | null; max: number; total: number; segs: TapeSeg[] }

export function CorePanel({ id, who, fallbackMax, mode, onMode, onClose, onView, panelId, height }: {
  id: string; who: string; fallbackMax: number | null; mode: PanelMode; onMode: (m: PanelMode) => void; onClose: () => void;
  /** The view's own compaction point, for the bar above (it has only the log's otherwise). */
  onView: (v: PanelView | null) => void; panelId: string; height: number;
}) {
  const { view } = useContextView(id);
  const { model, core } = useCore(view, fallbackMax);
  const thr = core?.threshold ?? null, max = core?.max ?? 0;
  useEffect(() => { onView(core ? { threshold: thr, max, total: core.total, segs: coreSegs(core) } : null); }, [core, thr, max, onView]);
  const g = view?.latest ? mcpLedger(view) : null;
  const idle = g?.rows.filter((r) => r.idle) ?? [];
  const tools = model?.tools ?? [];
  const calls = model?.kpis.toolCalls ?? 0;
  return (
    <div id={panelId} className={`cp cp-${mode}`} role="region" aria-label="Context in detail" style={{ height }} data-testid="context-panel">
      <div className="cp-hd">
        <Headline core={core} />
        <div className="cp-mode" role="group" aria-label="Where the panel opens">
          <button type="button" aria-label="Dock in place" title="Dock in place: the panel pushes the transcript down" aria-pressed={mode === "dock"} onClick={() => onMode("dock")}>Dock</button>
          <button type="button" aria-label="Float over transcript" title="Float over the transcript: it does not move" aria-pressed={mode === "float"} onClick={() => onMode("float")}>Float</button>
        </div>
        <button type="button" className="cp-x" aria-label="Fold the context panel" title="Fold (Esc)" onClick={onClose}>
          <svg width="12" height="12" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true"><path d="M2.5 7.5 6 4l3.5 3.5" /></svg>
        </button>
      </div>
      <section className="cp-sec cp-time" aria-label="Over time">
        <div className="cp-lab">Over time<span>{model && model.series.length ? `${plural(model.series.length, "API call")} · ${plural(model.turns, "turn")} · one band per turn` : model ? `context per API call: not reported by ${who}` : ""}</span></div>
        <OverTime model={model} threshold={core?.threshold ?? null} />
      </section>
      <section className="cp-sec cp-fill" aria-label="What fills it">
        <div className="cp-lab">What fills it<span>{core ? `the ${tk(core.total)} used, oldest at the left` : ""}</span><ProvMeter core={core} who={who} /></div>
        {core ? <CoreTape segs={coreSegs(core)} size={Math.max(1, core.total)} compactAt={null} label={`${tk(core.total)} in context: bedrock, then what loaded at start, then one layer per turn`} /> : <div className="cs-tape" />}
        {core ? <LayerLog core={core} /> : <div className="cp-log"><span className="cp-none">Shows here after the first turn</span></div>}
      </section>
      <div className="cp-facts">
        <span><b>{calls}</b> tool call{calls === 1 ? "" : "s"}{tools.length ? ` (${tools.slice(0, 3).map((t) => `${t.label} ${t.calls}`).join(", ")}${tools.length > 3 ? ", …" : ""})` : ""}</span>
        <span><b>{g?.rows.length ?? 0}</b> MCP server{g?.rows.length === 1 ? "" : "s"} up · <b>{g?.called ?? 0}</b> called</span>
        <span className="idle">{idle.length ? <>Never called: {idle.slice(0, 4).map((r) => r.name).join(", ")}{idle.length > 4 ? ` +${idle.length - 4}` : ""}</> : g && g.rows.length ? "every MCP server was called" : ""}</span>
      </div>
      <NotVisible view={view} model={model} who={who} compact />
    </div>
  );
}
