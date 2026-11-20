import { useEffect, useRef, useState } from "react";
import type { Billing } from "../api/types";
import { BrandIcon } from "../components/BrandIcon";
import { Charged } from "../components/Charged";
import { PageHead, Page } from "../components/PageHead";
import { SectionsSkeleton } from "../components/Skeletons";
import { Button, Chip, ErrorLine, Meter, Skeleton } from "../components/ui";
import { agentDisplay, ago, resetDate, usd } from "../format";
import { useMoney } from "../api/queries";
import { Who } from "../components/Who";
import {
  barLayout, incompleteOf, isStale, money, rowsOf, shortDay,
  type BalanceX, type HistoryDay, type MoneyDocX, type Row, type SourceDetail, type WindowX,
} from "./moneyModel";

const BILLINGS = ["plan", "metered", "gpu", "local", "free", "unpriced"];

function Head({ children, right }: { children: string; right?: string }) {
  return (
    <div className="lbl mn-head"><span className="mn-ht">{children}</span>{right && <span className="r">{right}</span>}</div>
  );
}

function Breakdown({ title, rows, kind, incomplete }: { incomplete: string | null; title: string; rows: Row[]; kind: "agent" | "provider" | "billing" }) {
  const max = Math.max(...rows.map((r) => r.usd), 0.0001);
  return (
    <section className="mn-col" aria-label={title}>
      <h3 className="lbl">{title}</h3>
      {rows.length === 0 && <div className="mn-empty">{incomplete ? "No charges in the recorded portion of this period." : "Nothing charged in this period."}</div>}
      {rows.map((r) => {
        const displayLabel = kind === "agent" ? agentDisplay(r.id, r.label !== r.id ? r.label : undefined) : r.label;
        const zero = r.usd <= 0;
        return (
          <div key={r.id} className={`mn-brow${zero ? " zero" : ""}`}>
            <span className="n">
              {kind === "billing" && BILLINGS.includes(r.id) ? (
                <Chip billing={r.id as Billing} />
              ) : (
                <span className="bi-row">
                  {kind === "agent" ? <BrandIcon kind="agent" id={r.id} name={displayLabel} size={18} /> : kind === "provider" ? <BrandIcon kind="provider" id={`${r.id} ${r.label}`} name={r.label} size={18} /> : null}
                  {displayLabel}
                </span>
              )}
            </span>
            <span className="v"><Charged text={usd(r.usd)} note={incomplete} /></span>
            <span className="bar" role="img" aria-label={`${displayLabel} ${incomplete ? "at least " : ""}${usd(r.usd)}`}>
              <i style={{ width: `${zero ? 0 : Math.max(4, (r.usd / max) * 100)}%` }} />
            </span>
            {r.note && <span className="sub code">{r.note}</span>}
          </div>
        );
      })}
    </section>
  );
}

const resets = (r: string | number | null) => {
  const t = resetDate(r);
  return t ? `resets ${t.toLocaleString("en-US", { weekday: "short", hour: "2-digit", minute: "2-digit", hour12: false })}` : "";
};

/** "read 17 s ago", with a neutral outlined "stale" label when the reading is old. */
function Age({ age, stale }: { age: number | null; stale?: boolean }) {
  if (age == null) return <span>read time unknown</span>;
  const s = isStale(age, stale);
  return <>{s && <span className="mn-stale">Stale</span>}<span>read {ago(age)}</span></>;
}

