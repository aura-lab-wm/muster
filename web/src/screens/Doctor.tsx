import { api } from "../api/client";
import { PageHead, Page } from "../components/PageHead";
import { ErrorLine } from "../components/ui";
import { useAsync } from "../state/store";

function Check({ ok, label, detail }: { ok: boolean; label: string; detail?: string }) {
  return (
    <div style={{ display: "grid", gridTemplateColumns: "76px 200px minmax(0, 1fr)", gap: 12, alignItems: "baseline", padding: "9px 0", borderBottom: "1px solid var(--line)", fontSize: 13.5 }}>
      <span className="lb" style={{ color: ok ? "var(--green)" : "var(--red)" }}>{ok ? "✓ Pass" : "✕ Fail"}</span>
      <b style={{ fontVariationSettings: '"wdth" 106' }}>{label}</b>
      <span className="mo" style={{ fontSize: 11.5, color: "var(--ink3)", overflowWrap: "anywhere" }}>{detail}</span>
    </div>
  );
}

export function DoctorScreen() {
  const { data: d, error } = useAsync(() => api.doctor(), []);
  const fails = d ? d.agents.filter((a) => !a.binary_found || !a.headless_resolved || !a.start_allowed).length : 0;
  return (
    <Page>
      <PageHead label="Checks" title="Is everything" accent="healthy" stats={d ? [{ v: String(d.summary.agents_total), l: "Agents" }, { v: String(d.summary.headless_resolved), l: "Headless ready" }, { v: String(fails), l: "Need attention" }] : []} />
      <div style={{ overflow: "auto", flex: 1, padding: "0 26px 26px" }}>
        {error && <ErrorLine error={error} />}
        {d && (
          <>
            <div className="lb" style={{ color: "var(--ink)", margin: "16px 0 0", paddingBottom: 8, borderBottom: "1.5px solid var(--rule)" }}>Services</div>
            {Object.entries(d.services).map(([k, s]) => <Check key={k} ok={s.reachable && s.healthy !== false} label={k.replace(/_/g, " ")} detail={`${s.addr}${s.http_status ? ` · HTTP ${s.http_status}` : ""}${s.error ? ` · ${s.error}` : ""}`} />)}
            <Check ok={!d.agent_patcher.error && d.agent_patcher.drift.length === 0} label="agent-patcher" detail={d.agent_patcher.error ?? `${d.agent_patcher.path ?? ""} · drift: ${d.agent_patcher.drift.length}`} />
            <div className="lb" style={{ color: "var(--ink)", margin: "22px 0 0", paddingBottom: 8, borderBottom: "1.5px solid var(--rule)" }}>Agents</div>
            {d.agents.map((a) => (
              <Check key={a.name} ok={a.binary_found && a.headless_resolved && a.start_allowed} label={`${a.name} ${a.version ?? ""}`}
                detail={!a.start_allowed ? `start refused: ${a.guard?.reasons?.[0] ?? a.guard?.state ?? "guard"}` : `${a.driver} · ${a.patch?.state ?? "unpatched"}${a.patch?.detail ? ` · ${a.patch.detail}` : ""}`} />
            ))}
            {d.probes && d.probes.length > 0 && (
              <>
                <div className="lb" style={{ color: "var(--ink)", margin: "22px 0 10px", paddingBottom: 8, borderBottom: "1.5px solid var(--rule)" }}>Probe sheets · handshake only, no prompt</div>
                <div style={{ display: "grid", gridTemplateColumns: "repeat(auto-fill, minmax(340px, 1fr))", gap: 16 }}>
                  {d.probes.map((p) => (
                    <details key={p.agent} style={{ border: "1px solid var(--line)", borderTop: "1.5px solid var(--rule)", padding: "10px 14px" }}>
                      <summary style={{ cursor: "pointer", fontWeight: 700, fontVariationSettings: '"wdth" 106' }}>{p.agent} <span className="mo" style={{ fontSize: 10.5, color: "var(--ink3)", fontWeight: 400 }}>{String(p.sheet.driver ?? "")}</span></summary>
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
