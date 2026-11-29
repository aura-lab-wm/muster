import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api/client";
import { BrandIcon } from "../components/BrandIcon";
import { PageHead, Page } from "../components/PageHead";
import { PickerSheet } from "../components/PickerSheet";
import { ErrorLine, Skeleton, SkeletonGroup } from "../components/ui";
import { ageOf, agentDisplay, counted, driverLabel, isEnded, liveCount, titleCase, tokens } from "../format";
import { useFleet } from "../api/queries";
import { useStore } from "../state/store";
import { Who } from "../components/Who";
import { uncheckedWord } from "../state/accounts";
import { stateWord } from "./Start";
import type { FleetRow, LaunchAccount, PatcherAgentSummary, PatcherOverviewDoc } from "../api/types";

type FleetFilter = "all" | "ok" | "attn" | "live";

const PATCHER_SUPPORTED_AGENTS = new Set(["claude", "codex", "qwen", "kimi", "agy", "grok"]);

const PatcherBridge = lazy(() =>
  import("./context/PatcherBridge").then((m) => ({ default: m.PatcherBridge })),
);

function patcherStateInfo(state: string): { label: string; patched: boolean } {
  const s = state.trim().toLowerCase();
  if (s === "patched") return { label: "Patched", patched: true };
  if (s === "stock" || s === "unpatched" || s === "none" || !s) return { label: "Stock", patched: false };
  return { label: titleCase(s), patched: false };
}

function formatSavedPct(value: number | null): string | null {
  if (value == null || !Number.isFinite(value)) return null;
  return `${+Math.abs(value).toFixed(1)}%`;
}

/** Signature AURA dashed-ring status indicator: calm neutral ring when ready, accent ring when running a live session, attn when blocked. */
function StatusRing({ ok, active }: { ok: boolean; active: boolean }) {
  const ring = !ok ? "var(--attn)" : active ? "var(--accent)" : "var(--line-2)";
  const core = ok ? "var(--accent)" : "var(--attn)";
  return (
    <svg className="rk-ring" width="18" height="18" viewBox="0 0 18 18" aria-hidden="true">
      <circle cx="9" cy="9" r="7" fill="none" style={{ stroke: ring }} strokeWidth="1.6" strokeDasharray="2.6 1.8" />
      <circle cx="9" cy="9" r="3.4" style={ok ? { fill: core } : { fill: "none", stroke: core, strokeWidth: 1.8 }} />
    </svg>
  );
}

function isAgentInstalled(r: FleetRow, installedMap: Map<string, boolean>): boolean {
  if (installedMap.has(r.agent)) return installedMap.get(r.agent)!;
  if (r.health_label && /not installed/i.test(r.health_label)) return false;
  return r.version != null || r.builds.length > 0 || r.health === "ok";
}

/**
 * The account pill of a Fleet card and its tone. A sign-in the server cannot read (state `unknown`) is neutral: it is
 * never "Auth needed" and never "Signed in".
 */
export function authPill(a: LaunchAccount | null | undefined): { text: string; tone: "ok" | "bad" | "" } {
  if (!a) return { text: "None", tone: "" };
  if (stateWord(a)) return { text: "Auth needed", tone: "bad" };
  if (uncheckedWord(a)) return { text: "Not checked", tone: "" };
  if (a.kind === "none") return { text: "None", tone: "" };
  return { text: a.kind === "api_key" ? "API key" : "Signed in", tone: "ok" };
}

/** The line under the Authenticated count. A sign-in the server cannot read is counted apart, never as one to fix. */
export function authSub(needsAuth: number, unchecked: number): string {
  const parts = [
    needsAuth > 0 ? `${needsAuth} need sign-in` : null,
    unchecked > 0 ? `${unchecked} ${unchecked === 1 ? "sign-in" : "sign-ins"} not checked` : null,
  ].filter(Boolean);
  return parts.length > 0 ? parts.join(" · ") : "All active accounts linked";
}

