import { useCallback, useEffect, useMemo, useState } from "react";
import { usePending } from "../state/pending";
import { api } from "../api/client";
import type { Billing, Health, Route, SessionSummary } from "../api/types";
import { providerBrand } from "../brand";
import { BrandIcon } from "../components/BrandIcon";
import { Circuit, type CEdge, type CNode } from "../components/Circuit";
import { RouteBoard, type BoardAgent } from "../components/RouteBoard";
import { Chip, ErrorLine, Meter, Skeleton, SkeletonGroup, StatusGlyph } from "../components/ui";
import { Charged } from "../components/Charged";
import { chargedToday } from "../state/charged";
import { BILLING_LABEL, HEALTH_LABEL, billingLabel, pct, price, routeNote, routesNote, tokens, usd, whereName, displayOf } from "../format";
import { useRouteDocsSettled } from "../state/routes";
import { planFigures } from "../state/weekly";
import { accountsFor, sessionAccount } from "../state/accounts";
import { Who } from "../components/Who";
import { turnTokensPerSec } from "../state/events";
import { useStore, useStoreSel } from "../state/store";
import { RouteMap, groupKey, groupRoutes, planPct } from "./Start";

const BILLINGS: Billing[] = ["plan", "metered", "gpu", "free", "local", "unpriced"];
const ROW = 78;

function readInitialAgentFilter(): string | null {
  if (typeof window === "undefined") return null;
  const h = window.location.hash;
  if (!h.includes("?")) return null;
  const q = new URLSearchParams(h.slice(h.indexOf("?") + 1));
  const a = q.get("agent")?.trim();
  return a && a.length <= 40 ? a : null;
}

/** Health LED: filled = answering, half = cold, hollow = not answering. */
function Led({ health }: { health: Health }) {
  return <span className={`rtx-led${health === "ok" ? " on" : health === "cold" ? " half" : ""}`} aria-hidden="true" />;
}

/** Semantic health pill for inspector headers & status rows. */
function HealthBadge({ r }: { r: Pick<Route, "health" | "disabled" | "limit"> }) {
  if (r.limit) return <span className="rb-badge lim">Limit</span>;
  if (r.health === "down" || r.disabled) return <span className="rb-badge down">Down</span>;
  if (r.health === "cold") return <span className="rb-badge cold">Cold</span>;
  return <span className="rb-badge ok">Ready</span>;
}

function WhereIcon({ title, providerLabel, agentName, size = 18 }: { title: string; providerLabel?: string | null; agentName?: string | null; size?: number }) {
  if (title.toLowerCase() === "vendor" || title.toLowerCase() === "vendor plan") {
    if (providerLabel && providerBrand(providerLabel)) return <BrandIcon kind="provider" id={providerLabel} name={title} size={size} />;
    if (agentName) return <BrandIcon kind="agent" id={agentName} name={title} size={size} />;
  }
  return <BrandIcon kind="provider" id={title} name={title} size={size} />;
}

/** What the wires and the side panel read from one live session's log: the writing speed and whether the cache is hot. */
export interface Flow { id: string; rate: number | null; hot: boolean }
const NO_FLOW: Flow[] = [];
export const sameFlow = (a: Flow[], b: Flow[]): boolean => a === b || (a.length === b.length && a.every((x, i) => x.id === b[i].id && x.rate === b[i].rate && x.hot === b[i].hot));

