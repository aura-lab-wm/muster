import { useState } from "react";
import { api } from "../api/client";
import type { MoneyDoc } from "../api/types";
import { PageHead, Page } from "../components/PageHead";
import { ErrorLine } from "../components/ui";
import { ago, usd } from "../format";
import { useAsync } from "../state/store";

function Breakdown({ title, data }: { title: string; data: Record<string, number> }) {
  const rows = Object.entries(data).sort((a, b) => b[1] - a[1]);
  const max = Math.max(...rows.map((r) => r[1]), 0.0001);
  return (
    <section style={{ padding: "16px 0 0" }}>
      <div className="lb" style={{ color: "var(--ink)", paddingBottom: 8, borderBottom: "1.5px solid var(--rule)" }}>{title}</div>
      {rows.length === 0 && <div style={{ padding: "10px 0", color: "var(--ink3)", fontSize: 13 }}>Nothing charged.</div>}
      {rows.map(([k, v]) => (
        <div key={k} style={{ display: "grid", gridTemplateColumns: "130px minmax(0, 1fr) 70px", alignItems: "center", gap: 12, padding: "8px 0", borderBottom: "1px solid var(--line)", fontSize: 13.5 }}>
          <span>{k}</span><span className="bar" role="img" aria-label={`${k} ${usd(v)}`}><i style={{ width: `${(v / max) * 100}%`, background: "var(--amber)" }} /></span><b className="mo" style={{ fontSize: 12, textAlign: "right" }}>{usd(v)}</b>
        </div>
      ))}
    </section>
  );
}

export function MoneyScreen() {
  const [since, setSince] = useState<"today" | "7d">("today");
  const { data, error } = useAsync(() => api.money(since), [since]);
  const d: MoneyDoc | null = data;
  const resets = (r: string | number | null) => {
    if (r == null) return "";
    const t = new Date(typeof r === "number" && r < 1e12 ? r * 1000 : r);
    return `resets ${t.toLocaleString("en-US", { weekday: "short", hour: "2-digit", minute: "2-digit", hour12: false })}`;
  };
  return (
    <Page>
      <PageHead label={since === "today" ? "Today" : "Last 7 days"} title="What it" accent="costs" stats={d ? [{ v: usd(d.charged.total_usd), l: "Charged" }, { v: usd(d.est.api_value_usd, true), l: "API value (estimate)" }] : []} />
      <div style={{ overflow: "auto", flex: 1, padding: "0 26px 26px" }}>
        {error && <ErrorLine error={error} />}
        <div role="group" aria-label="Period" style={{ display: "flex", margin: "16px 0 0" }}>
          <button className={`bt sm${since === "today" ? " on" : ""}`} aria-pressed={since === "today"} onClick={() => setSince("today")}>Today</button>
          <button className={`bt sm${since === "7d" ? " on" : ""}`} aria-pressed={since === "7d"} onClick={() => setSince("7d")}>7 days</button>
        </div>
        {d && (
          <div style={{ display: "grid", gridTemplateColumns: "repeat(3, minmax(0, 1fr))", gap: 32 }}>
            <Breakdown title="Charged by agent" data={d.charged.by_agent} />
            <Breakdown title="Charged by provider" data={d.charged.by_provider} />
            <Breakdown title="Charged by billing" data={d.charged.by_billing} />
          </div>
        )}
        {d && (
          <div style={{ display: "grid", gridTemplateColumns: "minmax(0, 1fr) minmax(0, 1fr)", gap: 32, marginTop: 26 }}>
            <section>
              <div className="lb" style={{ color: "var(--ink)", paddingBottom: 8, borderBottom: "1.5px solid var(--rule)" }}>Plan windows</div>
              {d.plan_windows.map((w, i) => (
                <div key={i} style={{ display: "grid", gridTemplateColumns: "110px 70px minmax(0, 1fr) 44px 150px", alignItems: "center", gap: 10, padding: "9px 0", borderBottom: "1px solid var(--line)", fontSize: 13.5 }}>
                  <span>{w.provider}</span><span style={{ color: "var(--ink2)" }}>{w.window}</span>
                  <span className="bar" role="img" aria-label={`${w.provider} ${w.window} ${Math.round(w.used_pct)} percent used`}><i style={{ width: `${w.used_pct}%` }} /></span>
                  <b className="mo" style={{ fontSize: 12, textAlign: "right" }}>{Math.round(w.used_pct)}%</b>
                  <span className="mo" style={{ fontSize: 10.5, color: "var(--ink3)", whiteSpace: "nowrap" }}>{resets(w.resets_at)}<br />read {ago(w.age_s)}</span>
                </div>
              ))}
            </section>
            <section>
              <div className="lb" style={{ color: "var(--ink)", paddingBottom: 8, borderBottom: "1.5px solid var(--rule)" }}>Balances</div>
              {d.balances.map((b) => (
                <div key={b.provider} style={{ display: "grid", gridTemplateColumns: "140px minmax(0, 1fr) 110px", alignItems: "center", gap: 10, padding: "9px 0", borderBottom: "1px solid var(--line)", fontSize: 13.5 }}>
                  <span>{b.provider}</span><b className="mo" style={{ fontSize: 13 }}>{usd(b.usd)}{b.cap_usd != null ? <span style={{ color: "var(--ink3)", fontWeight: 400 }}> of {usd(b.cap_usd)} cap</span> : null}</b>
                  <span className="mo" style={{ fontSize: 10.5, color: "var(--ink3)" }}>read {ago(b.age_s)}</span>
                </div>
              ))}
            </section>
          </div>
        )}
        {d && (
          <div style={{ marginTop: 22, fontSize: 12, lineHeight: 1.6, color: "var(--ink3)" }}>
            <div>~ {d.est.note ?? "estimate from the price table"} · charged amounts come from the ledgers only.</div>
            {d.sources.length > 0 && <div>Sources: {d.sources.join(" · ")}</div>}
          </div>
        )}
      </div>
    </Page>
  );
}
