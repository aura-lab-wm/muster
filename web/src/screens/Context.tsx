// The Context window (#/context/<session>): its own window, no app nav. The context window as a core sample: a strip of
// every live session across the top; the headline (used of the window, where this agent compacts, turns left at this
// pace); the core column (bedrock, what loaded at start, one layer per turn, up to the high-water line); over time per
// API call; the ledgers (what loaded at start, turns and tools, MCP cost vs use); ONE line of what nobody reports.
// ONE layout for every agent and every state. Solid = measured by the agent, hatched = aura's estimate. Colours come
// from the tokens only (styles/context.css). Data comes only through useContextView (contract C3).
import { lazy, Suspense, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { api } from "../api/client";
import type { ContextView } from "../api/types";
import { BrandIcon } from "../components/BrandIcon";
import { Chip } from "../components/ui";
import { displayOf, middleEllipsis, sizeTag, tildePath, userHome, whereName } from "../format";
import { tk, type ContextModel } from "../state/contextModel";
import type { Core } from "../state/coreSample";
import { useRoutes } from "../state/routes";
import { useSession } from "../api/queries";
import { useStore, useStoreSel } from "../state/store";
import { useContextView } from "../state/useContextView";
import { CoreColumn, CoreTape, coreSegs, Headline, overTimeNote, useCore, McpLedger, NotVisible, OverTime, ProvMeter, ROW, StartLedger, startRows, turnRowsWanted, TurnsLedger } from "./context/Strata";
import { EditBar, EditProvider, LayerDrawer, useContextEdit } from "./context/Edit";
import { Strip } from "./context/Strip";
import { useSize } from "./context/useSize";
import "./context/inspector.css";
import { useContextChanges } from "./context/useContextChanges";

const loadTrajectory = () => import("./context/Trajectory").then(m => ({ default: m.Trajectory }));
const loadInventory = () => import("./context/Inventory").then(m => ({ default: m.Inventory }));
const loadContextHistory = () => import("./context/ContextHistory").then(m => ({ default: m.ContextHistory }));
const preloadInspectorChunks = () => {
  void loadTrajectory();
  void loadContextHistory();
  void loadInventory();
};
const Trajectory = lazy(loadTrajectory);
const Inventory = lazy(loadInventory);
const ContextHistory = lazy(loadContextHistory);
const inspectorTabs = { overview: "Overview", trajectory: "Trajectory", history: "Context history", inventory: "Latest inventory" } as const;
type InspectorTab = keyof typeof inspectorTabs;

type SectionName = Exclude<InspectorTab, "overview">;
type Jump = { target: SectionName; serial: number };

function InspectorSections({ jump, sections, onSection }: { onSection: (section: SectionName) => void; jump: Jump; sections: Record<SectionName, ReactNode> }) {
  const root = useRef<HTMLDivElement>(null);
  const rafRef = useRef<number | null>(null);
  const lastSectionRef = useRef<SectionName>(jump.target);
  useLayoutEffect(() => {
    lastSectionRef.current = jump.target;
    const section = root.current?.querySelector<HTMLElement>(`[data-section="${jump.target}"]`);
    if (!section) return;
    section.scrollIntoView({ block: "start" });
    section.focus({ preventScroll: true });
  }, [jump]);
  useEffect(() => () => {
    if (rafRef.current != null) cancelAnimationFrame(rafRef.current);
  }, []);
  return <div className="ci-sections" ref={root} onScroll={() => {
    if (rafRef.current != null) return;
    rafRef.current = requestAnimationFrame(() => {
      rafRef.current = null;
      const viewport = root.current;
      if (!viewport) return;
      const boundary = viewport.getBoundingClientRect().top + 10;
      const nodes = Array.from(viewport.querySelectorAll<HTMLElement>(":scope > section"));
      const current = nodes.filter(section => section.getBoundingClientRect().top <= boundary).at(-1);
      const next = current?.dataset.section as SectionName | undefined;
      if (next && next !== lastSectionRef.current) {
        lastSectionRef.current = next;
        onSection(next);
      }
    });
  }}>
    {(Object.keys(sections) as SectionName[]).map(key =>
      <section key={key} data-section={key} aria-label={inspectorTabs[key]} tabIndex={-1}>{sections[key]}</section>
    )}
  </div>;
}

const ago = (ms: number) => {
  const s = Math.max(0, Math.round(ms / 1000));
  return s < 60 ? `${s} s ago` : s < 3600 ? `${Math.floor(s / 60)} min ago` : `${Math.floor(s / 3600)} h ago`;
};

/** "· 3 s ago": the only part of the page that ticks every second, so nothing else re-renders on the clock. */
function Ago({ since }: { since: number }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => { const t = setInterval(() => setNow(Date.now()), 1000); return () => clearInterval(t); }, []);
  return <>{ago(now - since)}</>;
}

