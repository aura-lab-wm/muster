import { useState } from "react";
import { api } from "../api/client";
import type { Billing } from "../api/types";
import { PageHead, Page } from "../components/PageHead";
import { Chip, ErrorLine } from "../components/ui";
import { ago, resetDate, usd } from "../format";
import { useAsync } from "../state/store";
import {
  barLayout, isStale, money, rowsOf, shortDay,
  type BalanceX, type HistoryDay, type MoneyDocX, type Row, type SourceDetail, type WindowX,
} from "./moneyModel";

const BILLINGS = ["plan", "metered", "gpu", "local", "free", "unpriced"];

function Head({ children, right }: { children: string; right?: string }) {
  return (
    <div className="mn-head"><span className="lbl" style={{ color: "var(--ink)" }}>{children}</span>{right && <span className="lbl">{right}</span>}</div>
  );
}

function Breakdown({ title, rows, kind }: { title: string; rows: Row[]; kind: "agent" | "provider" | "billing" }) {
  const max = Math.max(...rows.map((r) => r.usd), 0.0001);
  return (
    <section className="mn-col" aria-label={title}>
      <Head>{title}</Head>
      {rows.length === 0 && <div className="mn-empty">Nothing charged in this period.</div>}
      {rows.map((r) => (
        <div key={r.id} className="mn-row">
          <span className="mn-name">
            {kind === "billing" && BILLINGS.includes(r.id) ? <Chip billing={r.id as Billing} /> : r.label}
            {r.note && <small>{r.note}</small>}
          </span>
          <span className="bar" role="img" aria-label={`${r.label} ${usd(r.usd)}`}><i style={{ width: `${(r.usd / max) * 100}%`, background: "var(--attn)" }} /></span>
          <b className="code">{usd(r.usd)}</b>
        </div>
      ))}
    </section>
  );
}

const resets = (r: string | number | null) => {
  const t = resetDate(r);
  return t ? `resets ${t.toLocaleString("en-US", { weekday: "short", hour: "2-digit", minute: "2-digit", hour12: false })}` : "";
};

function Age({ age, stale }: { age: number | null; stale?: boolean }) {
  if (age == null) return <span>read time unknown</span>;
  const s = isStale(age, stale);
  return <span className={s ? "mn-stale" : undefined}>{s ? "stale · " : ""}read {ago(age)}</span>;
}

function Windows({ d }: { d: MoneyDocX }) {
  return (
    <section className="mn-col" aria-label="Plan windows">
      <Head right="share of the plan used">Plan windows</Head>
      {d.plan_windows.length === 0 && <div className="mn-empty">No source reports a plan window right now.</div>}
      {d.plan_windows.map((w: WindowX, i) => {
        const label = w.label ?? w.window;
        return (
          <div key={i} className="mn-win">
            <span className="mn-name">{label}<small>{w.provider_label ?? w.provider}</small></span>
            <span className="bar" role="img" aria-label={`${w.provider_label ?? w.provider} ${label} ${Math.round(w.used_pct)} percent used`}><i style={{ width: `${Math.min(100, w.used_pct)}%` }} /></span>
            <b className="code">{Math.round(w.used_pct)}%</b>
            <span className="code mn-meta">{resets(w.resets_at)}<br /><Age age={w.age_s} stale={w.stale} /></span>
          </div>
        );
      })}
      {d.plan_windows_missing?.map((m) => (
        <div key={m.label} className="mn-win mn-missing">
          <span className="mn-name">{m.label}<small>{m.provider_label ?? m.provider}</small></span>
          <span className="mn-none">Not reported: {m.reason}.</span>
        </div>
      ))}
    </section>
  );
}

function Balances({ d }: { d: MoneyDocX }) {
  return (
    <section className="mn-col" aria-label="Balances">
      <Head right="money left, read from the meter">Balances</Head>
      {d.balances.length === 0 && <div className="mn-empty">{d.balances_note ?? "No provider balance is available."}</div>}
      {d.balances.map((b: BalanceX) => (
        <div key={b.provider} className="mn-bal">
          <span className="mn-name">{b.label ?? b.provider}{b.error && <small>last read failed: {b.error}</small>}</span>
          <b className="code">{usd(b.usd)}{b.cap_usd != null && <span className="mn-of"> of {usd(b.cap_usd)} credited</span>}</b>
          <span className="code mn-meta"><Age age={b.age_s} stale={b.stale} /></span>
        </div>
      ))}
    </section>
  );
}

const W = 1380, H = 200, PAD = { l: 54, r: 12, t: 12, b: 38 };

