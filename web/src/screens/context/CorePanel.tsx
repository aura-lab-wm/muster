// The session's context in full, in the right panel's Context tab: the same core sample as the Context window
// (screens/context/Strata.tsx), stacked for a tall panel. The headline and how much of it is measured; 1. Over time:
// context per API call, one numbered band per turn, the cache line, compaction and trim marks (it takes the height
// left); 2. What fills it: bedrock, what loaded at start, then the turn layers, each with its tokens, solid when
// measured, hatched when muster's estimate; 3. the tool and MCP counts, the MCP servers never called; and ONE "not
// visible" line. It reads the view only while the tab is open (useContextView); the bar above the transcript reads nothing.
import { memo, useEffect, useMemo } from "react";
import { tk } from "../../state/contextModel";
import { mergeLayers } from "../../state/coreGeometry";
import { mcpInventoryNote, mcpLedger, type Core } from "../../state/coreSample";
import { layerRefOf, type LayerRef } from "../../state/contextEdit";
import { useStoreActions } from "../../state/store";
import { useContextView } from "../../state/useContextView";
import { EditBar, EditProvider, LayerDrawer, useContextEdit } from "./Edit";
import { CoreTape, coreSegs, family, Headline, NotVisible, OverTime, overTimeNote, ProvMeter, useCore, type TapeSeg } from "./Strata";
import { useSize } from "./useSize";

/** Layers the log lists at most (the oldest turns fold into one band beyond). */
const LOG_MAX = 12;

/** The core's layers as a log: swatch (solid or hatched), name, tokens; bedrock first, newest turn last. */
type DisplayLayer = Core["layers"][number];
const LayerLog = memo(function LayerLog({ layers, cols, open, skills }: {
  layers: DisplayLayer[]; cols: number; open: (r: LayerRef) => void; skills?: number;
}) {
  const nth: Record<string, number> = {};
  // read down each column (oldest first), as many rows as the layers need (28 px hit target per row)
  return (
    <div className="cp-log" style={{ gridTemplateRows: `repeat(${Math.max(1, Math.ceil(layers.length / cols))}, 28px)` }}>
      {layers.map((l) => {
        const f = family(l.kind) === "older" ? "turn" : family(l.kind);
        const alt = (nth[f] = (nth[f] ?? -1) + 1) % 2 === 1;
        const target = layerRefOf(l.id, l.label, l.tokens);
        return (
          <button type="button" className="cp-lr act" key={l.id} data-open={target.kind}
            aria-haspopup="dialog" title={`Inspect ${l.label} · ${l.prov === "estimate" ? "Muster estimate" : "measured"}`}
            onClick={() => open(target)}>
            <i className={`cs-sw f-${family(l.kind)}${alt ? " alt" : ""}${l.prov === "estimate" ? " est" : ""}`} aria-hidden="true" />
            <span className="nm">{l.fall ? `${l.label}, ${l.fall.kind === "trim" ? "trimmed" : "compacted"}` : l.label}{l.id === "skills" && skills != null && ` (${skills})`}</span>
            <span className="num">{l.prov === "estimate" ? "≈" : ""}{l.kind === "turn" || l.kind === "older" ? "+" : ""}{tk(l.tokens)}</span>
          </button>
        );
      })}
    </div>
  );
});

/** Calm standby rows matching LayerLog's 2-row height so "What fills it" does not jump when turn 1 arrives. */
function StandbyLog({ cols }: { cols: number }) {
  const rows = cols >= 3 ? 2 : 2;
  return (
    <div className="cp-log standby" style={{ gridTemplateRows: `repeat(${rows}, 28px)` }}>
      <div className="cp-lr standby"><i className="cs-sw f-bedrock" aria-hidden="true" /><span className="nm">System prompt &amp; tools</span><span className="num">–</span></div>
      <div className="cp-lr standby"><i className="cs-sw f-deposit" aria-hidden="true" /><span className="nm">MCP &amp; instructions</span><span className="num">–</span></div>
      <div className="cp-lr standby"><i className="cs-sw f-deposit est" aria-hidden="true" /><span className="nm">Memory &amp; skills</span><span className="num">–</span></div>
      <div className="cp-lr standby"><i className="cs-sw f-turn" aria-hidden="true" /><span className="nm">Turn layers</span><span className="num">–</span></div>
      {cols >= 3 && <div className="cp-lr standby"><i className="cs-sw f-turn alt" aria-hidden="true" /><span className="nm">Tool results</span><span className="num">–</span></div>}
      {cols >= 3 && <div className="cp-lr standby"><i className="cs-sw ghost" aria-hidden="true" /><span className="nm">On-demand tools</span><span className="num">–</span></div>}
    </div>
  );
}

/** What the open panel knows, for the bar above it: while the panel is open the bar draws the same core (so the two
 *  never disagree, even when the agent's per-call usage and its own breakdown differ). */
export interface PanelView { threshold: number | null; max: number; total: number; segs: TapeSeg[]; /** the cache figure of the panel's own measurement (null: none that belongs to it) */ cache: number | null }