function Windows({ d }: { d: MoneyDocX }) {
  const providers = [...new Set(d.plan_windows.map((w) => w.provider_label ?? w.provider))].join(", ");
  return (
    <section className="mn-sec" aria-label="Plan windows">
      <Head right={providers || "share of the plan used"}>Plan windows</Head>
      {d.plan_windows.length === 0 && <div className="mn-empty">No source reports a plan window right now.</div>}
      {d.plan_windows.map((w: WindowX, i) => {
        const label = w.label ?? w.window;
        const who = w.provider_label ?? w.provider;
        const hot = w.used_pct >= 80;
        return (
          <div key={i} className={`mn-win${hot ? " hot" : ""}`}>
            <div className="bi-row">
              <BrandIcon kind="provider" id={`${w.provider} ${w.provider_label ?? ""}`} name={who} size={18} />
              <b>{label}</b>&nbsp;
              <span className="who">
                · {who}
                {w.account ? <> · <span data-testid="win-account">for <Who label={w.account.label} accountKey={w.account.key} /></span></> : <> · account not named</>}
              </span>
            </div>
            <div className="pct">{Math.round(w.used_pct)}%</div>
            <Meter pct={w.used_pct} label={`${who} ${label} ${Math.round(w.used_pct)} percent used`} />
            <div className="meta">{resets(w.resets_at) && <span>{resets(w.resets_at)} ·</span>}<Age age={w.age_s} stale={w.stale} /></div>
          </div>
        );
      })}
      {d.plan_windows_missing?.map((m) => (
        <div key={`${m.provider}:${m.label}`} className="mn-win off">
          <div className="bi-row"><BrandIcon kind="provider" id={`${m.provider} ${m.provider_label ?? ""}`} name={m.provider_label ?? m.provider} size={18} /><b>{m.label}</b>&nbsp;<span className="who">· {m.provider_label ?? m.provider}</span></div>
          <div className="pct off">Not reported</div>
          <Meter pct={0} label={`${m.label}: not reported`} />
          <div className="meta">Not reported: {m.reason}.</div>
        </div>
      ))}
    </section>
  );
}

function Balances({ d }: { d: MoneyDocX }) {
  return (
    <section className="mn-sec" aria-label="Balances">
      <Head right="Credited vs left">Balances</Head>
      {d.balances.length === 0 && <div className="mn-empty">{d.balances_note ?? "No provider balance is available."}</div>}
      {d.balances.map((b: BalanceX) => {
        const left = b.cap_usd ? Math.max(0, Math.min(100, (b.usd / b.cap_usd) * 100)) : null;
        const name = b.label ?? b.provider;
        const hot = !!b.error || (left != null && left <= 15);
        return (
          <div key={b.provider} className={`mn-win${hot ? " hot" : ""}`}>
            <div className="bi-row"><BrandIcon kind="provider" id={`${b.provider} ${b.label ?? ""}`} name={name} size={18} /><b>{name}</b></div>
            <div className="pct">{usd(b.usd)}</div>
            {left != null && <Meter pct={left} label={`${name}, ${Math.round(left)} percent of credit left`} />}
            <div className="meta">
              {b.cap_usd != null ? <span>of {usd(b.cap_usd)} credited ·</span> : <span>prepaid balance ·</span>}
              <Age age={b.age_s} stale={b.stale} />
              {b.error && <span className="mn-err">· last read failed: {b.error}</span>}
            </div>
          </div>
        );
      })}
    </section>
  );
}

const H = 236, MIN_W = 640, PAD = { l: 76, r: 26, t: 20, b: 48 };

