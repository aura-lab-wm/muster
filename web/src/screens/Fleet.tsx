import { useState } from "react";
import { api } from "../api/client";
import { PageHead, Page } from "../components/PageHead";
import { ErrorLine } from "../components/ui";
import { ageOf, agentDisplay, driverLabel } from "../format";
import { useAsync, useStore } from "../state/store";

export function FleetScreen() {
  const { data, error } = useAsync(() => api.fleet(), []);
  const { sessions } = useStore();
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const rows = data ?? [];
  const ok = rows.filter((r) => r.health === "ok").length;
  const live = sessions.filter((s) => s.status === "streaming" || s.status === "waiting").length;
  const maxSess = Math.max(1, ...rows.map((r) => r.sessions_7d));
  return (
    <Page>
      <PageHead label="Fleet · agents installed on this Mac" title="The" accent="fleet" stats={[{ v: String(rows.length), l: "Agents" }, { v: String(ok), l: "Ready" }, { v: String(live), l: "Live sessions" }]} />
      <div className="rackwrap">
        {error && <ErrorLine error={error} />}
        <div className="rack" role="list" aria-label="Agents">
          <div className="rk-row rk-hdr" aria-hidden="true">
            <span /><span /><span className="lbl">Agent</span><span className="lbl">Version</span><span className="lbl">Driver</span><span className="lbl">Builds</span><span className="lbl">Patch</span><span className="lbl">7 days</span><span className="lbl">Last route</span><span className="lbl">Last started</span><span className="lbl">Health</span>
          </div>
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
              <div key={r.agent} role="listitem" className={`mod${isOk ? "" : " down"}`}>
                <div className="rk-row">
                  <div className="ear" aria-hidden="true"><i /><span>{String(i + 1).padStart(2, "0")}</span><i /></div>
                  <span className={`led${isOk ? " on" : ""}`} role="img" aria-label={isOk ? "answering" : "not answering"} />
                  <div className="rk-nm"><b>{name}</b>{name.toLowerCase() !== r.agent.toLowerCase() && <span className="code">{r.agent}</span>}</div>
                  <span className="rk-ver" data-l="Version">{r.version ?? "–"}</span>
                  <span className="rk-drv" data-l="Driver">{driverLabel(r.driver)}</span>
                  <div className="rk-builds" data-l="Builds">{r.builds.map((b) => <span key={b} className="bt">{b}</span>)}</div>
                  <span className="pt" data-l="Patch"><span className={`tag${patch === "none" || patch === "unpatched" ? " none" : ""}`}>{patch}</span></span>
                  <span className="rk-sess"><b>{r.sessions_7d}</b><span className="bar" role="img" aria-label={`${r.sessions_7d} sessions in the last 7 days`}><i style={{ width: `${(r.sessions_7d / maxSess) * 100}%` }} /></span></span>
                  <span data-l="Last route" className={`rk-rt${route ? "" : " no"}`} title={route ?? undefined}>{route ?? "No sessions in 7 days"}</span>
                  <span data-l="Last started" className={`rk-st${started ? "" : " no"}`}>{started || "Never"}</span>
                  <span className="rk-hw">
                    <span>{label}</span>
                    {hasDetail && <button type="button" aria-expanded={isOpen} aria-controls={`fl-${r.agent}`} onClick={() => setOpen({ ...open, [r.agent]: !isOpen })}>Detail</button>}
                  </span>
                </div>
                {short && <div className="rk-short">{short}</div>}
                {hasDetail && isOpen && (
                  <div className="rk-detail" id={`fl-${r.agent}`}>
                    <h3>{short ?? label}</h3>
                    <p className="code">{r.health_reason}</p>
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