/** Memoised on its props (all stable while the session is shown): a streamed chunk renders the panel beside it, not this. */
export const CorePanel = memo(function CorePanel({ id, who, fallbackMax, onView, panelId }: {
  id: string; who: string; fallbackMax: number | null;
  /** The view's own compaction point and core, for the bar above the transcript (it has only the log's otherwise). */
  onView: (v: PanelView | null) => void; panelId: string;
}) {
  const { view } = useContextView(id);
  const { model, core } = useCore(view, fallbackMax);
  // the context edits, as in the Context window: the Changes bar, the layer drawers, the versions
  const { say } = useStoreActions();
  const edit = useContextEdit(id, view, say);
  const thr = core?.threshold ?? null, max = core?.max ?? 0;
  const segs = useMemo(() => (core ? coreSegs(core) : []), [core]);
  useEffect(() => { onView(core ? { threshold: thr, max, total: core.total, segs, cache: core.cache } : null); }, [core, thr, max, segs, onView]);
  const [fill, { w }] = useSize<HTMLElement>();
  const note = useMemo(() => mcpInventoryNote(view, who), [view, view?.origins, view?.origin, view?.latest, who]);
  const g = useMemo(() => (view?.latest && !note ? mcpLedger(view) : null), [view, view?.latest, note]);
  const idle = useMemo(() => g?.rows.filter((r) => r.idle) ?? [], [g]);
  const tools = model?.tools ?? [];
  const calls = model?.kpis.toolCalls;
  // Inventories can have named entries without occupying a measured layer in the context window.
  const visibleLayers = useMemo(() => (core ? mergeLayers(core.layers, LOG_MAX) : []), [core]);
  const unlayered = useMemo(() => {
    const inventory: { layer: string; label: string; count: number | undefined; target: LayerRef }[] = [
      { layer: "skills", label: "Skills", count: model?.skills?.count, target: { kind: "skills" } },
      { layer: "custom_agents", label: "Custom agents", count: model?.agents?.count, target: { kind: "agents" } },
      { layer: "slash_commands", label: "Commands", count: model?.commands?.count, target: { kind: "commands" } },
      { layer: "memory_files", label: "Memory files", count: model?.memory.length || undefined, target: { kind: "memory", name: "" } },
    ];
    return inventory.filter((i) => i.count != null && !visibleLayers.some((l) => l.id === i.layer));
  }, [model, visibleLayers]);
  const logCols = w >= 600 ? 3 : w >= 350 ? 2 : 1;
  const cacheHitPct = core && core.cache != null && core.total > 0 ? Math.min(100, Math.round((core.cache * 100) / core.total)) : null;
  const timeNote = overTimeNote(model, core, who);
  return (
    <EditProvider value={edit}>
    <div id={panelId} className="cp" role="region" aria-label="Context in detail" data-testid="context-panel">
      <div className="cp-hd">
        <Headline core={core} fallbackMax={fallbackMax} />
        <ProvMeter core={core} who={who} />
        <EditBar e={edit} who={who} live={view?.live ?? false} running={!!view?.running} compact viewLoaded={view !== null} />
      </div>
      <section className="cp-sec cp-time" aria-label="Over time">
        <div className="cp-lab">
          Over time
          <span title={cacheHitPct != null ? `${cacheHitPct}% cache hit (${tk(core!.cache!)} read) · ${timeNote}` : undefined}>
            {cacheHitPct != null && <><b style={{ color: "var(--cache)", fontWeight: 600 }}>{cacheHitPct}% cache</b>{" · "}</>}
            {timeNote}
          </span>
        </div>
        <OverTime model={model} threshold={core?.threshold ?? null} core={core} versions={view?.versions} fallbackMax={fallbackMax} />
      </section>
      <section ref={fill} className="cp-sec cp-fill" aria-label="What fills it">
        <div className="cp-lab">What fills it<span>{core ? `the ${tk(core.total)} used, oldest at the left` : fallbackMax ? `${tk(fallbackMax)} window · oldest at the left` : "oldest at the left"}</span></div>
        {core
          ? <CoreTape segs={segs} size={Math.max(1, core.total)} compactAt={null} label={`${tk(core.total)} in context: bedrock, then what loaded at start, then one layer per turn`} />
          : <div className="cs-tape standby" role="img" aria-label="Context breakdown appears after the first turn"><span className="cs-seg st-b">Bedrock</span><span className="cs-seg st-d">Loaded at start</span><span className="cs-seg st-t">Turn layers</span></div>}
        {core ? <LayerLog layers={visibleLayers} cols={logCols} open={edit.open} skills={model?.skills?.count} /> : <StandbyLog cols={logCols} />}
        {unlayered.length > 0 && <div className="cp-inventory" role="group" aria-label="Inventories">
          {unlayered.map((i) => <button type="button" className="cx-btn" key={i.layer} data-open={i.target.kind} aria-haspopup="dialog" onClick={() => edit.open(i.target)}>{i.label} ({i.count})</button>)}
        </div>}
      </section>
      <section className="cp-sec cp-facts" aria-label="Tools and MCP">
        <div className="cp-lab">Tools and MCP</div>
        <div className="cp-fr"><span className="k">Tool calls</span><span className="v">{calls == null ? "Awaiting counts" : <><b>{calls}</b>{tools.length ? ` ${tools.slice(0, 4).map((t) => `${t.label} ${t.calls}`).join(", ")}${tools.length > 4 ? `, +${tools.length - 4} more` : ""}` : ""}</>}</span></div>
        <div className="cp-fr act one" role="button" tabIndex={0} data-open="mcp_all" title="Open the MCP servers" onClick={() => edit.open({ kind: "mcp_all" })} onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); edit.open({ kind: "mcp_all" }); } }}><span className="k">MCP servers</span><span className="v">{g ? <><b>{g.total}</b> {g.total === 1 ? "server" : "servers"} · <b>{g.called}</b> called{idle.length > 0 && <span className="idle"> · never called: {idle.slice(0, 6).map((r) => r.name).join(", ")}{idle.length > 6 ? ` +${idle.length - 6}` : ""}</span>}</> : note}</span><span className="arr" aria-hidden="true">›</span></div>
      </section>
      <NotVisible view={view} model={model} who={who} compact />
    </div>
    {edit.drawer && <LayerDrawer id={id} view={view} who={who} at={edit.drawer} onClose={edit.close} onOpen={edit.open} />}
    </EditProvider>
  );
});
