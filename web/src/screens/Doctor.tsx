import { api } from "../api/client";
import type { DoctorAgent } from "../api/types";
import { PageHead, Page } from "../components/PageHead";
import { AgentName, ErrorLine } from "../components/ui";
import { agentDisplay, driverLabel } from "../format";
import { useAsync, useStore } from "../state/store";

function Check({ ok, label, detail, fix }: { ok: boolean; label: React.ReactNode; detail?: string; fix?: string | null }) {
  return (
    <div style={{ display: "grid", gridTemplateColumns: "76px 240px minmax(0, 1fr)", gap: 12, alignItems: "baseline", padding: "9px 0", borderBottom: "1px solid var(--line)", fontSize: 13.5 }}>
      <span className="lb" style={{ color: ok ? "var(--green)" : "var(--red)" }}>{ok ? "✓ Pass" : "✕ Fail"}</span>
      <span>{label}</span>
      <span style={{ fontSize: 13, color: "var(--ink2)", overflowWrap: "anywhere" }}>
        {detail}
        {fix && <span style={{ display: "block", color: "var(--ink)", marginTop: 2 }}>To fix: {fix}</span>}
      </span>
    </div>
  );
}

const SERVICE: Record<string, string> = { hub: "Hub", meter_front_door: "Meter front door" };

export function DoctorScreen() {
  const { data: d, error } = useAsync(() => api.doctor(), []);
  const { agents } = useStore();
  const isReady = (a: DoctorAgent) => a.ready ?? (a.binary_found && a.headless_resolved && a.start_allowed);
  const ready = d ? d.agents.filter(isReady).length : 0;
  const fails = d ? d.agents.length - ready : 0;
  return (
    <Page>
      <PageHead label="Checks" title="Is everything" accent="healthy" stats={d ? [{ v: String(d.summary.agents_total), l: "Agents" }, { v: String(ready), l: "Ready to start" }, { v: String(fails), l: "Need attention" }] : []} />
      <div style={{ overflow: "auto", flex: 1, padding: "0 26px 26px" }}>
        {error && <ErrorLine error={error} />}
        {d && (
          <>
            <div className="lb" style={{ color: "var(--ink)", margin: "16px 0 0", paddingBottom: 8, borderBottom: "1.5px solid var(--rule)" }}>Services</div>
            {Object.entries(d.services).map(([k, s]) => <Check key={k} ok={s.reachable && s.healthy !== false} label={<b style={{ fontVariationSettings: '"wdth" 106' }}>{SERVICE[k] ?? k.replace(/_/g, " ")}</b>} detail={`${s.reachable ? (s.healthy === false ? "Reachable, but not healthy" : "Answering") : "Not answering"} on ${s.addr}${s.http_status ? ` · HTTP ${s.http_status}` : ""}${s.error ? ` · ${s.error}` : ""}`} fix={s.reachable ? null : k === "hub" ? "start the hub, then run the check again." : null} />)}
            <Check ok={!d.agent_patcher.error && d.agent_patcher.drift.length === 0} label={<b style={{ fontVariationSettings: '"wdth" 106' }}>agent-patcher</b>} detail={d.agent_patcher.error ?? (d.agent_patcher.drift.length === 0 ? "Found, no drift" : `Drift in ${d.agent_patcher.drift.length} agents`)} />
            <div className="lb" style={{ color: "var(--ink)", margin: "22px 0 0", paddingBottom: 8, borderBottom: "1.5px solid var(--rule)" }}>Agents</div>
            {d.agents.map((a) => {
              const ok = isReady(a);
              const note = [a.patch?.state && a.patch.state !== "unpatched" ? `${a.patch.state}${a.patch.detail && a.patch.detail.length <= 32 && !/\d/.test(a.patch.detail) ? `, ${a.patch.detail}` : ""}` : null].filter(Boolean).join("");
              const detail = ok ? [driverLabel(a.driver), a.version, note].filter(Boolean).join(" · ") : a.headline ?? "Needs attention";
              return <Check key={a.name} ok={ok} label={<><AgentName name={a.name} display={a.display} />{a.version && <span className="mo" style={{ fontSize: 11, color: "var(--ink3)", marginLeft: 8 }}>{a.version}</span>}</>} detail={detail} fix={ok ? null : a.fix} />;
            })}
            {d.probes && d.probes.length > 0 && (
              <>
                <div className="lb" style={{ color: "var(--ink)", margin: "22px 0 10px", paddingBottom: 8, borderBottom: "1.5px solid var(--rule)" }}>Probe sheets · handshake only, no prompt</div>
                <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(340px, 1fr))", gap: 16 }}>
                  {d.probes.map((p) => (
                    <details key={p.agent} style={{ border: "1px solid var(--line)", borderTop: "1.5px solid var(--rule)", padding: "10px 14px" }}>
                      <summary style={{ cursor: "pointer", fontWeight: 700, fontVariationSettings: '"wdth" 106' }}>{agentDisplay(p.agent, agents.find((x) => x.name === p.agent)?.display)} <span className="mo" style={{ fontSize: 10.5, color: "var(--ink3)", fontWeight: 400 }}>{String(p.sheet.driver ?? "")}</span></summary>
                      <pre className="mo" style={{ margin: "10px 0 0", fontSize: 10.5, lineHeight: 1.5, whiteSpace: "pre-wrap", overflowWrap: "anywhere", color: "var(--ink2)", maxHeight: 240, overflow: "auto" }}>{JSON.stringify(p.sheet.facts ?? p.sheet, null, 1)}</pre>
                    </details>
                  ))}
                </div>
              </>
            )}
          </>
        )}
      </div>
    </Page>
  );
}
