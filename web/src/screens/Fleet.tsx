import { api } from "../api/client";
import { PageHead, Page } from "../components/PageHead";
import { AgentName, ErrorLine, HealthDot } from "../components/ui";
import { agentDisplay, driverLabel } from "../format";
import { useAsync, useStore } from "../state/store";

const ago = (iso: string | null | undefined): string => {
  if (!iso) return "never";
  const m = Math.round((Date.now() - Date.parse(iso)) / 60000);
  return m < 1 ? "just now" : m < 90 ? `${m} min ago` : m < 2880 ? `${Math.round(m / 60)} h ago` : `${Math.round(m / 1440)} d ago`;
};

export function FleetScreen() {
  const { data, error } = useAsync(() => api.fleet(), []);
  const { sessions } = useStore();
  const rows = data ?? [];
  const ok = rows.filter((r) => r.health === "ok").length;
  return (
    <Page>
      <PageHead label="Agents on this machine" title="The" accent="fleet" stats={[{ v: String(rows.length), l: "Agents" }, { v: String(ok), l: "Ready" }, { v: String(sessions.filter((s) => s.status === "streaming" || s.status === "waiting").length), l: "Live sessions" }]} />
      <div style={{ overflow: "auto", flex: 1 }}>
        {error && <ErrorLine error={error} />}
        <table className="tbl fleet">
          <colgroup><col style={{ width: "13%" }} /><col style={{ width: "9%" }} /><col style={{ width: "9%" }} /><col style={{ width: "13%" }} /><col style={{ width: "9%" }} /><col style={{ width: "11%" }} /><col style={{ width: "12%" }} /><col style={{ width: "10%" }} /><col style={{ width: "14%" }} /></colgroup>
          <thead>
            <tr><th>Agent</th><th>Version</th><th>Driver</th><th>Builds</th><th>Patch state</th><th className="r">Sessions · 7 d</th><th>Last route</th><th>Last started</th><th>Health</th></tr>
          </thead>
          <tbody>
            {rows.map((r) => {
              const label = r.health_label ?? (r.health === "ok" ? "Ready" : "Blocked");
              const short = r.health_short ?? (r.health === "ok" ? null : r.health_reason);
              return (
                <tr key={r.agent}>
                  <td><AgentName name={r.agent} display={agentDisplay(r.agent, r.display)} size={15} /></td>
                  <td className="code" style={{ fontSize: 12 }}>{r.version ?? "–"}</td>
                  <td>{driverLabel(r.driver)}</td>
                  <td className="wrapok"><span className="code bl">{r.builds.map((b) => <span key={b}>{b}</span>)}</span></td>
                  <td><span className="code" style={{ fontSize: 11, color: r.patch_state === "patched" ? "var(--accent)" : "var(--ink-2)" }}>{(r.patch_state ?? "none").toUpperCase()}</span></td>
                  <td className="r code">{r.sessions_7d}</td>
                  <td style={{ fontSize: 13, maxWidth: 0, overflow: "hidden", textOverflow: "ellipsis" }} title={r.last_route_label ?? r.last_route ?? undefined}>{r.last_route_label ?? r.last_route ?? "–"}</td>
                  <td className="code" style={{ fontSize: 11.5, color: "var(--ink-3)" }}>{ago(r.last_started_at)}</td>
                  <td className="wrapok">
                    <span style={{ display: "inline-flex", alignItems: "center", gap: 8, verticalAlign: "top" }}>
                      <HealthDot health={r.health} /><b style={{ fontWeight: 600, color: r.health === "ok" ? undefined : "var(--del-ink)" }}>{label}</b>
                    </span>
                    {short && <div style={{ fontSize: 12.5, color: "var(--ink-3)", marginTop: 2 }}>{short}</div>}
                    {r.health_reason && r.health_reason !== short && (
                      <details style={{ fontSize: 12, marginTop: 2 }}>
                        <summary style={{ cursor: "pointer", color: "var(--ink-3)" }}>Full detail</summary>
                        <div className="code" style={{ fontSize: 11, lineHeight: 1.5, color: "var(--ink-2)", overflowWrap: "anywhere", whiteSpace: "normal", marginTop: 4 }}>{r.health_reason}</div>
                      </details>
                    )}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>
    </Page>
  );
}