const errText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** When the view last changed (a new turn, a new total, a new point), for "updated … ago". */
function useChangedAt(view: ContextView | null): number {
  const [at, setAt] = useState(() => Date.now());
  const key = view ? `${view.latest?.turn ?? "-"}:${view.latest?.total ?? "-"}:${view.series.length}:${view.live}` : "";
  const last = useRef(key);
  useEffect(() => { if (key !== last.current) { last.current = key; setAt(Date.now()); } }, [key]);
  return at;
}

const RefreshIcon = () => <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true"><path d="M13.5 8a5.5 5.5 0 1 1-1.8-4.1M13.5 2.5v3h-3" /></svg>;

export function ContextScreen({ id }: { id: string }) {
  const { sessions, agents, boot, select, say } = useStore();
  const summary = sessions.find((s) => s.id === id) ?? null;
  // only the one number this page needs from the session's log: a streamed chunk does not re-render the page
  const logSize = useStoreSel((c) => c.logs[id]?.context?.size ?? null);
  useEffect(() => { select(id); return () => select(null); }, [id, select]);
  // live: read once, then the server's pushes (contract C3)
  const { view, error, refreshing, refresh } = useContextView(id);
  const [tab, setTab] = useState<InspectorTab>("overview");
  const [selectedTurn, setSelectedTurn] = useState<number | null>(null);
  const [changeAt, setChangeAt] = useState<number>();
  const [changeId, setChangeId] = useState<number>();
  const [jump, setJump] = useState<Jump>({ target: "trajectory", serial: 0 });
  const [navigationKey, setNavigationKey] = useState(0);
  const goTo = useCallback((next: InspectorTab) => {
    setTab(next);
    if (next !== "overview") setJump(old => ({ target: next, serial: old.serial + 1 }));
  }, []);
  const changes = useContextChanges(id, tab !== "overview", view?.compactions_rev, view?.live);
  const visit = useCallback((next: SectionName, n: number, at?: number, eventId?: number) => {
    setSelectedTurn(n);
    setChangeAt(at);
    setChangeId(eventId);
    setNavigationKey(k => k + 1);
    goTo(next);
  }, [goTo]);
  const onContext = useCallback((n: number, at?: number, eventId?: number) => visit("history", n, at, eventId), [visit]);
  const onTrajectory = useCallback((n: number, eventId?: number) => visit("trajectory", n, undefined, eventId), [visit]);
  const changedHere = useChangedAt(view);
  const changedAt = view?.changed_at ?? changedHere;
  const detail = useSession(id);
  // Refresh asks the agent again (no model call); the new breakdown comes back as a push, the read is a fallback
  const [asking, setAsking] = useState(false);
  const onRefresh = async () => {
    if (asking) return;
    setAsking(true);
    try { await api.contextRefresh(id); window.setTimeout(refresh, 1200); }
    catch (e) { say(errText(e)); }
    finally { window.setTimeout(() => setAsking(false), 800); }
  };
  const busy = asking || refreshing;
  const doc = useRoutes(summary?.agent ?? "claude");
  const route = doc?.routes.find((r) => r.id === summary?.route) ?? null;

  const fallbackMax = logSize ?? summary?.context?.size ?? null;
  const { model, core } = useCore(view, fallbackMax);

  useEffect(() => {
    document.title = "Context · aura-ai";
    preloadInspectorChunks();
  }, []);

  const live = view?.live ?? (!!summary && summary.status !== "done" && summary.status !== "exited" && summary.status !== "error");
  const agentId = summary?.agent ?? view?.agent ?? "claude";
  const agentName = displayOf(agents, agentId);
  const agent = agents.find((a) => a.name === agentId);
  const modelName = (route?.model ?? summary?.label.split("·")[1]?.trim() ?? "").replace(/\s*\[[^\]]*\]$/, "");
  const home = userHome(boot?.home);
  const cwd = detail.data?.cwd ? middleEllipsis(tildePath(detail.data.cwd, home), 56) : null;
  const size = sizeTag(modelName, model?.max);
  const turn = model?.turn;
  const pct = core && core.max > 0 ? Math.min(100, (core.total * 100) / core.max) : null;
  const horizonSegs = useMemo(() => (core ? coreSegs(core).map(s => ({ ...s, text: undefined })) : []), [core]);
  const measuredPct = core && core.total > 0 ? Math.round((core.measured * 100) / core.total) : null;
  const edit = useContextEdit(id, view, say);

  return (
    <EditProvider value={edit}>
    <div className="cx-page">
      <Strip sessions={sessions} current={id} agents={agents} currentPct={pct} />
      <main className={tab === "overview" ? "cx-main" : "cx-main cx-inspecting"} aria-label="Context window">
        <header className="cx-hdr">
          <div className="cx-h1">
            <BrandIcon kind="agent" id={agentId} name={agentName} size={22} />
            <b className="cx-who">{agentName}{agent?.version ? ` ${agent.version}` : ""}</b>
            <span className="cx-chips">
              {summary && <span className="cx-chip keep">{summary.build} build</span>}
              {modelName && <span className="cx-chip" title={modelName}>{modelName}{size ? ` · ${size}` : ""}</span>}
              {route && <span className="cx-chip keep">{whereName(route)}</span>}
              {summary && <Chip billing={summary.billing} />}
              <span className="cx-where code">{[cwd, detail.data?.branch].filter(Boolean).join(" · ")}</span>
            </span>
            <span className="cx-live" role="status">
              <i className={`cx-dot${!live ? " off" : error && !view ? " warn" : ""}`} aria-hidden="true" />
              {error && !view ? `Could not read: ${error}` : turn != null ? live ? <>updated {view?.latest_in_turn ? "during" : "after"} turn {turn} · <Ago since={changedAt} /></> : `ended after turn ${turn}` : live ? "waiting for the first turn" : view ? "session ended" : "reading…"}
            </span>
            <button type="button" className="cx-btn" onClick={() => void onRefresh()} disabled={busy || !live} aria-busy={busy || undefined} title={!live ? "The session has ended" : undefined}>
              <RefreshIcon />{busy ? "Refreshing…" : "Refresh"}
            </button>
          </div>
          <nav className="ci-tabs" aria-label="Session inspector" onMouseEnter={preloadInspectorChunks} onFocus={preloadInspectorChunks}>
            {(Object.keys(inspectorTabs) as InspectorTab[]).map(key => <button key={key} type="button" aria-current={tab === key ? (key === "overview" ? "page" : "location") : undefined} onClick={() => goTo(key)}>{inspectorTabs[key]}</button>)}
            {tab !== "overview" && core && (
              <div className="ci-horizon" aria-label="Context horizon">
                <div className="ci-mini-tape" aria-hidden="true">
                  <CoreTape
                    segs={horizonSegs}
                    size={core.max}
                    compactAt={core.threshold != null && core.max > 0 ? core.threshold / core.max : null}
                    label="Context horizon tape"
                  />
                </div>
                <span className="ci-horizon-readout">
                  <b className="ci-horizon-num">{tk(core.total)}</b> of {tk(core.max)} ({Math.round(pct ?? 0)}%)
                </span>
                <span className="ci-prov-tag">
                  <i className={`cs-sw f-turn${core.measured < core.total ? " est" : ""}`} aria-hidden="true" />
                  {core.measured >= core.total
                    ? `Measured by ${agentName}`
                    : core.measured <= 0
                      ? "Aura estimate"
                      : `${measuredPct}% measured · ≈ est.`}
                </span>
              </div>
            )}
          </nav>
          {tab === "overview" && <><div className="cx-h2"><Headline core={core} fallbackMax={fallbackMax} /><ProvMeter core={core} who={agentName} /></div>
          <EditBar e={edit} who={agentName} live={live} running={!!view?.running} viewLoaded={view !== null} /></>}
        </header>
        {tab === "overview" ? <><Body model={model} core={core} view={view} who={agentName} fallbackMax={fallbackMax} />
        <NotVisible view={view} model={model} who={agentName} /></> :
        <Suspense fallback={<p role="status">Opening inspector…</p>}>
          <InspectorSections jump={jump} onSection={setTab} sections={{
            trajectory: <Trajectory id={id} turn={selectedTurn} onTurn={setSelectedTurn} changes={changes.report}
              changeId={changeId} navigationKey={navigationKey} onContext={onContext} />,
            history: <ContextHistory changes={changes} changeId={changeId} changeAt={changeAt} navigationKey={navigationKey}
              view={view} turn={selectedTurn} onTurn={setSelectedTurn} onTrajectory={onTrajectory} />,
            inventory: <Inventory id={id} view={view} who={agentName} />,
          }} />
        </Suspense>}
      </main>
      {edit.drawer && <LayerDrawer id={id} view={view} who={agentName} at={edit.drawer} onClose={edit.close} onOpen={edit.open} />}
    </div>
    </EditProvider>
  );
}