function History({ days, note }: { days: HistoryDay[]; note?: string }) {
  const [asTable, setAsTable] = useState(false);
  const pw = W - PAD.l - PAD.r, ph = H - PAD.t - PAD.b;
  const { bars, max } = barLayout(days, pw, ph);
  const ticks = [0, 0.5, 1].map((f) => f * max);
  const total = days.reduce((a, d) => a + d.charged_usd, 0);
  return (
    <section className="mn-hist" aria-label="Last 7 days">
      <Head right={`${money(total)} charged in 7 days`}>Last 7 days</Head>
      <div className="mn-legend">
        <span><i className="mn-sw" style={{ background: "var(--attn)" }} />Charged, metered</span>
        <span><svg width="14" height="10" aria-hidden="true"><path d="M7 1 L12 5 L7 9 L2 5 Z" fill="none" stroke="var(--ink-2)" strokeWidth="1.5" /></svg>~API value (estimate, not billed)</span>
        <button type="button" className="btn sm" aria-pressed={asTable} onClick={() => setAsTable(!asTable)}>{asTable ? "Show chart" : "Show table"}</button>
      </div>
      {!asTable && (
        <svg className="mn-chart" viewBox={`0 0 ${W} ${H}`} role="img" aria-label={`Charged per day for the last 7 days, ${money(total)} in total; the table has the values`}>
          <g transform={`translate(${PAD.l} ${PAD.t})`}>
            {ticks.map((t) => {
              const y = ph - (t / max) * ph;
              return (
                <g key={t}>
                  <line x1={0} x2={pw} y1={y} y2={y} stroke="var(--line-2)" strokeWidth={1} />
                  <text x={-8} y={y + 3.5} textAnchor="end" className="mn-tick">{money(t)}</text>
                </g>
              );
            })}
            {bars.map((b) => {
              const s = shortDay(b.day);
              const cx = b.x + b.w / 2;
              return (
                <g key={b.day}>
                  <title>{`${s.weekday} ${s.date}: ${money(b.value)} charged, ~${money(b.est)} API value`}</title>
                  <rect x={b.x} y={b.y} width={b.w} height={Math.max(b.h, b.value > 0 ? 1 : 0)} fill="var(--attn)" />
                  {b.est > 0 && <path d={`M${cx} ${b.estY - 6} L${cx + 6} ${b.estY} L${cx} ${b.estY + 6} L${cx - 6} ${b.estY} Z`} fill="var(--bg)" stroke="var(--ink)" strokeWidth={1.5} />}
                  {b.value > 0 && <text x={cx} y={b.y - 5} textAnchor="middle" className="mn-val">{money(b.value)}</text>}
                  <text x={cx} y={ph + 16} textAnchor="middle" className="mn-tick">{s.date}</text>
                  <text x={cx} y={ph + 29} textAnchor="middle" className="mn-tick mn-wd">{s.weekday}</text>
                </g>
              );
            })}
            <line x1={0} x2={pw} y1={ph} y2={ph} stroke="var(--rule)" strokeWidth={1.5} />
          </g>
        </svg>
      )}
      <table className={asTable ? "tbl mn-table" : "tbl mn-table sr-only"}>
        <caption className="sr-only">Charged per day and ~API value, last 7 days</caption>
        <thead><tr><th scope="col">Day</th><th scope="col" className="r">Charged</th><th scope="col" className="r">~API value</th></tr></thead>
        <tbody>
          {days.map((x) => (
            <tr key={x.day}><th scope="row">{x.day}</th><td className="r code">{money(x.charged_usd)}</td><td className="r code">~{money(x.api_value_usd)}</td></tr>
          ))}
        </tbody>
      </table>
      {note && <div className="mn-note">{note}</div>}
    </section>
  );
}

function Sources({ rows }: { rows: SourceDetail[] }) {
  return (
    <section className="mn-hist" aria-label="Sources">
      <Head>Sources</Head>
      <table className="tbl mn-sources">
        <thead><tr><th scope="col">Source</th><th scope="col">What it gives</th><th scope="col">Used</th><th scope="col">Why</th></tr></thead>
        <tbody>
          {rows.map((s) => (
            <tr key={s.name}>
              <td className="code">{s.name}</td>
              <td>{s.gives ?? s.kind ?? ""}</td>
              <td><span className={s.used ? "mn-used" : "mn-unused"}>{s.used ? "Used" : "Not used"}</span></td>
              <td className="mn-why">{s.why ?? s.error ?? ""}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </section>
  );
}

export function MoneyScreen() {
  const [since, setSince] = useState<"today" | "7d">("today");
  const { data, error } = useAsync(() => api.money(since), [since]);
  const d = data as unknown as MoneyDocX | null;
  return (
    <Page>
      <PageHead label={since === "today" ? "Today" : "Last 7 days"} title="What it" accent="costs" stats={d ? [{ v: usd(d.charged.total_usd), l: "Charged" }, { v: usd(d.est.api_value_usd, true), l: "API value (estimate)" }] : []} />
      <div className="mn-page">
        {error && <ErrorLine error={error} />}
        <div role="group" aria-label="Period" className="mn-period">
          <button className={`btn sm${since === "today" ? " on" : ""}`} aria-pressed={since === "today"} onClick={() => setSince("today")}>Today</button>
          <button className={`btn sm${since === "7d" ? " on" : ""}`} aria-pressed={since === "7d"} onClick={() => setSince("7d")}>7 days</button>
          {d && <span className="lbl mn-sum">Agent, provider and billing each add up to {usd(d.charged.total_usd)}</span>}
        </div>
        {d && (
          <>
            <div className="mn-grid3">
              <Breakdown title="Charged by agent" rows={rowsOf(d, "agent")} kind="agent" />
              <Breakdown title="Charged by provider" rows={rowsOf(d, "provider")} kind="provider" />
              <Breakdown title="Charged by billing" rows={rowsOf(d, "billing")} kind="billing" />
            </div>
            {d.history && <History days={d.history.days} note={d.history.note} />}
            <div className="mn-grid2">
              <Windows d={d} />
              <Balances d={d} />
            </div>
            {d.source_details && <Sources rows={d.source_details} />}
            <div className="mn-note">~ {d.est.note ?? "estimate from the price table"}. Charged amounts come from the ledgers only.</div>
          </>
        )}
      </div>
    </Page>
  );
}
