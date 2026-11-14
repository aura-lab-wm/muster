import { api } from "../api/client";
import { PageHead, Page } from "../components/PageHead";
import { ErrorLine, HealthDot } from "../components/ui";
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
        <table className="tbl">
          <thead>
            <tr><th>Agent</th><th>Version</th><th>Driver</th><th>Builds</th><th>Patch state</th><th className="r">Sessions · 7 d</th><th>Last route</th><th>Last started</th><th>Health</th></tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.agent}>
                <td><b style={{ fontVariationSettings: '"wdth" 106', fontSize: 15 }}>{agentDisplay(r.agent, r.display)}</b></td>
                <td className="mo" style={{ fontSize: 12 }}>{r.version ?? "–"}</td>
                <td>{driverLabel(r.driver)}</td>
                <td className="mo" style={{ fontSize: 11.5 }}>{r.builds.join(" · ")}</td>
                <td><span className="mo" style={{ fontSize: 11, color: r.patch_state === "patched" ? "var(--live)" : "var(--ink2)" }}>{(r.patch_state ?? "none").toUpperCase()}</span></td>
                <td className="r mo">{r.sessions_7d}</td>
                <td className="mo" style={{ fontSize: 11.5, maxWidth: 260, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{r.last_route ?? "–"}</td>
                <td className="mo" style={{ fontSize: 11.5, color: "var(--ink3)" }}>{ago(r.last_started_at)}</td>
                <td><span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}><HealthDot health={r.health} /><span>{r.health === "ok" ? "Ready" : r.health_reason ?? "Not ready"}</span></span></td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </Page>
  );
}