/** The same regions for every agent and every state; each sized to what the agent reports inside its region. */
const Body = memo(function Body({ model, core, view, who, fallbackMax }: { model: ContextModel | null; core: Core | null; view: ContextView | null; who: string; fallbackMax: number | null }) {
  // every card is as tall as what it holds; over time takes the rest (before turn 1, calm standby plots hold the exact same frame)
  const wait = !model;
  const s = startRows(model, view, core);
  const rows = Math.min(8, Math.max(wait ? 4 : 3, s.rows.length + (s.deferred > 0 ? 1 : 0), wait ? 4 : turnRowsWanted(model, core)));
  // card padding (9 + 10) + borders (2) + head (24 + 6) + the rows
  const ledgerH = 51 + rows * ROW;
  const [side, { h: sideH }] = useSize<HTMLDivElement>();
  // the MCP list gets what is left after over time's minimum (160), the ledgers, the gaps and its own chrome (~102)
  const mcpRows = Math.max(2, Math.min(10, Math.floor((sideH - 160 - ledgerH - 24 - 102) / ROW)));
  return (
    <div className="cx-body" data-panes="body">
      <section className="cx-card cx-core" aria-label="Core sample">
        <div className="cx-ct"><span className="lab">Core sample</span><span className="sum">oldest at the bottom</span></div>
        <CoreColumn core={core} />
      </section>
      <div ref={side} className="cx-side">
        <section className="cx-card cx-time" aria-label="Over time">
          <div className="cx-ct">
            <span className="lab">Over time</span>
            <span className="cx-leg"><span><i className="ln" />context per API call</span><span><i className="ch" />read from cache</span><span><i className="bd" />one band per turn</span></span>
            <span className="sum">{overTimeNote(model, core, who)}</span>
          </div>
          <OverTime model={model} threshold={core?.threshold ?? null} core={core} versions={view?.versions} fallbackMax={fallbackMax} />
        </section>
        <div className="cx-ledgers" data-panes="ledgers" style={{ height: ledgerH }}>
          <StartLedger model={model} view={view} core={core} />
          <TurnsLedger model={model} view={view} core={core} />
        </div>
        <McpLedger view={view} who={who} maxRows={mcpRows} minRows={2} />
      </div>
    </div>
  );
});