export function RoutesScreen() {
  // `logs` is not read here: a streamed chunk would render this whole screen (and the route board under it) again. Only the
  // few numbers the wires show are selected below, and only while the wires are on screen.
  const { sessions, agents, agentsError, money, accounts, boot, say } = useStore();
  // Loading until every agent has answered: never "0 routes", and the board's columns (ordered by size) and the billing
  // filters land once instead of moving as each agent's routes arrive.
  const { docs, settled } = useRouteDocsSettled(agents.map((a) => a.name));
  const loadingRoutes = !settled;
  // Opens on the live sessions and their options when any are live (the provider board is one click away, and it is the
  // view when nothing is live); the board on a first visit cost more than this view (perf.mjs switch, 2026-11-18).
  const initialAgent = useMemo(readInitialAgentFilter, []);
  const [modeChoice, setMode] = useState<"live" | "every">(initialAgent ? "every" : "live");
  const [agentFilter, setAgentFilter] = useState<string | null>(initialAgent);
  const [search, setSearch] = useState("");
  const [on, setOn] = useState<Record<Billing, boolean>>({ plan: true, metered: true, gpu: true, free: true, local: true, unpriced: true });
  const [hon, setHon] = useState<Record<Health, boolean>>({ ok: true, cold: true, down: true });
  const [selId, setSelId] = useState<string | null>(null);
  const [alt, setAlt] = useState<string | null>(null);
  const [view, setView] = useState<"board" | "wires">("board");
  const [expandAll, setExpandAll] = useState(false);
  const [compare, setCompare] = useState(false);

  const liveSessions = sessions.filter((s) => s.status !== "done" && s.status !== "exited");
  const mode: "live" | "every" = modeChoice === "every" || liveSessions.length === 0 ? "every" : "live";
  const noneLive = liveSessions.length === 0;
  const visibleLiveSessions = useMemo(
    () => (agentFilter ? liveSessions.filter((s) => s.agent === agentFilter) : liveSessions),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [liveSessions.map((s) => `${s.id}|${s.agent}|${s.status}`).join(","), agentFilter],
  );
  // A live session is followed only in "live" mode; in "every" mode the board owns the full width until a route is picked.
  const sel = mode === "live" ? (visibleLiveSessions.find((s) => s.id === selId) ?? visibleLiveSessions.find((s) => s.needs_you) ?? visibleLiveSessions[0] ?? null) : null;
  const dn = useCallback((name: string) => displayOf(agents, name), [agents]);

  const flow = useStoreSel((c) => mode !== "live" ? NO_FLOW : liveSessions.map((s): Flow => {
    const log = c.logs[s.id];
    const turn = log?.turns[log.turns.length - 1];
    const rate = turn && s.status === "streaming" ? turnTokensPerSec(turn, log.lastT) : null;
    return { id: s.id, rate: rate ? Math.round(rate) : null, hot: !!log?.cacheRead };
  }), sameFlow);
  const flowOf = (id: string) => flow.find((f) => f.id === id);

  // Counts across the unique routes of every agent's catalogue.
  const unique = useMemo(() => {
    const m = new Map<string, Route>();
    // in the agents' order, not the order their answers happened to arrive in, so groups never trade places on a reload
    for (const a of agents) for (const r of docs[a.name]?.routes ?? []) if (!m.has(r.id)) m.set(r.id, r);
    return [...m.values()];
  }, [docs, agents]);

  // Routes scoped by agent pill (if selected), preserving that agent's exact catalogue.
  const scopedRoutes = useMemo(() => {
    if (!agentFilter) return unique;
    return docs[agentFilter]?.routes ?? [];
  }, [agentFilter, docs, unique]);

  const bcount = (b: Billing) => scopedRoutes.filter((r) => r.billing === b).length;
  const hcount = (h: Health) => scopedRoutes.filter((r) => r.health === h).length;

  // KPI metrics across the scoped route set.
  const kpis = useMemo(() => {
    let ready = 0;
    let coldLocal = 0;
    let unavailable = 0;
    for (const r of scopedRoutes) {
      const isUnavail = r.health === "down" || !!r.disabled || !!r.limit;
      if (isUnavail) unavailable++;
      else if (r.health === "ok") ready++;
      if (r.health === "cold" || r.billing === "local") coldLocal++;
    }
    return { total: scopedRoutes.length, ready, coldLocal, unavailable };
  }, [scopedRoutes]);

  const routeOf = (s: SessionSummary): Route | undefined => docs[s.agent]?.routes.find((r) => r.id === s.route);
  const selRoute = sel ? routeOf(sel) : undefined;
  const selDoc = sel ? docs[sel.agent] : undefined;

  const alternatives = useMemo(() => {
    if (!sel || !selDoc) return [] as Route[];
    return selDoc.routes
      .filter((r) => r.id !== sel.route && on[r.billing] && hon[r.health])
      .sort((a, b) => Number(a.health === "down") - Number(b.health === "down") || (a.billing === selRoute?.billing ? -1 : 0) - (b.billing === selRoute?.billing ? -1 : 0))
      .slice(0, 6);
  }, [sel, selDoc, on, hon, selRoute]);

  const circuit = useMemo(() => {
    const nodes: CNode[] = [];
    const edges: CEdge[] = [];
    const whereKey = groupKey;
    const whereAt = new Map<string, { title: string; billing: Billing; ys: number[]; state: CNode["state"]; sub: string; health: Health[]; agents: Set<string>; provLabel: string | null }>();
    let mi = 0;
    visibleLiveSessions.forEach((s) => {
      const r = routeOf(s);
      const kind: CEdge["kind"] = s.status === "streaming" ? "live" : s.status === "waiting" ? "wait" : "use";
      const st: CNode["state"] = s.status === "streaming" ? "live" : s.status === "waiting" ? "wait" : "";
      const fl = flowOf(s.id);
      const rate = fl?.rate ?? null;
      nodes.push({
        id: `a:${s.id}`, col: 0, y: 48 + mi * ROW, title: dn(s.agent), sub: `${s.status === "streaming" ? "streaming" : s.status === "waiting" ? "needs you" : s.status} · ${s.id.slice(0, 8)}`, state: st, sel: sel?.id === s.id,
        marker: <StatusGlyph status={s.status} />, icon: <BrandIcon kind="agent" id={s.agent} size={18} />,
      });
      const y = 48 + mi * ROW;
      const model = r?.model ?? s.label.split("·")[1]?.trim() ?? s.route;
      const ctxPct = s.context ? Math.round(pct(s.context.used, s.context.size)) : null;
      nodes.push({ id: `m:${s.id}`, col: 1, y, title: model, icon: <BrandIcon kind="model" id={model} size={18} />, sub: `${ctxPct != null ? `${ctxPct}% used` : "idle"}${fl?.hot ? " · hot" : ""}`, state: st, sel: sel?.id === s.id });
      edges.push({ from: `a:${s.id}`, to: `m:${s.id}`, kind, label: undefined });
      const where = r ? whereKey(r) : `${s.label.split("·")[2]?.trim() ?? s.agent}|${s.billing}`;
      const sAcct = sessionAccount(s);
      const w = whereAt.get(where) ?? { title: r ? whereName(r) : s.label.split("·")[2]?.trim() ?? "Provider", billing: s.billing, ys: [], state: "" as CNode["state"], sub: r?.note ?? "", health: [], agents: new Set<string>(), provLabel: sAcct?.provider_label ?? null };
      w.ys.push(y);
      w.agents.add(s.agent);
      if (st === "live" || (st === "wait" && w.state !== "live")) w.state = st;
      w.health.push(r?.health ?? "ok");
      whereAt.set(where, w);
      const edgeLabel = kind === "live" && rate != null ? `${rate} tok/s` : kind === "wait" ? "waiting" : sel?.id === s.id && r?.price ? price(r).replace(" per 1M", "") : undefined;
      edges.push({ from: `m:${s.id}`, to: `w:${where}`, kind, label: edgeLabel });
      mi++;
      // dim alternatives for this agent
      const d = docs[s.agent];
      const alts = (d?.routes ?? []).filter((x) => x.id !== s.route && on[x.billing] && x.health !== "down" && hon[x.health] && x.model !== model).slice(0, 2);
      for (const a of alts) {
        const ay = 48 + mi * ROW;
        const id = `x:${s.id}:${a.id}`;
        nodes.push({ id, col: 1, y: ay, title: a.model, icon: <BrandIcon kind="model" id={a.model} size={18} />, sub: a.context ? tokens(a.context) : a.billing, state: "dim" });
        edges.push({ from: `a:${s.id}`, to: id, kind: "avail" });
        const k = whereKey(a);
        const ww = whereAt.get(k) ?? { title: whereName(a), billing: a.billing, ys: [], state: "" as CNode["state"], sub: a.note, health: [], agents: new Set<string>(), provLabel: null };
        ww.ys.push(ay);
        ww.health.push(a.health);
        whereAt.set(k, ww);
        edges.push({ from: id, to: `w:${k}`, kind: "avail" });
        mi++;
      }
    });
    let lastY = -999;
    for (const [k, w] of whereAt) {
      let y = Math.min(...w.ys);
      if (y < lastY + ROW) y = lastY + ROW;
      lastY = y;
      const allDown = w.health.every((h) => h === "down");
      const oneAgent = w.agents.size === 1 ? [...w.agents][0] : null;
      nodes.push({
        id: `w:${k}`, col: 2, y, title: w.title,
        icon: <WhereIcon title={w.title} providerLabel={w.provLabel} agentName={oneAgent} size={18} />,
        sub: allDown ? "not answering" : w.sub, chip: w.billing, state: allDown && w.state === "" ? "dim" : w.state,
      });
    }
    return { nodes, edges };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [visibleLiveSessions.map((s) => `${s.id}|${s.status}|${s.route}|${s.context?.used ?? ""}/${s.context?.size ?? ""}`).join(","), docs, on, hon, flow, sel?.id]);

  const providers = new Set(liveSessions.map((s) => { const r = routeOf(s); return r ? whereName(r) : s.label.split("·")[2]?.trim() ?? s.agent; })).size;
  const waiting = sessions.filter((s) => s.needs_you).length;
  // the account the selected session launched with, not what a launch of its agent would use now
  const selLaunch = sessionAccount(sel) ?? null;
  const wins = sel ? planFigures(money?.plan_windows ?? [], sel.agent, selLaunch) : [];
  const sameRoute = sel ? liveSessions.filter((s) => s.route === sel.route) : [];
  const selHot = sel ? !!flowOf(sel.id)?.hot : false;
  const chosen = alternatives.find((a) => a.id === alt) ?? null;

  const pending = usePending();
  const doSwitch = async () => {
    if (!sel || !chosen) return;
    await pending.run("switch", async () => {
      try { await api.setModel(sel.id, chosen.id); say(`Switched ${dn(sel.agent)} to ${chosen.model}`); } catch (e) { say((e as Error).message); }
    });
  };
  const switching = pending.busy("switch");
  useEffect(() => {
    const k = (e: KeyboardEvent) => { if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "r" && chosen) { e.preventDefault(); void doSwitch(); } };
    window.addEventListener("keydown", k);
    return () => window.removeEventListener("keydown", k);
  });

  const liveRouteKey = liveSessions.map((s) => s.route).sort().join(",");
  const activeRouteIds = useMemo(
    () => new Set(liveRouteKey ? liveRouteKey.split(",") : []),
    [liveRouteKey],
  );

  const searchQ = search.trim().toLowerCase();
  const everyRoutes = useMemo(() => {
    return scopedRoutes.filter((r) => {
      if (!on[r.billing] || !hon[r.health]) return false;
      if (!searchQ) return true;
      const hay = `${r.model} ${r.label} ${r.id} ${r.where} ${r.where_note ?? ""} ${r.note} ${whereName(r)}`.toLowerCase();
      return hay.includes(searchQ);
    });
  }, [scopedRoutes, on, hon, searchQ]);

  const everyGroups = useMemo(() => groupRoutes(everyRoutes), [everyRoutes]);
  /** The agents that can run any of these routes (for a board column's header and picked detail). */
  const agentsOf = useCallback((routes: Route[]): BoardAgent[] => {
    if (agentFilter) {
      const a = agents.find((x) => x.name === agentFilter);
      return a ? [{ name: a.name, display: displayOf(agents, a.name) }] : [];
    }
    const ids = new Set(routes.map((r) => r.id));
    return agents.filter((a) => docs[a.name]?.routes.some((r) => ids.has(r.id))).map((a) => ({ name: a.name, display: displayOf(agents, a.name) }));
  }, [agents, docs, agentFilter]);
  // stable between renders, so the memoised board does not draw again for a change it does not show (a session's status, a toast)
  const accountsOf = useCallback((g: { title: string; routes: Route[] }) => accountsFor(accounts, g.title, agentsOf(g.routes).map((a) => a.name)), [accounts, agentsOf]);
  const pickRoute = useCallback((id: string) => setAlt((prev) => (prev === id ? null : id)), []);
  // A route picked on the catalogue board or wires: its own detail in the side panel.
  const picked = !sel && alt ? everyRoutes.find((r) => r.id === alt) ?? null : null;
  const pickedAgents = picked ? agentsOf([picked]) : [];
  const pickedPlan = picked ? planPct(picked) : null;
  const selPlan = selRoute ? planPct(selRoute) : null;
  const who = sel ? `${dn(sel.agent)} · ${sel.id.slice(0, 8)}` : "";
  const isBoardFull = mode === "every" && view === "board" && !sel && !picked;
  const hasNarrowedFilters = !!agentFilter || searchQ.length > 0 || BILLINGS.some((b) => !on[b]) || (["ok", "cold", "down"] as Health[]).some((h) => !hon[h]);
  const resetFilters = () => {
    setAgentFilter(null);
    setSearch("");
    setOn({ plan: true, metered: true, gpu: true, free: true, local: true, unpriced: true });
    setHon({ ok: true, cold: true, down: true });
  };

  return (
    <div className="rtx">
      <section className="rtx-band" aria-label="Routes">
        <div className="rtx-title">
          <div className="rtx-ey">
            <span className="rtx-dot" aria-hidden="true" />
            <span>Partita Studio Routing Console</span>
            <span className="rtx-sep" aria-hidden="true">·</span>
            <span>Agent → Model → Host</span>
          </div>
          <h1>Every agent, <em>every route</em></h1>
        </div>
        <div className="rtx-header-right">
          <div className="rtx-kpis" role="group" aria-label="Route summary">
            <div className="rtx-kpi">
              <span className="rtx-kpi-v">{loadingRoutes ? "–" : kpis.total}</span>
              <span className="rtx-kpi-l">Total Routes</span>
            </div>
            <div className="rtx-kpi ok">
              <span className="rtx-kpi-dot" aria-hidden="true" />
              <span className="rtx-kpi-v">{loadingRoutes ? "–" : kpis.ready}</span>
              <span className="rtx-kpi-l">Ready</span>
            </div>
            <div className="rtx-kpi cold">
              <span className="rtx-kpi-dot" aria-hidden="true" />
              <span className="rtx-kpi-v">{loadingRoutes ? "–" : kpis.coldLocal}</span>
              <span className="rtx-kpi-l">Cold / Local</span>
            </div>
            <div className={`rtx-kpi${!loadingRoutes && kpis.unavailable > 0 ? " down" : ""}`}>
              <span className="rtx-kpi-dot" aria-hidden="true" />
              <span className="rtx-kpi-v">{loadingRoutes ? "–" : kpis.unavailable}</span>
              <span className="rtx-kpi-l">Unavailable</span>
            </div>
          </div>
          <div className="rtx-stats">
            <div className="rtx-stat"><b>{liveSessions.length}</b><span className="rtx-slbl">Live sessions</span></div>
            <div className="rtx-stat"><b>{providers}</b><span className="rtx-slbl">Hosts active</span></div>
            <div className="rtx-stat"><b><Charged {...chargedToday(money)} /></b><span className="rtx-slbl">Charged today</span></div>
            <div className={`rtx-stat${waiting > 0 ? " attn" : ""}`}><b>{waiting}</b><span className="rtx-slbl">Waiting on you</span></div>
          </div>
        </div>
      </section>

      <div className={`rtx-cols${isBoardFull ? " wide" : ""}${!sel && picked ? " has-picked" : ""}`}>
        <aside className="rtx-pane rtx-rail rtx-ribbon" aria-label="Filters">
          <div className="rtx-rib-top">
            <div className="rtx-sec" role="radiogroup" aria-label="Show">
              <span className="rtx-sh">Scope</span>
              <button type="button" role="radio" aria-checked={mode === "every"} className={`rtx-opt${mode === "every" ? " sel" : ""}`} onClick={() => { setMode("every"); setAlt(null); setCompare(false); }}>
                <span className="sq" aria-hidden="true" />
                <span className="tx">Every route</span>
                <span className="n">{loadingRoutes ? "–" : unique.length}</span>
              </button>
              <button type="button" role="radio" aria-checked={mode === "live"} className={`rtx-opt${mode === "live" ? " sel" : ""}`} disabled={noneLive} onClick={() => { setMode("live"); setAlt(null); setCompare(false); }}>
                <span className="sq" aria-hidden="true" />
                <span className="tx">Live sessions</span>
                <span className={`n${liveSessions.length > 0 ? " live" : ""}`}>{liveSessions.length}</span>
              </button>
            </div>

            <div className="rtx-search">
              <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
                <circle cx="7" cy="7" r="4.5" />
                <path d="M10.5 10.5 14 14" strokeLinecap="round" />
              </svg>
              <input
                type="search"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                placeholder="Filter model, host, or route id…"
                aria-label="Search routes"
                spellCheck={false}
              />
              {search && (
                <button type="button" className="rtx-search-clr" aria-label="Clear search" onClick={() => setSearch("")}>×</button>
              )}
            </div>

            {hasNarrowedFilters && (
              <button type="button" className="btn sm quiet rtx-reset" onClick={resetFilters}>Reset filters</button>
            )}
          </div>

          <div className="rtx-rib-pills">
            <div className="rtx-sec rtx-pill-grp" role="group" aria-label="Agent filter">
              <span className="rtx-sh">Agent</span>
              <button
                type="button"
                aria-pressed={agentFilter === null}
                className={`rtx-pill${agentFilter === null ? " on" : ""}`}
                onClick={() => setAgentFilter(null)}
              >
                <span>All</span>
                <span className="n">{agents.length}</span>
              </button>
              {agents.map((a) => {
                const active = agentFilter === a.name;
                const count = docs[a.name]?.routes.length;
                return (
                  <button
                    key={a.name}
                    type="button"
                    aria-pressed={active}
                    className={`rtx-pill${active ? " on" : ""}`}
                    onClick={() => setAgentFilter((prev) => (prev === a.name ? null : a.name))}
                  >
                    <BrandIcon kind="agent" id={a.name} name={dn(a.name)} size={14} />
                    <span>{dn(a.name)}</span>
                    <span className="n">{count != null ? count : "–"}</span>
                  </button>
                );
              })}
            </div>

            <div className="rtx-sec rtx-pill-grp" role="group" aria-label="Billing filter">
              <span className="rtx-sh">Billing</span>
              {BILLINGS.filter((b) => bcount(b) > 0 || b === "plan").map((b) => (
                <button
                  key={b}
                  type="button"
                  aria-pressed={on[b]}
                  className={`rtx-pill rtx-bill-${b}${on[b] ? " on" : ""}`}
                  onClick={() => setOn((x) => ({ ...x, [b]: !x[b] }))}
                >
                  <span className="rtx-bill-dot" aria-hidden="true" />
                  <span>{billingLabel(b, boot?.platform)}</span>
                  <span className="n">{loadingRoutes ? "–" : bcount(b)}</span>
                </button>
              ))}
            </div>

            <div className="rtx-sec rtx-pill-grp" role="group" aria-label="Health filter">
              <span className="rtx-sh">Health</span>
              {(["ok", "cold", "down"] as Health[]).map((h) => (
                <button
                  key={h}
                  type="button"
                  aria-pressed={hon[h]}
                  className={`rtx-pill rtx-hl-${h}${hon[h] ? " on" : ""}`}
                  onClick={() => setHon((x) => ({ ...x, [h]: !x[h] }))}
                >
                  <Led health={h} />
                  <span>{h === "ok" ? "Ready" : h === "cold" ? "Cold" : "Down"}</span>
                  <span className="n">{loadingRoutes ? "–" : hcount(h)}</span>
                </button>
              ))}
            </div>
          </div>
        </aside>

        <main className={`rtx-pane rtx-centre${mode === "every" && view === "board" ? " rtx-board-main" : ""}`} aria-label="Patch bay">
          {mode === "live" ? (
            <>
              <div className="rtx-viewbar">
                <p className="rtx-note">
                  {visibleLiveSessions.length} active signal path{visibleLiveSessions.length === 1 ? "" : "s"}
                  {agentFilter ? ` for ${dn(agentFilter)}` : ""} — click any agent or model node to inspect or switch routes.
                </p>
                <span className="rtx-bleg" aria-hidden="true">
                  <span><i className="dot ok" />Streaming</span>
                  <span><i className="dot cold" />Needs you</span>
                  <span><i className="dot down" />Available</span>
                </span>
              </div>
              {visibleLiveSessions.length === 0 ? (
                <div className="rtx-empty-card">
                  <b>No live sessions{agentFilter ? ` running for ${dn(agentFilter)}` : ""}</b>
                  <span>Switch scope to Every route to browse the full patch bay, or clear the agent filter.</span>
                  <div className="rtx-empty-acts">
                    <button type="button" className="btn sm fill" onClick={() => setMode("every")}>View every route</button>
                    {agentFilter && <button type="button" className="btn sm" onClick={() => setAgentFilter(null)}>Show all agents</button>}
                  </div>
                </div>
              ) : (
                <Circuit
                  cols={[{ title: "Agent", x: 0, w: 24, ports: "r" }, { title: "Model", x: 34, w: 32, ports: "both" }, { title: "Where it runs", x: 76, w: 24, ports: "l" }]}
                  nodes={circuit.nodes} edges={circuit.edges} rowH={ROW} platform={boot?.platform} minHeight={360}
                  onSelect={(id) => { const m = /^[am]:(.+)$/.exec(id); if (m) { setSelId(m[1]); setAlt(null); } }}
                />
              )}
            </>
          ) : (
            <>
              <div className="rtx-viewbar">
                <p className="rtx-note">
                  {agentsError && agents.length === 0 ? "" : loadingRoutes ? "Reading every agent's routes…" : routesNote(everyRoutes.length, scopedRoutes.length, agentFilter ? 1 : agents.length)}
                  {noneLive && !loadingRoutes ? " Start a session to trace live wires." : ""}
                </p>
                {view === "board" && (
                  <span className="rtx-bleg" aria-hidden="true">
                    <span><i className="dot ok" />Ready</span>
                    <span><i className="dot cold" />Cold</span>
                    <span><i className="dot down" />Down / Limit</span>
                  </span>
                )}
                {view === "board" && (
                  <button type="button" className="btn sm" disabled={loadingRoutes} aria-pressed={expandAll} onClick={() => setExpandAll((v) => !v)}>
                    {expandAll ? "Collapse all" : "Expand all"}
                  </button>
                )}
                <div className="rtx-seg" role="radiogroup" aria-label="View">
                  <button type="button" role="radio" aria-checked={view === "board"} className={view === "board" ? "on" : undefined} onClick={() => setView("board")}>Board</button>
                  <button type="button" role="radio" aria-checked={view === "wires"} className={view === "wires" ? "on" : undefined} onClick={() => setView("wires")}>Wires</button>
                </div>
              </div>
              {agentsError && agents.length === 0 ? (
                <ErrorLine error={`The agents could not be read, so there are no routes to show: ${agentsError}`} />
              ) : loadingRoutes ? (
                <SkeletonGroup label="Loading routes" className="rtx-skel">
                  {Array.from({ length: 6 }, (_, i) => <Skeleton key={i} h={240} w="100%" />)}
                </SkeletonGroup>
              ) : everyGroups.length === 0 ? (
                <div className="rtx-empty-card">
                  <b>No routes match the current filters</b>
                  <span>Adjust Agent, Billing, Health, or Search filters to bring routes back into the patch bay.</span>
                  <div className="rtx-empty-acts">
                    <button type="button" className="btn sm fill" onClick={resetFilters}>Reset all filters</button>
                  </div>
                </div>
              ) : view === "board" ? (
                <RouteBoard
                  groups={everyGroups}
                  agentsOf={agentsOf}
                  accountsOf={accountsOf}
                  selectedId={picked?.id ?? null}
                  activeRouteIds={activeRouteIds}
                  onPick={pickRoute}
                  platform={boot?.platform}
                  expandAll={expandAll}
                />
              ) : (
                <div className="rtx-wires-card">
                  <RouteMap display={agentFilter ? dn(agentFilter) : "Every agent"} groups={everyGroups} selectedId={picked?.id ?? null} onPick={pickRoute} platform={boot?.platform} />
                </div>
              )}
            </>
          )}
          {(mode === "live" || view === "wires") && (
            <div className="rtx-legend" role="group" aria-label="Legend">
              <span className="rtx-sh-inline">Signal legend</span>
              <div className="rtx-lg"><i />Live, tokens flowing</div>
              <div className="rtx-lg"><i className="w" />Waiting on you</div>
              <div className="rtx-lg"><i className="a" />Available path</div>
            </div>
          )}
        </main>

        {!isBoardFull && (
          <aside className="rtx-pane rtx-side" aria-label="Selected route">
            {!sel && picked ? (
              <div className="rtx-picked">
                <div className="rtx-side-top">
                  <span className="rtx-sh">Selected route</span>
                  <HealthBadge r={picked} />
                </div>
                <h2 className="bi-row"><BrandIcon kind="model" id={picked.model || picked.label} size={22} />{picked.model || picked.label}</h2>
                <div className="where">
                  <WhereIcon title={picked.where} agentName={pickedAgents.length === 1 ? pickedAgents[0].name : null} size={18} />
                  <span>{picked.where_note ?? picked.where}</span>
                  <Chip billing={picked.billing} platform={boot?.platform} />
                </div>
                <div className="rkv">
                  <span className="rkv-k">Price</span><span className="v">{price(picked)}</span>
                  <span className="rkv-k">Context</span><span className="v code">{picked.context ? tokens(picked.context) : "Not listed"}</span>
                  <span className="rkv-k">Health</span><span className="v"><Led health={picked.health} />{HEALTH_LABEL[picked.health]}{picked.health === "down" && picked.note ? ` · ${picked.note}` : ""}</span>
                  {picked.plan_use && (
                    <>
                      <span className="rkv-k">Plan use</span>
                      <span className="v">
                        {pickedPlan != null && <Meter pct={pickedPlan} label={`${Math.round(pickedPlan)} percent of the plan window`} />}
                        <span>{picked.plan_use}</span>
                      </span>
                    </>
                  )}
                  {pickedAgents.length > 0 && (
                    <>
                      <span className="rkv-k">Used by</span>
                      <span className="v bi-row bi-wrap">
                        {pickedAgents.map((a, i) => (
                          <span key={a.name} className="bi-row">
                            <BrandIcon kind="agent" id={a.name} name={a.display} size={16} />{a.display}{i < pickedAgents.length - 1 ? "," : ""}
                          </span>
                        ))}
                      </span>
                    </>
                  )}
                  {picked.disabled && <><span className="rkv-k">Limit</span><span className="v">{picked.disabled}</span></>}
                  <span className="rkv-k">Route id</span><span className="v code">{picked.id}</span>
                </div>
                <div className="rtx-actions"><button type="button" className="btn sm" onClick={() => setAlt(null)}>Back to providers</button></div>
              </div>
            ) : !sel ? (
              <div className="rtx-where">
                <h2>Where your routes run</h2>
                <p className="rtx-fine">Pick a route on the map to see its price, plan use and agents{noneLive ? ", or start a session to see its own wires" : ""}.</p>
                <ul className="rtx-provs">
                  {!loadingRoutes && everyGroups.map((g) => {
                    const up = g.routes.filter((r) => r.health === "ok").length;
                    return (
                      <li key={g.key}>
                        <BrandIcon kind="provider" id={g.routes[0]?.where ?? g.title} name={g.title} size={20} />
                        <span className="pv"><b>{g.title}</b><span>{g.routes.length} route{g.routes.length === 1 ? "" : "s"} · {up} ready</span></span>
                        <Chip billing={g.billing} platform={boot?.platform} />
                      </li>
                    );
                  })}
                </ul>
              </div>
            ) : (
              <>
                <span className="rtx-sh">Selected route · {dn(sel.agent)}</span>
                <h2 className="bi-row"><BrandIcon kind="model" id={selRoute?.model ?? sel.route} size={24} />{selRoute?.model ?? sel.route}</h2>
                <div className="where">
                  {selRoute
                    ? <WhereIcon title={whereName(selRoute)} providerLabel={selLaunch?.provider_label} agentName={sel.agent} size={18} />
                    : <BrandIcon kind="agent" id={sel.agent} size={18} />}
                  <span>{selRoute ? whereName(selRoute) : "Provider not reported"}</span>
                  <Chip billing={sel.billing} platform={boot?.platform} />
                  {selRoute && <HealthBadge r={selRoute} />}
                </div>
                <div className="rkv">
                  <span className="rkv-k">Route id</span><span className="v"><span className="code">{sel.route}</span></span>
                  <span className="rkv-k">{sel.billing === "plan" ? "Plan use" : "Price"}</span>
                  <span className="v">
                    {sel.billing === "plan" && selPlan != null && <Meter pct={selPlan} label={`${selPlan} percent of the plan window`} />}
                    <span>{sel.billing === "plan" ? (selRoute?.limit ? routeNote(selRoute) : selRoute?.plan_use ?? "On your plan") : selRoute ? price(selRoute) : ""}</span>
                  </span>
                  {selLaunch && sel.billing === "plan" && <><span className="rkv-k">Account</span><span className="v"><Who label={selLaunch.label} email={selLaunch.account?.email} /></span></>}
                  <span className="rkv-k">Health</span><span className="v">{selRoute ? <><Led health={selRoute.health} />{HEALTH_LABEL[selRoute.health]}{selRoute.health === "down" && selRoute.note ? ` · ${selRoute.note}` : ""}</> : "–"}</span>
                  <span className="rkv-k">Used by</span><span className="v bi-row bi-wrap">{sameRoute.map((s, i) => <span key={s.id} className="bi-row"><BrandIcon kind="agent" id={s.agent} size={16} />{dn(s.agent)}{i < sameRoute.length - 1 ? "," : ""}</span>)}</span>
                  <span className="rkv-k">Context</span><span className="v code">{sel.context ? `${tokens(sel.context.used)} / ${tokens(sel.context.size)}` : "–"}</span>
                  <span className="rkv-k">Cache</span><span className="v" style={{ color: selHot ? "var(--cache)" : undefined }}>{selHot ? "Hot" : "–"}</span>
                  <span className="rkv-k">API value</span><span className="v">{sel.cost ? usd(sel.cost.est_usd, true) : "–"}</span>
                  {wins.length > 0 && <><span className="rkv-k">{wins.map((w) => w.label).join(" · ")}</span><span className="v">{wins.map((w) => `${Math.round(w.pct)}%`).join(" · ")}</span></>}
                  {wins.length === 0 && sel.billing === "plan" && selLaunch && ["anthropic", "openai"].includes(selLaunch.provider) && <><span className="rkv-k">Week</span><span className="v">not reported for {selLaunch.label}</span></>}
                </div>
                <div className="rtx-sw">
                  <span className="rtx-sh">Switch {who} to…</span>
                  <div role="radiogroup" aria-label="Switch this session to">
                    {alternatives.map((a) => (
                      <button key={a.id} type="button" role="radio" aria-checked={alt === a.id} className={`rtx-alt${alt === a.id ? " on" : ""}`} disabled={!!a.disabled} onClick={() => setAlt(a.id)}>
                        <Led health={a.health} />
                        <BrandIcon kind="model" id={a.model} size={18} />
                        <span className="tx">
                          <b>{a.model}</b>
                          <span className="bi-row"><BrandIcon kind="provider" id={whereName(a)} size={13} />{whereName(a)} · {a.limit ? routeNote(a) : a.disabled ?? (a.health === "cold" ? `${price(a)} · cold` : price(a))}</span>
                        </span>
                        <Chip billing={a.billing} platform={boot?.platform} />
                      </button>
                    ))}
                  </div>
                  {alternatives.length === 0 && <div className="rtx-noalt">No other routes match the filters.</div>}
                </div>
                <div className="rtx-actions">
                  <button type="button" className="btn fill" disabled={!chosen || !!chosen.disabled || switching} aria-busy={switching || undefined} onClick={() => void doSwitch()}>{switching ? "Switching…" : "Switch route"} <kbd>⌘R</kbd></button>
                  <button type="button" className={`btn${compare ? " on" : ""}`} disabled={!chosen} aria-pressed={compare} onClick={() => setCompare((c) => !c)}>Compare</button>
                </div>
                {compare && chosen && selRoute && (
                  <table className="rtx-cmp">
                    <thead><tr><th /><th>Now</th><th>Then</th></tr></thead>
                    <tbody>
                      <tr><td>Model</td><td>{selRoute.model}</td><td>{chosen.model}</td></tr>
                      <tr><td>Billing</td><td>{BILLING_LABEL[selRoute.billing]}</td><td>{BILLING_LABEL[chosen.billing]}</td></tr>
                      <tr><td>Price</td><td>{price(selRoute)}</td><td>{price(chosen)}</td></tr>
                      <tr><td>Context</td><td>{tokens(selRoute.context)}</td><td>{tokens(chosen.context)}</td></tr>
                    </tbody>
                  </table>
                )}
                <div className="rtx-fine">Switching across providers starts a new process and resumes the session; Partita carries the turns over.</div>
              </>
            )}
          </aside>
        )}
      </div>
    </div>
  );
}