function History({ days, note }: { days: HistoryDay[]; note?: string }) {
  const [asTable, setAsTable] = useState(false);
  // the chart is drawn at its real pixel width, so its text is real CSS pixels and never shrinks with the window
  const box = useRef<HTMLDivElement>(null);
  const [W, setW] = useState(1200);
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const fit = () => setW(Math.max(MIN_W, Math.floor(el.clientWidth)));
    fit();
    if (typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(fit);
    ro.observe(el);
    return () => ro.disconnect();
  }, [asTable]);
  const pw = W - PAD.l - PAD.r, ph = H - PAD.t - PAD.b;
  const { bars, max } = barLayout(days, pw, ph);
  const ticks = [0, 0.5, 1].map((f) => f * max);
  const total = days.reduce((a, d) => a + d.charged_usd, 0);
  const partly = days.some((d) => d.incomplete);
  const span = days.length ? `${shortDay(days[0].day).weekday} ${shortDay(days[0].day).date} to ${shortDay(days[days.length - 1].day).weekday} ${shortDay(days[days.length - 1].day).date}` : "";
  return (
    <section className="mn-sec" aria-label="Last 7 days">
      <Head right={`${span ? `${span} · ` : ""}${partly ? "at least " : ""}${money(total)} charged in 7 days`}>Last 7 days</Head>
      <div className="mn-chartwrap">
        {!asTable && (
          <div className="mn-scroll" ref={box}>
            <svg className="mn-chart" width={W} height={H} viewBox={`0 0 ${W} ${H}`} role="img" aria-label={`Charged per day for the last 7 days, ${partly ? "at least " : ""}${money(total)} in total; the table has the values`}>
              <g transform={`translate(${PAD.l} ${PAD.t})`}>
                {ticks.map((t) => {
                  const y = ph - (t / max) * ph;
                  return (
                    <g key={t}>
                      <line x1={0} x2={pw} y1={y} y2={y} stroke="var(--hair-2)" strokeWidth={1} />
                      <text x={-12} y={y + 4} textAnchor="end" className="mn-tick">{money(t)}</text>
                    </g>
                  );
                })}
                {bars.map((b) => {
                  const s = shortDay(b.day);
                  const inc = days.find((x) => x.day === b.day)?.incomplete === true;
                  const cx = b.x + b.w / 2;
                  const top = Math.max(b.h, 2);
                  return (
                    <g key={b.day}>
                      <title>{`${s.weekday} ${s.date}: ${inc ? "at least " : ""}${money(b.value)} charged${inc ? " (incomplete: the meter's ledger does not cover the whole day)" : ""}, ~${money(b.est)} API value`}</title>
                      <rect x={b.x} y={ph - top} width={b.w} height={top} rx={1} fill={b.value <= 0 ? "var(--seg-off)" : b.day === days[days.length - 1].day ? "var(--accent)" : "var(--ink-4)"} />
                      {b.est > 0 && <path d={`M${b.x - 8} ${b.estY} H${b.x + b.w + 8}`} stroke="var(--ink-3)" strokeWidth={1.5} strokeDasharray="4 3" />}
                      {b.value > 0 && <text x={cx} y={b.y - 6} textAnchor="middle" className="mn-val">{inc ? "≥ " : ""}{money(b.value)}</text>}
                      <text x={cx} y={ph + 19} textAnchor="middle" className="mn-day">{s.weekday} {s.date.split(" ")[1]}</text>
                      <text x={cx} y={ph + 35} textAnchor="middle" className="mn-sub">{inc ? `≥ ${money(b.value)}` : money(b.value)}</text>
                    </g>
                  );
                })}
              </g>
            </svg>
          </div>
        )}
        <div className="mn-legend">
          <span><i className="mn-sw" style={{ background: "var(--ink-4)" }} />Charged (ledger)</span>
          <span><i className="mn-sw" style={{ background: "var(--accent)" }} />Today</span>
          <span><svg className="mn-sw-line" viewBox="0 0 18 10" aria-hidden="true"><path d="M0 5 H18" stroke="var(--ink-3)" strokeWidth={1.5} strokeDasharray="4 3" fill="none" /></svg>~API value (estimate, not billed)</span>
          <Button size="sm" aria-pressed={asTable} onClick={() => setAsTable(!asTable)}>{asTable ? "Show chart" : "Show table"}</Button>
        </div>
        <div className="mn-scroll">
          <table className={asTable ? "mn-tbl" : "mn-tbl sr-only"}>
            <caption className="sr-only">Charged per day and ~API value, last 7 days</caption>
            <thead><tr><th scope="col">Day</th><th scope="col" className="r">Charged</th><th scope="col" className="r">~API value</th></tr></thead>
            <tbody>
              {days.map((x) => (
                <tr key={x.day}><th scope="row">{x.day}{x.incomplete && <> <span className="mn-stale">Incomplete</span></>}</th><td className="r">{x.incomplete ? "at least " : ""}{money(x.charged_usd)}</td><td className="r">~{money(x.api_value_usd)}</td></tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
      {note && <div className="mn-note">{note}</div>}
    </section>
  );
}

function Sources({ rows }: { rows: SourceDetail[] }) {
  return (
    <section className="mn-sec" aria-label="Sources">
      <Head right="Where every number comes from">Sources</Head>
      <div className="mn-scroll">
        <table className="mn-tbl" style={{ minWidth: 720 }}>
          <thead><tr><th scope="col">Source</th><th scope="col">What it gives</th><th scope="col">Used</th><th scope="col">Why</th></tr></thead>
          <tbody>
            {rows.map((s) => (
              <tr key={s.name}>
                <td><span className="code">{s.name}</span></td>
                <td>{s.gives ?? s.kind ?? ""}</td>
                <td><span className="mn-used"><span className={`mn-led ${s.used ? "on" : "off"}`} aria-hidden="true" />{s.used ? "Used" : "Not used"}</span></td>
                <td className="mn-why">{s.why ?? s.error ?? ""}</td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

export function MoneyScreen() {
  const [since, setSince] = useState<"today" | "7d">("today");
  // "today" is the same answer the top bar holds, so the first visit paints at once
  const { data, error, refreshing } = useMoney(since);
  const d = data as unknown as MoneyDocX | null;
  const period = since === "today" ? "today" : "last 7 days";
  const incomplete = d ? incompleteOf(d) : null;
  const topWin = d?.plan_windows.reduce<WindowX | null>((best, w) => (!best || w.used_pct > best.used_pct ? w : best), null) ?? null;
  const totalCredit = d ? d.balances.reduce((s, b) => s + b.usd, 0) : 0;
  // the two summaries carry the freshness of what they summarize: an old or failed read is said, never hidden
  const topWinStale = !!topWin && isStale(topWin.age_s, topWin.stale);
  const staleCredit = d ? d.balances.filter((b) => !!b.error || isStale(b.age_s, b.stale)).length : 0;

  const statsAside = (
    <div className="ph-stats">
      <div className="ph-stat ph-stat-chg">
        {d ? <b><Charged text={usd(d.charged.total_usd)} note={incomplete} /></b> : <Skeleton w={88} h={28} />}
        <span className="lbl">
          {incomplete ? <>Charged · <span className="mn-stale" data-testid="mn-incomplete">Incomplete</span></> : since === "today" ? "Charged today" : "Charged in 7 days"}
        </span>
      </div>
      <div className="ph-stat">
        {d ? <b className="muted">{usd(d.est.api_value_usd, true)}</b> : <Skeleton w={88} h={28} />}
        <span className="lbl">API value (estimate)</span>
      </div>
      <div className={`ph-stat${topWin && topWin.used_pct >= 80 ? " attn" : ""}`}>
        {d ? <b>{topWin ? `${Math.round(topWin.used_pct)}%` : "–"}</b> : <Skeleton w={64} h={28} />}
        <span className="lbl">{topWin ? <>{`${topWin.provider_label ?? topWin.provider} ${topWin.label ?? topWin.window} used`}{topWinStale && <> · <span className="mn-stale">Stale</span></>}</> : "Peak plan window"}</span>
      </div>
      <div className="ph-stat">
        {d ? <b>{d.balances.length ? usd(totalCredit) : "–"}</b> : <Skeleton w={88} h={28} />}
        <span className="lbl">{d && d.balances.length ? <>{`Credit · ${d.balances.length} ${d.balances.length === 1 ? "provider" : "providers"}`}{staleCredit > 0 && <> · <span className="mn-stale">{staleCredit === d.balances.length ? "Stale" : `${staleCredit} stale`}</span></>}</> : "Provider credit"}</span>
      </div>
    </div>
  );

  return (
    <Page refreshing={refreshing}>
      <PageHead
        className="ph-money"
        label="Spend & limits · ledgers, plans and balances"
        title="What it"
        accent="costs"
        aside={statsAside}
        under={
          <div className="mn-toolbar">
            <div role="group" aria-label="Period" className="mn-seg">
              <button type="button" className={since === "today" ? "on" : undefined} aria-pressed={since === "today"} onClick={() => setSince("today")}>Today</button>
              <button type="button" className={since === "7d" ? "on" : undefined} aria-pressed={since === "7d"} onClick={() => setSince("7d")}>7 days</button>
            </div>
            <div className="mn-sum-slot">
              {d && <span className="mn-sum">Agent, provider and billing each add up to <b>{usd(d.charged.total_usd)}</b></span>}
              {incomplete && <span className="mn-inc" role="note" data-testid="mn-incomplete-note"> · {incomplete}</span>}
            </div>
          </div>
        }
      />
      <div className="mn-page">
        {error && <ErrorLine error={error} />}
        {!d && !error && <SectionsSkeleton label="Loading what it costs" sections={2} rows={3} rowH={48} />}
        {d && (
          <>
            <section className="mn-sec">
              <Head right="Real money from ledgers">{`Breakdown · charged ${period}`}</Head>
              <div className="mn-three">
                <Breakdown incomplete={incomplete} title="Charged by agent" rows={rowsOf(d, "agent")} kind="agent" />
                <Breakdown incomplete={incomplete} title="Charged by provider" rows={rowsOf(d, "provider")} kind="provider" />
                <Breakdown incomplete={incomplete} title="Charged by billing" rows={rowsOf(d, "billing")} kind="billing" />
              </div>
            </section>
            {d.history && <History days={d.history.days} note={d.history.note} />}
            <div className="mn-two">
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
