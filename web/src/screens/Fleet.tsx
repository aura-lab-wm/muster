import { useMemo, useState } from "react";
import { BrandIcon } from "../components/BrandIcon";
import { PageHead, Page } from "../components/PageHead";
import { ErrorLine } from "../components/ui";
import { ageOf, agentDisplay, driverLabel, isEnded, liveCount } from "../format";
import { RackSkeleton } from "../components/Skeletons";
import { useFleet } from "../api/queries";
import { useStore } from "../state/store";
import { Who } from "../components/Who";
import { stateWord } from "./Start";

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

export function FleetScreen() {
  // the held fleet paints at once on a later visit (or after a fetch-ahead) while it is asked for again
  const { data, error } = useFleet();
  const { sessions } = useStore();
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const rows = data ?? [];
  const ok = rows.filter((r) => r.health === "ok").length;
  const blocked = rows.length - ok;
  const live = liveCount(sessions);
  const liveByAgent = useMemo(() => {
    const m = new Map<string, number>();
    for (const s of sessions) if (!isEnded(s)) m.set(s.agent, (m.get(s.agent) ?? 0) + 1);
    return m;
  }, [sessions]);
  const maxSess = Math.max(1, ...rows.map((r) => r.sessions_7d));
  return (
    <Page>
      <PageHead
        label="Fleet · agents installed on this Mac"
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
        <div className="rack" role="table" aria-label="Agents">
          <div className="rk-row rk-hdr" role="row">
            <span aria-hidden="true" />
            <span role="columnheader" className="lbl"><span className="sr-only">Status</span></span>
            {["Agent", "Account", "Version", "Driver", "Builds", "Patch", "7 days", "Last route", "Last started", "Health"].map((h) => (
              <span key={h} role="columnheader" className={`lbl h-${h.toLowerCase().replace(/ /g, "-")}`}>{h}</span>
            ))}
          </div>
          {!data && !error && <RackSkeleton label="Loading the agents" />}
          {rows.map((r) => {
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
            return (
              <div key={r.agent} role="rowgroup" className={`mod${isOk ? "" : " down"}${activeCount > 0 ? " active" : ""}`}>
                <div className="rk-row" role="row">
                  <span aria-hidden="true" />
                  <span className={`led${isOk ? " on" : ""}`} role="cell" aria-label={isOk ? "Status: answering" : "Status: not answering"}>
                    <StatusRing ok={isOk} active={activeCount > 0} />
                  </span>
                  <div className="rk-nm" role="cell">
                    <b className="bi-row"><BrandIcon kind="agent" id={r.agent} name={name} size={20} />{name}</b>
                    {name.toLowerCase() !== r.agent.toLowerCase() && <span className="code rk-id">{r.agent}</span>}
                    {/* a narrower window has no Version and Driver columns: they are written under the name instead */}
                    <span className="code rk-vd">{[name.toLowerCase() !== r.agent.toLowerCase() ? r.agent : null, r.version, driverLabel(r.driver)].filter(Boolean).join(" · ")}</span>
                  </div>
                  <div className="rk-ac" role="cell" data-l="Account">
                    {r.account ? (
                      acctBad && !namedAcct ? (
                        <>
                          <span className="acct-bad" title={r.account.fix ?? undefined}>{acctBad}</span>
                          <span className="acct-sub" title={r.account.fix ?? undefined}>{r.account.provider_label}</span>
                        </>
                      ) : (
                        <>
                          <span className={namedAcct ? "acct-named" : "acct-anon"}>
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
                      <span className="acct-sub">–</span>
                    )}
                  </div>
                  <span className="rk-ver" role="cell" data-l="Version">{r.version ?? "–"}</span>
                  <span className="rk-drv" role="cell" data-l="Driver">{driverLabel(r.driver)}</span>
                  <div className="rk-builds" role="cell" data-l="Builds">{r.builds.map((b) => <span key={b} className="bt">{b}</span>)}</div>
                  <span className="pt" role="cell" data-l="Patch">
                    <span className={`tag${patch === "none" || patch === "unpatched" ? " none" : patch === "patched" ? " ok" : ""}`}>{patch}</span>
                  </span>
                  <span className="rk-sess" role="cell">
                    <b>{r.sessions_7d}</b>
                    <span className="bar" aria-hidden="true">
                      <i className={activeCount > 0 ? "live" : undefined} style={{ width: `${r.sessions_7d > 0 ? Math.max(8, (r.sessions_7d / maxSess) * 100) : 0}%` }} />
                    </span>
                  </span>
                  <span role="cell" data-l="Last route" className={`rk-rt${route ? "" : " no"}`} title={route ?? undefined}>
                    {route ? <span className="bi-row rk-rt-in"><BrandIcon kind="model" id={route} size={15} /><span className="code rk-rt-tx">{route}</span></span> : "No sessions in 7 days"}
                  </span>
                  <span role="cell" data-l="Last started" className={`rk-st${started ? "" : " no"}`}>{started || "Never"}</span>
                  <span className={`rk-hw${isOk ? " ok" : " bad"}`} role="cell">
                    <span className="rk-hw-lbl">{activeCount > 0 && isOk ? `Live · ${activeCount}` : label}</span>
                    {hasDetail && <button type="button" aria-expanded={isOpen} aria-controls={`fl-${r.agent}`} onClick={() => setOpen({ ...open, [r.agent]: !isOpen })}>Detail</button>}
                  </span>
                </div>
                {short && !isOpen && <div className="rk-short" role="row"><span role="cell">{short}</span></div>}
                {hasDetail && isOpen && (
                  <div className="rk-detail" id={`fl-${r.agent}`} role="row">
                    <div role="cell">
                      <h3>{short ?? label}</h3>
                      <p className="code">{r.health_reason}</p>
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </Page>
  );
}
