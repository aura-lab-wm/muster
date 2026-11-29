// The Context window (#/context/<session>): its own window, no app nav. The context window as a core sample: a strip of
// every live session across the top; the headline (used of the window, where this agent compacts, turns left at this
// pace); the core column (bedrock, what loaded at start, one layer per turn, up to the high-water line); over time per
// API call; the ledgers (what loaded at start, turns and tools, MCP cost vs use); ONE line of what nobody reports.
// ONE layout for every agent and every state. Solid = measured by the agent, hatched = aura's estimate. Colours come
// from the tokens only (styles/context.css). Data comes only through useContextView (contract C3).
import { lazy, Suspense, memo, useCallback, useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { api } from "../api/client";
import type { ContextView } from "../api/types";
import { BrandIcon } from "../components/BrandIcon";
import { Chip } from "../components/ui";
import { displayOf, middleEllipsis, sizeTag, tildePath, tokens, userHome, whereName } from "../format";
import type { ContextModel } from "../state/contextModel";
import type { Core } from "../state/coreSample";
import { useRoutes } from "../state/routes";
import { useSession } from "../api/queries";
import { useStore, useStoreSel } from "../state/store";
import { useContextView } from "../state/useContextView";
import { CoreColumn, family, Headline, overTimeNote, useCore, McpLedger, NotVisible, OverTime, ProvMeter, ROW, StartLedger, startRows, turnRowsWanted, TurnsLedger } from "./context/Strata";
import { EditBar, EditProvider, LayerDrawer, useContextEdit } from "./context/Edit";
import { Strip } from "./context/Strip";
import { useSize } from "./context/useSize";
import "./context/inspector.css";
import { useContextChanges } from "./context/useContextChanges";
import { sectionAtBoundary } from "./context/sectionAtBoundary";

const loadTrajectory = () => import("./context/Trajectory").then(m => ({ default: m.Trajectory }));
const loadInventory = () => import("./context/Inventory").then(m => ({ default: m.Inventory }));
const loadContextHistory = () => import("./context/ContextHistory").then(m => ({ default: m.ContextHistory }));
const loadCacheLab = () => import("./context/CacheLab").then(m => ({ default: m.CacheLab }));
const loadPatcherBridge = () => import("./context/PatcherBridge").then(m => ({ default: m.PatcherBridge }));
/** Fetch the inspector section chunks ahead of the click (a failed fetch is retried by the real render, so it is dropped here). */
const preloadInspectorChunks = () => {
  for (const load of [loadTrajectory, loadContextHistory, loadInventory, loadCacheLab, loadPatcherBridge]) load().catch(() => undefined);
};
const Trajectory = lazy(loadTrajectory);
const Inventory = lazy(loadInventory);
const ContextHistory = lazy(loadContextHistory);
const CacheLab = lazy(loadCacheLab);
const PatcherBridge = lazy(loadPatcherBridge);
const PATCHER_SUPPORTED_AGENTS = new Set(["claude", "codex", "qwen", "kimi", "agy", "grok"]);
const inspectorTabs = { overview: "Overview", trajectory: "Trajectory", history: "Context history", inventory: "Latest inventory", cache: "Cache & patcher" } as const;
type InspectorTab = keyof typeof inspectorTabs;

type SectionName = Exclude<InspectorTab, "overview">;
type Jump = { target: SectionName; serial: number };

function InspectorSections({ jump, sections, onSection }: { onSection: (section: SectionName) => void; jump: Jump; sections: Record<SectionName, ReactNode> }) {
  const root = useRef<HTMLDivElement>(null);
  const rafRef = useRef<number | null>(null);
  const lastSectionRef = useRef<SectionName>(jump.target);
  useLayoutEffect(() => {
    lastSectionRef.current = jump.target;
    const vp = root.current;
    const section = vp?.querySelector<HTMLElement>(`[data-section="${jump.target}"]`);
    if (!vp || !section) return;
    vp.scrollTop += section.getBoundingClientRect().top - vp.getBoundingClientRect().top;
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
      const tops = Array.from(viewport.querySelectorAll<HTMLElement>(":scope > section"), node => ({ name: node.dataset.section as SectionName, top: node.getBoundingClientRect().top }));
      const next = sectionAtBoundary(tops, boundary);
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
  const [simDelta, setSimDelta] = useState<{ delta: number; label: string; seq: number } | null>(null);
  const cacheSectionRef = useRef<HTMLDivElement>(null);
  useEffect(() => { setSimDelta(null); }, [id]);
  const onSimulateDelta = useCallback((delta: number, label: string) => {
    setSimDelta(prev => ({ delta, label, seq: (prev?.seq ?? 0) + 1 }));
    requestAnimationFrame(() => {
      const sim = cacheSectionRef.current?.querySelector<HTMLElement>("[data-cache-sim], .cl-sim-body") ?? cacheSectionRef.current;
      sim?.scrollIntoView({ behavior: "smooth", block: "nearest" });
    });
  }, []);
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
  // the server stamps every change itself; only a view without that stamp is timed here (a second render per push otherwise)
  const changedHere = useChangedAt(view?.changed_at == null ? view : null);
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
  const logTurns = useStoreSel((c) => c.logs[id]?.turns.length ?? null);

  useEffect(() => {
    document.title = "Context · Partita";
    // when the page is idle, so the first paint of the overview never waits behind them; hover or focus on the tabs asks sooner
    if (typeof window.requestIdleCallback === "function") {
      const h = window.requestIdleCallback(preloadInspectorChunks, { timeout: 2000 });
      return () => window.cancelIdleCallback(h);
    }
    const t = window.setTimeout(preloadInspectorChunks, 300);
    return () => window.clearTimeout(t);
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
  const edit = useContextEdit(id, view, say);
  const totalTurns = logTurns ?? turn ?? null;
  const changeCount = changes.report?.events?.length ?? null;
  const skillCount = view?.latest?.skills?.count ?? null;
  const cachePct = core && core.cache != null && core.total > 0 ? Math.round((core.cache * 100) / core.total) : null;
  const cacheBusts = (() => {
    const pts = view?.series;
    if (!pts || pts.length < 2) return 0;
    let busts = 0;
    let prevCache: number | null = null;
    for (const p of pts) {
      if (p.cache_read == null) continue;
      if (prevCache != null && prevCache >= 1000 && p.cache_read < prevCache * 0.5) busts++;
      prevCache = p.cache_read;
    }
    return busts;
  })();
  const cacheBadge = cacheBusts > 0
    ? `${cacheBusts} ${cacheBusts === 1 ? "bust" : "busts"}`
    : cachePct != null
      ? `${cachePct}%`
      : core?.cache != null
        ? tokens(core.cache)
        : undefined;
  const tabBadges: Partial<Record<InspectorTab, string>> = {
    trajectory: totalTurns != null && totalTurns > 0 ? `${totalTurns} ${totalTurns === 1 ? "turn" : "turns"}` : undefined,
    history: changeCount != null && changeCount > 0 ? `${changeCount} ${changeCount === 1 ? "change" : "changes"}` : view?.series.length ? `${view.series.length} pts` : undefined,
    inventory: skillCount != null ? `${skillCount.toLocaleString()} skills` : undefined,
    cache: cacheBadge,
  };
  const limitTokens = core && core.max > 0 ? core.max : fallbackMax && fallbackMax > 0 ? fallbackMax : null;
  const usedLabel = core ? tokens(core.total) : "–";
  const limitLabel = limitTokens != null ? tokens(limitTokens) : "–";
  const pctLabel = pct != null ? `${pct < 1 && pct > 0 ? "<1" : Math.round(pct)}%` : null;
  const measuredPct = core && core.total > 0 ? Math.round((core.measured * 100) / core.total) : 100;
  const allMeasured = !!core && core.measured >= core.total;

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
          <div className="ci-bar" style={{ gap: "8px 10px" }}>
            <nav className="ci-tabs" aria-label="Session inspector" onPointerEnter={preloadInspectorChunks} onFocus={preloadInspectorChunks}>
              {(Object.keys(inspectorTabs) as InspectorTab[]).map(key => (
                <button
                  key={key}
                  type="button"
                  style={{ padding: "0 9px", gap: 5 }}
                  data-badge={tabBadges[key]}
                  aria-current={tab === key ? (key === "overview" ? "page" : "location") : undefined}
                  onClick={() => goTo(key)}
                >
                  {inspectorTabs[key]}
                </button>
              ))}
            </nav>
            <div className="ci-horizon" style={{ gap: 8, padding: "3px 8px" }} title="Live session token budget and cache telemetry">
              {core ? (
                <span className="ci-mini-tape cs-tape" style={{ width: 76 }} aria-hidden="true">
                  {core.layers.map((layer) => {
                    const denom = Math.max(core.max, core.total, 1);
                    return (
                      <span
                        key={layer.id}
                        className={`cs-seg f-${family(layer.kind)}${layer.prov === "estimate" ? " est" : ""}`}
                        style={{ width: `${Math.max(1.5, (layer.tokens / denom) * 100).toFixed(1)}%` }}
                      />
                    );
                  })}
                  {core.threshold != null && core.max > 0 && (
                    <i className="cs-mk" style={{ left: `${Math.min(100, (core.threshold / core.max) * 100).toFixed(1)}%` }} />
                  )}
                </span>
              ) : (
                <span className="ci-mini-tape cs-tape standby" style={{ width: 76 }} aria-hidden="true">
                  <span className="cs-seg st-b" />
                  <span className="cs-seg st-d" />
                  <span className="cs-seg st-t" />
                </span>
              )}
              <span className="ci-budget">
                <b className="ci-horizon-num">{usedLabel}</b>
                <span className="ci-budget-sep">/</span>
                <span className="ci-budget-lim">{limitLabel}</span>
                {pctLabel && <span className="ci-budget-pct">· <b>{pctLabel}</b></span>}
              </span>
              <span
                className={`ci-cache-badge${core?.cache != null ? " active" : !core ? " standby" : ""}`}
                title={core?.cache != null ? `Read from cache: ${tokens(core.cache)}${cachePct != null ? ` (${cachePct}% of context)` : ""}` : core ? "Cache read not reported on latest measurement" : "Cache telemetry appears after turn 1"}
              >
                <i className="ci-cache-dot" aria-hidden="true" />
                {core?.cache != null ? `${tokens(core.cache)} cached` : core ? "No cache read" : "Cache pending"}
              </span>
              <span
                className="ci-prov-tag"
                title={core ? (allMeasured ? `All measured by ${agentName}` : `${measuredPct}% measured by ${agentName} · ≈ Partita estimate`) : "Solid = measured · Hatched = Partita estimate"}
              >
                <i className={core ? (allMeasured ? "sw-solid" : "sw-hatch") : "sw-solid"} aria-hidden="true" />
                {core ? (allMeasured ? `Measured` : `${measuredPct}% measured`) : "Standby"}
              </span>
            </div>
          </div>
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
            cache: (
              <div ref={cacheSectionRef} className="ci-stack">
                <CacheLab
                  sessionId={id}
                  agent={agentId}
                  model={modelName || view?.latest?.model || null}
                  view={view}
                  externalSimDelta={simDelta}
                />
                {PATCHER_SUPPORTED_AGENTS.has(agentId.toLowerCase()) ? (
                  <PatcherBridge agent={agentId} onSimulateDelta={onSimulateDelta} />
                ) : (
                  <section className="cx-card" aria-label="agent-patcher workbench">
                    <div className="cx-ct">
                      <span className="lab bi-row">
                        <BrandIcon kind="service" id="agent-patcher" name="Agent Patcher" size={15} />
                        Agent Patcher
                      </span>
                      <span className="sum">{agentName}</span>
                    </div>
                    <p className="ci-sub" style={{ margin: "6px 0 0" }}>
                      <code>agent-patcher</code> currently targets Claude Code, Codex, Qwen Code, Kimi Code, Antigravity (AGY), and Grok. Prompt block patching is not available for {agentName}.
                    </p>
                  </section>
                )}
              </div>
            ),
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
  // card padding (11 + 11) + borders (2) + head (25 + 7) + the rows
  const ledgerH = 56 + rows * ROW;
  const [side, { h: sideH }] = useSize<HTMLDivElement>();
  // the MCP list gets what is left after over time's minimum (160), the ledgers, the gaps and its own chrome (~103)
  const mcpRows = Math.max(2, Math.min(10, Math.floor((sideH - 160 - ledgerH - 24 - 103) / ROW)));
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
