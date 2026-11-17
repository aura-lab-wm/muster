import { useState } from "react";
import { BrandIcon } from "../components/BrandIcon";
import { PageHead, Page } from "../components/PageHead";
import { ErrorLine } from "../components/ui";
import { ageOf, agentDisplay, driverLabel, liveCount } from "../format";
import { RackSkeleton } from "../components/Skeletons";
import { useFleet } from "../api/queries";
import { useStore } from "../state/store";
import { Who } from "../components/Who";
import { stateWord } from "./Start";

export function FleetScreen() {
  // the held fleet paints at once on a later visit (or after a fetch-ahead) while it is asked for again
  const { data, error } = useFleet();
  const { sessions } = useStore();
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const rows = data ?? [];
  const ok = rows.filter((r) => r.health === "ok").length;
  const live = liveCount(sessions);
  const maxSess = Math.max(1, ...rows.map((r) => r.sessions_7d));
  return (
    <Page>
      <PageHead label="Fleet · agents installed on this Mac" title="The" accent="fleet" stats={[{ v: data ? String(rows.length) : "–", l: "Agents" }, { v: data ? String(ok) : "–", l: "Ready" }, { v: String(live), l: "Live sessions" }]} />
      <div className="rackwrap">
        {error && <ErrorLine error={`The fleet could not be read: ${error}`} />}
        <div className="rack" role="table" aria-label="Agents">
          <div className="rk-row rk-hdr" role="row">
            <span aria-hidden="true" /><span role="columnheader" className="lbl"><span className="sr-only">Status</span></span>
            {["Agent", "Account", "Version", "Driver", "Builds", "Patch", "7 days", "Last route", "Last started", "Health"].map((h) => <span key={h} role="columnheader" className={`lbl h-${h.toLowerCase().replace(/ /g, "-")}`}>{h}</span>)}
          </div>
          {!data && !error && <RackSkeleton label="Loading the agents" />}
          {rows.map((r, i) => {
            const isOk = r.health === "ok";
            const label = r.health_label ?? (isOk ? "Ready" : "Blocked");
            const short = r.health_short ?? (isOk ? null : r.health_reason);
            const hasDetail = !!r.health_reason && !isOk;
            const isOpen = !!open[r.agent];
            const started = ageOf(r.last_started_at);
            const route = r.last_route_label ?? r.last_route;
            const name = agentDisplay(r.agent, r.display);
            const patch = r.patch_state ?? "none";
            return (
              <div key={r.agent} role="rowgroup" className={`mod${isOk ? "" : " down"}`}>
                <div className="rk-row" role="row">
                  <div className="ear" aria-hidden="true"><i /><span>{String(i + 1).padStart(2, "0")}</span><i /></div>
                  <span className={`led${isOk ? " on" : ""}`} role="cell" aria-label={isOk ? "Status: answering" : "Status: not answering"} />
                  <div className="rk-nm" role="cell"><b className="bi-row"><BrandIcon kind="agent" id={r.agent} name={name} size={22} />{name}</b>{name.toLowerCase() !== r.agent.toLowerCase() && <span className="code rk-id">{r.agent}</span>}
                    {/* a narrower window has no Version and Driver columns: they are written under the name instead */}
                    <span className="code rk-vd">{[name.toLowerCase() !== r.agent.toLowerCase() ? r.agent : null, r.version, driverLabel(r.driver)].filter(Boolean).join(" · ")}</span></div>
                  <div className="rk-ac" role="cell" data-l="Account">
                    {r.account ? <><span>{r.account.account ? <Who label={r.account.label} email={r.account.account.email} /> : r.account.label}</span>{stateWord(r.account) ? <span className="acct-bad" title={r.account.fix ?? undefined}>{stateWord(r.account)}</span> : <span className="acct-sub">{r.account.kind === "api_key" ? "API key" : r.account.provider_label}</span>}</> : <span className="acct-sub">–</span>}
                  </div>
                  <span className="rk-ver" role="cell" data-l="Version">{r.version ?? "–"}</span>
                  <span className="rk-drv" role="cell" data-l="Driver">{driverLabel(r.driver)}</span>
                  <div className="rk-builds" role="cell" data-l="Builds">{r.builds.map((b) => <span key={b} className="bt">{b}</span>)}</div>
                  <span className="pt" role="cell" data-l="Patch"><span className={`tag${patch === "none" || patch === "unpatched" ? " none" : ""}`}>{patch}</span></span>
                  <span className="rk-sess" role="cell"><b>{r.sessions_7d}</b><span className="bar" aria-hidden="true"><i style={{ width: `${(r.sessions_7d / maxSess) * 100}%` }} /></span></span>
                  <span role="cell" data-l="Last route" className={`rk-rt${route ? "" : " no"}`} title={route ?? undefined}>{route ?? "No sessions in 7 days"}</span>
                  <span role="cell" data-l="Last started" className={`rk-st${started ? "" : " no"}`}>{started || "Never"}</span>
                  <span className="rk-hw" role="cell">
                    <span>{label}</span>
                    {hasDetail && <button type="button" aria-expanded={isOpen} aria-controls={`fl-${r.agent}`} onClick={() => setOpen({ ...open, [r.agent]: !isOpen })}>Detail</button>}
                  </span>
                </div>
                {short && <div className="rk-short" role="row"><span role="cell">{short}</span></div>}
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