function isAgentAuthed(r: FleetRow): boolean {
  return authPill(r.account).tone === "ok";
}

export function FleetScreen() {
  // the held fleet paints at once on a later visit (or after a fetch-ahead) while it is asked for again
  const { data, error } = useFleet();
  const { sessions, agents } = useStore();
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const [filter, setFilter] = useState<FleetFilter>("all");
  const [patcherOverview, setPatcherOverview] = useState<PatcherOverviewDoc | null>(null);
  const [selectedPatcherAgent, setSelectedPatcherAgent] = useState<string | null>(null);
  const mountedRef = useRef(true);

  const loadPatcherOverview = useCallback(() => {
    api.patcherOverview().then(
      (doc) => { if (mountedRef.current) setPatcherOverview(doc); },
      () => { /* fail silently when offline or agent-patcher is not installed */ },
    );
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    loadPatcherOverview();
    return () => { mountedRef.current = false; };
  }, [loadPatcherOverview]);

  const closePatcherSheet = useCallback(() => {
    setSelectedPatcherAgent(null);
    loadPatcherOverview();
  }, [loadPatcherOverview]);

  const patcherByAgent = useMemo(() => {
    const m = new Map<string, PatcherAgentSummary>();
    if (patcherOverview?.agents) {
      for (const entry of patcherOverview.agents) {
        m.set(entry.agent.toLowerCase(), entry);
      }
    }
    return m;
  }, [patcherOverview]);

  const rows = data ?? [];
  const selectedPatcherRow = useMemo(
    () => (selectedPatcherAgent ? rows.find((r) => r.agent === selectedPatcherAgent) ?? null : null),
    [rows, selectedPatcherAgent],
  );
  const ok = rows.filter((r) => r.health === "ok").length;
  const blocked = rows.length - ok;
  const live = liveCount(sessions);

  const liveByAgent = useMemo(() => {
    const m = new Map<string, number>();
    for (const s of sessions) if (!isEnded(s)) m.set(s.agent, (m.get(s.agent) ?? 0) + 1);
    return m;
  }, [sessions]);

  const installedMap = useMemo(() => new Map(agents.map((a) => [a.name, a.installed])), [agents]);

  const summary = useMemo(() => {
    let installed = 0;
    let authed = 0;
    let needsAuth = 0;
    let unchecked = 0;
    let sessions7d = 0;
    let active7dAgents = 0;
    let liveAgents = 0;
    for (const r of rows) {
      if (isAgentInstalled(r, installedMap)) installed++;
      if (isAgentAuthed(r)) authed++;
      else if (uncheckedWord(r.account)) unchecked++;
      else if (r.account) needsAuth++;
      sessions7d += r.sessions_7d;
      if (r.sessions_7d > 0) active7dAgents++;
      if ((liveByAgent.get(r.agent) ?? 0) > 0) liveAgents++;
    }
    return { installed, authed, needsAuth, unchecked, sessions7d, active7dAgents, liveAgents };
  }, [rows, installedMap, liveByAgent]);

  const filteredRows = useMemo(() => {
    if (filter === "ok") return rows.filter((r) => r.health === "ok");
    if (filter === "attn") return rows.filter((r) => r.health !== "ok");
    if (filter === "live") return rows.filter((r) => (liveByAgent.get(r.agent) ?? 0) > 0);
    return rows;
  }, [rows, filter, liveByAgent]);

  const maxSess = Math.max(1, ...rows.map((r) => r.sessions_7d));

  return (
    <Page>
      <PageHead
        label="Fleet · Partita agents installed on this workstation"
        title="The"
        accent="fleet"
        stats={[
          { v: data ? String(rows.length) : "–", l: "Agents" },
          { v: data ? String(ok) : "–", l: blocked > 0 ? `Ready · ${blocked} blocked` : "Ready", attn: data != null && blocked > 0 },
          { v: String(live), l: "Live sessions" },
        ]}
      />
      <div className="rackwrap">
        {error && <ErrorLine error={`The fleet could not be read: ${error}`} />}

        {/* Fleet Summary Strip */}
        <section className="fl-summary" aria-label="Fleet summary">
          <div className="fl-sum-card">
            <span className="fl-sum-k">Installed Agents</span>
            <div className="fl-sum-row">
              <b className="fl-sum-v">{data ? summary.installed : "–"}</b>
              <span className="fl-sum-of">{data ? `of ${rows.length}` : ""}</span>
            </div>
            <span className="fl-sum-sub">{data ? `${rows.reduce((n, r) => n + r.builds.length, 0)} configured builds` : "Scanning binaries…"}</span>
          </div>
          <div className={`fl-sum-card${data && summary.needsAuth > 0 ? " warn" : ""}`}>
            <span className="fl-sum-k">Authenticated</span>
            <div className="fl-sum-row">
              <b className="fl-sum-v">{data ? summary.authed : "–"}</b>
              <span className="fl-sum-of">{data ? `of ${rows.length}` : ""}</span>
            </div>
            <span className="fl-sum-sub">
              {!data ? "Reading credentials…" : authSub(summary.needsAuth, summary.unchecked)}
            </span>
          </div>
          <div className={`fl-sum-card${data && blocked > 0 ? " attn" : " ok"}`}>
            <span className="fl-sum-k">Ready to Run</span>
            <div className="fl-sum-row">
              <b className="fl-sum-v">{data ? ok : "–"}</b>
              <span className="fl-sum-of">{data ? `of ${rows.length}` : ""}</span>
            </div>
            <span className="fl-sum-sub">
              {!data ? "Checking drivers…" : blocked > 0 ? `${blocked} blocked · check Doctor` : `${live} active right now`}
            </span>
          </div>
          <div className="fl-sum-card">
            <span className="fl-sum-k">7-Day Activity</span>
            <div className="fl-sum-row">
              <b className="fl-sum-v">{data ? summary.sessions7d : "–"}</b>
              <span className="fl-sum-of">{data ? `sessions` : ""}</span>
            </div>
            <span className="fl-sum-sub">
              {!data ? "Counting recent runs…" : `Across ${counted(summary.active7dAgents, "agent")}${live > 0 ? ` · ${live} live` : ""}`}
            </span>
          </div>
        </section>

        {/* Filter Bar */}
        {data && rows.length > 0 && (
          <div className="fl-toolbar" role="group" aria-label="Filter agents">
            <div className="fl-pills">
              <button type="button" aria-pressed={filter === "all"} className={`fl-pill${filter === "all" ? " on" : ""}`} onClick={() => setFilter("all")}>
                All <span>{rows.length}</span>
              </button>
              <button type="button" aria-pressed={filter === "ok"} className={`fl-pill${filter === "ok" ? " on" : ""}`} onClick={() => setFilter("ok")}>
                Ready <span>{ok}</span>
              </button>
              <button type="button" aria-pressed={filter === "attn"} className={`fl-pill${filter === "attn" ? " on" : ""}`} onClick={() => setFilter("attn")}>
                Needs attention <span>{blocked}</span>
              </button>
              <button type="button" aria-pressed={filter === "live"} className={`fl-pill${filter === "live" ? " on" : ""}`} onClick={() => setFilter("live")}>
                Live <span>{summary.liveAgents}</span>
              </button>
            </div>
            <span className="fl-showing">Showing {filteredRows.length} of {rows.length} agents</span>
          </div>
        )}

        {!data && !error && (
          <SkeletonGroup label="Loading the agents" className="fl-skel-grid">
            {Array.from({ length: 6 }, (_, i) => <Skeleton key={i} h={272} w="100%" />)}
          </SkeletonGroup>
        )}

        {data && filteredRows.length === 0 && (
          <div className="fl-empty">
            <b>No agents match this filter</b>
            <span>Switch back to All to inspect every Partita agent card.</span>
            <button type="button" className="btn sm fill" onClick={() => setFilter("all")}>Show all agents</button>
          </div>
        )}

        {data && filteredRows.length > 0 && (
          <div className="fl-grid" role="table" aria-label="Agents">
            <div className="rk-hdr sr-only" role="row">
              <span aria-hidden="true" />
              <span role="columnheader" className="lbl"><span className="sr-only">Status</span></span>
              {["Agent", "Account", "Version", "Driver", "Builds", "Patch", "7 days", "Last route", "Last started", "Health"].map((h) => (
                <span key={h} role="columnheader" className={`lbl h-${h.toLowerCase().replace(/ /g, "-")}`}>{h}</span>
              ))}
            </div>

            {filteredRows.map((r) => {
              const isOk = r.health === "ok";
              const activeCount = liveByAgent.get(r.agent) ?? 0;
              const label = r.health_label ?? (isOk ? "Ready" : "Blocked");
              const short = r.health_short ?? (isOk ? null : r.health_reason);
              const hasDetail = !!r.health_reason && !isOk;
              const isOpen = !!open[r.agent];
              const started = ageOf(r.last_started_at);
              const route = r.last_route_label ?? r.last_route;
              const name = agentDisplay(r.agent, r.display);
              const patch = r.patch_state ?? "none";
              const acctBad = r.account ? stateWord(r.account) : null;
              const namedAcct = !!r.account?.account;
              const authed = isAgentAuthed(r);
              const pill = authPill(r.account);
              // a sign-in the server cannot read: its reason, for a hover
              const uncheckedWhy = uncheckedWord(r.account) ? r.account?.state_reason || undefined : undefined;
              const barPct = r.sessions_7d > 0 ? Math.max(8, (r.sessions_7d / maxSess) * 100) : 0;
              const patcherSummary = patcherByAgent.get(r.agent.toLowerCase()) ?? null;
              const patcherState = patcherSummary ? patcherStateInfo(patcherSummary.state) : null;
              const hasPatchSavings = patcherSummary != null && patcherSummary.tokens_saved != null;
              const savedTokens = hasPatchSavings ? patcherSummary.tokens_saved! : 0;
              const savedPct = hasPatchSavings ? formatSavedPct(patcherSummary.saved_pct) : null;
              const savedBadgeText = hasPatchSavings
                ? savedTokens > 0
                  ? `-${tokens(savedTokens)} tok${savedPct ? ` (-${savedPct})` : ""}`
                  : savedTokens < 0
                    ? `+${tokens(Math.abs(savedTokens))} tok${savedPct ? ` (+${savedPct})` : ""}`
                    : `0 tok${savedPct ? ` (${savedPct})` : ""}`
                : "";
              const supportsPatcher = PATCHER_SUPPORTED_AGENTS.has(r.agent.toLowerCase()) || patcherSummary != null;

              return (
                <article
                  key={r.agent}
                  role="row"
                  className={`fl-card rk-row${isOk ? "" : " down"}${activeCount > 0 ? " active" : ""}`}
                >
                  {/* Card Header: Icon, Name, Version/Driver/Patch badges, Health Status */}
                  <header className="fl-head">
                    <div className="fl-ico">
                      <BrandIcon kind="agent" id={r.agent} name={name} size={26} />
                    </div>
                    <div className="fl-title-col">
                      <div className="rk-nm" role="cell">
                        <b>{name}</b>
                        {name.toLowerCase() !== r.agent.toLowerCase() && <span className="code rk-id">{r.agent}</span>}
                      </div>
                      <div className="fl-badges">
                        <span className="fl-ver rk-ver" role="cell" data-l="Version">{r.version ? `v${r.version}` : "No version"}</span>
                        <span className="fl-drv rk-drv" role="cell" data-l="Driver">{driverLabel(r.driver)}</span>
                        <span className="pt" role="cell" data-l="Patch">
                          <span className={`tag${patch === "none" || patch === "unpatched" ? " none" : patch === "patched" ? " ok" : ""}`}>{patch}</span>
                        </span>
                      </div>
                    </div>
                    <div className="fl-status-col">
                      <span className={`led${isOk ? " on" : ""}`} role="cell" aria-label={`Status: ${label}`}>
                        <StatusRing ok={isOk} active={activeCount > 0} />
                      </span>
                      <span className={`rk-hw${isOk ? " ok" : " bad"}`} role="cell">
                        <span className="rk-hw-lbl">{activeCount > 0 && isOk ? `Live · ${activeCount}` : label}</span>
                      </span>
                    </div>
                  </header>

                  {/* Auth / Account Status Row */}
                  <div className={`fl-acct rk-ac${acctBad ? " bad" : authed ? " ok" : ""}`} role="cell" data-l="Account">
                    <span className={`fl-acct-dot${acctBad ? " bad" : authed ? " ok" : ""}`} aria-hidden="true" />
                    <div className="fl-acct-body">
                      {r.account ? (
                        acctBad && !namedAcct ? (
                          <>
                            <span className="acct-bad" title={r.account.fix ?? undefined}>{acctBad}</span>
                            <span className="acct-sub" title={r.account.fix ?? undefined}>{r.account.provider_label}</span>
                          </>
                        ) : (
                          <>
                            <span className={namedAcct ? "acct-named" : "acct-anon"} title={uncheckedWhy}>
                              {namedAcct ? <Who label={r.account.label} email={r.account.account!.email} /> : r.account.label}
                            </span>
                            {acctBad ? (
                              <span className="acct-bad" title={r.account.fix ?? undefined}>{acctBad}</span>
                            ) : (
                              <span className="acct-sub">{r.account.kind === "api_key" ? "API key" : r.account.provider_label}</span>
                            )}
                          </>
                        )
                      ) : (
                        <span className="acct-sub">No account linked</span>
                      )}
                    </div>
                    <span className={`fl-auth-pill${pill.tone ? ` ${pill.tone}` : ""}`} title={uncheckedWhy}>
                      {pill.text}
                    </span>
                  </div>

                  {/* Builds & Last Started */}
                  <div className="fl-meta-row">
                    <div className="fl-builds-wrap">
                      <span className="fl-k">Builds</span>
                      <div className="rk-builds" role="cell" data-l="Builds">
                        {r.builds.length > 0 ? r.builds.map((b) => <span key={b} className="bt">{b}</span>) : <span className="fl-dim">None</span>}
                      </div>
                    </div>
                    <div className="fl-started-wrap">
                      <span className="fl-k">Last run</span>
                      <span role="cell" data-l="Last started" className={`rk-st${started ? "" : " no"}`}>{started || "Never"}</span>
                    </div>
                  </div>

                  {/* 7-Day Activity & Last Route */}
                  <div className="fl-activity">
                    <div className="fl-act-top">
                      <span className="fl-k">7-day activity</span>
                      <span className="rk-sess" role="cell">
                        <b>{r.sessions_7d}</b>
                        <span className="fl-sess-unit">{r.sessions_7d === 1 ? "session" : "sessions"}</span>
                      </span>
                    </div>
                    <span className="fl-bar" aria-hidden="true">
                      <i className={activeCount > 0 ? "live" : undefined} style={{ width: `${barPct}%` }} />
                    </span>
                    <div role="cell" data-l="Last route" className={`rk-rt${route ? "" : " no"}`} title={route ?? undefined}>
                      {route ? (
                        <span className="bi-row rk-rt-in">
                          <BrandIcon kind="model" id={route} size={14} />
                          <span className="code rk-rt-tx">{route}</span>
                        </span>
                      ) : (
                        <span>No sessions in 7 days</span>
                      )}
                    </div>
                  </div>

                  {/* Prefix Patch Savings Strip */}
                  {hasPatchSavings && patcherSummary && patcherState && (
                    <div
                      className={`fl-patch-strip${patcherState.patched ? " patched" : ""}${patcherSummary.drift ? " has-drift" : ""}`}
                      aria-label="Prefix patch savings"
                    >
                      <div className="fl-patch-top">
                        <span className="fl-patch-status">
                          <span className={`fl-patch-dot${patcherState.patched ? " ok" : ""}`} aria-hidden="true" />
                          <span className={`fl-patch-state${patcherState.patched ? " ok" : ""}`}>{patcherState.label}</span>
                        </span>
                        <span className={`fl-patch-badge${savedTokens > 0 ? " saved" : ""}`}>
                          {savedBadgeText}
                        </span>
                      </div>
                      <div className="fl-patch-meta">
                        <span>
                          {patcherSummary.blocks_suppressed ?? 0} suppressed · {patcherSummary.blocks_edited ?? 0} edited
                        </span>
                      </div>
                      {patcherSummary.drift && (
                        <div className="fl-patch-drift" title={patcherSummary.drift}>
                          <span className="fl-patch-drift-dot" aria-hidden="true" />
                          <span>{patcherSummary.drift}</span>
                        </div>
                      )}
                    </div>
                  )}

                  {/* Health Note / Expandable Detail */}
                  {short && !isOpen && <div className="rk-short">{short}</div>}
                  {hasDetail && isOpen && (
                    <div className="rk-detail" id={`fl-${r.agent}`}>
                      <h3>{short ?? label}</h3>
                      <p className="code">{r.health_reason}</p>
                    </div>
                  )}

                  {/* Quick Actions */}
                  <footer className="fl-actions">
                    <button
                      type="button"
                      className="btn sm fill"
                      disabled={!isOk}
                      title={!isOk ? (short ?? "Agent is not ready to start") : `Start a session with ${name}`}
                      onClick={() => { window.location.hash = `#/start?agent=${encodeURIComponent(r.agent)}`; }}
                    >
                      Start session
                    </button>
                    <button
                      type="button"
                      className="btn sm"
                      onClick={() => { window.location.hash = "#/doctor"; }}
                    >
                      Configure
                    </button>
                    <button
                      type="button"
                      className="btn sm quiet"
                      onClick={() => { window.location.hash = `#/routes?agent=${encodeURIComponent(r.agent)}`; }}
                    >
                      Routes
                    </button>
                    {supportsPatcher && (
                      <button
                        type="button"
                        className={`btn sm fl-patch-btn${patcherState?.patched ? " patched" : ""}`}
                        onClick={() => setSelectedPatcherAgent(r.agent)}
                      >
                        <BrandIcon kind="service" id="agent-patcher" name="Agent Patcher" size={14} />
                        <span>Prompt patches</span>
                      </button>
                    )}
                    {hasDetail && (
                      <button
                        type="button"
                        className="btn sm quiet fl-det-btn"
                        aria-expanded={isOpen}
                        aria-controls={`fl-${r.agent}`}
                        onClick={() => setOpen((prev) => ({ ...prev, [r.agent]: !isOpen }))}
                      >
                        {isOpen ? "Hide" : "Detail"}
                      </button>
                    )}
                  </footer>
                </article>
              );
            })}
          </div>
        )}
      </div>

      {selectedPatcherAgent && (
        <PickerSheet
          title={`${agentDisplay(selectedPatcherAgent, selectedPatcherRow?.display)} · Prompt patches`}
          subtitle="agent-patcher prefix blocks & token savings"
          close={closePatcherSheet}
        >
          <div className="fl-patcher-sheet">
            <Suspense
              fallback={
                <SkeletonGroup label="Loading prompt patches" className="fl-patcher-skel">
                  <Skeleton h={64} w="100%" />
                  <Skeleton h={44} w="100%" />
                  <Skeleton h={44} w="100%" />
                  <Skeleton h={44} w="100%" />
                </SkeletonGroup>
              }
            >
              <PatcherBridge agent={selectedPatcherAgent} />
            </Suspense>
          </div>
        </PickerSheet>
      )}
    </Page>
  );
}
