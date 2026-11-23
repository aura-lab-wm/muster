import { useEffect, useMemo, useRef, useState } from "react";
import type { Billing } from "../api/types";
import { BrandIcon } from "../components/BrandIcon";
import { Charged } from "../components/Charged";
import { PageHead, Page } from "../components/PageHead";
import { MoneySkeleton } from "../components/Skeletons";
import { Button, Chip, ErrorLine, Skeleton } from "../components/ui";
import { agentDisplay, ago, resetDate, usd } from "../format";
import { useMoney } from "../api/queries";
import { Who } from "../components/Who";
import {
  barLayout, incompleteOf, isStale, money, rowsOf, shortDay,
  type BalanceX, type HistoryDay, type MoneyDocX, type Row, type SourceDetail, type WindowX,
} from "./moneyModel";

const BILLINGS = ["plan", "metered", "gpu", "local", "free", "unpriced"];

type QuotaTone = "ok" | "warn" | "hot";

function quotaTone(pct: number): QuotaTone {
  if (pct >= 80) return "hot";
  if (pct >= 60) return "warn";
  return "ok";
}

function resetLabel(r: string | number | null): { clock: string; countdown: string } | null {
  const t = resetDate(r);
  if (!t) return null;
  const clock = t.toLocaleString("en-US", { weekday: "short", hour: "2-digit", minute: "2-digit", hour12: false });
  const diff = t.getTime() - Date.now();
  let countdown = "resetting soon";
  if (diff > 60_000) {
    const mins = Math.floor(diff / 60_000);
    if (mins < 60) countdown = `in ${mins}m`;
    else if (mins < 48 * 60) {
      const h = Math.floor(mins / 60);
      const m = mins % 60;
      countdown = m > 0 ? `in ${h}h ${m}m` : `in ${h}h`;
    } else {
      const d = Math.floor(mins / 1440);
      const h = Math.round((mins % 1440) / 60);
      countdown = h > 0 ? `in ${d}d ${h}h` : `in ${d}d`;
    }
  }
  return { clock: `resets ${clock}`, countdown };
}

function Head({ children, right }: { children: string; right?: string }) {
  return (
    <div className="lbl mn-head">
      <span className="mn-ht">{children}</span>
      {right && <span className="r">{right}</span>}
    </div>
  );
}

/** Smooth horizontal threshold bar for plan quotas & credit meters (no 80% compaction tick: that belongs to context meters only). */
function ThresholdBar({ pct, tone, label }: { pct: number; tone: QuotaTone; label: string }) {
  const clamped = Math.max(0, Math.min(100, Number.isFinite(pct) ? pct : 0));
  return (
    <div
      className={`mn-qbar ${tone}`}
      role="progressbar"
      aria-valuenow={Math.round(clamped)}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-label={label}
    >
      <i style={{ width: `${clamped}%` }} />
    </div>
  );
}

/** Compact circular arc gauge for the Tightest Plan Window KPI hero tile. */
function QuotaGauge({ pct, tone }: { pct: number | null; tone: QuotaTone }) {
  const clamped = pct == null ? 0 : Math.max(0, Math.min(100, pct));
  const r = 19;
  const cx = 24;
  const cy = 24;
  return (
    <svg className={`mn-gauge ${tone}`} width="48" height="48" viewBox="0 0 48 48" aria-hidden="true">
      <circle cx={cx} cy={cy} r={r} className="mn-gauge-track" />
      {pct != null && (
        <circle
          cx={cx}
          cy={cy}
          r={r}
          className="mn-gauge-fill"
          pathLength={100}
          strokeDasharray={`${clamped} ${100 - clamped}`}
          transform={`rotate(-90 ${cx} ${cy})`}
        />
      )}
    </svg>
  );
}

function Breakdown({
  title,
  rows,
  kind,
  incomplete,
  totalUsd,
}: {
  incomplete: string | null;
  title: string;
  rows: Row[];
  kind: "agent" | "provider" | "billing";
  totalUsd: number;
}) {
  const max = Math.max(...rows.map((r) => r.usd), 0.0001);
  return (
    <section className="mn-col" aria-label={title}>
      <div className="mn-col-hd">
        <h3>{title}</h3>
        <span className="mn-col-cnt">{rows.length} {rows.length === 1 ? "entry" : "entries"}</span>
      </div>
      {rows.length === 0 && (
        <div className="mn-empty">
          {incomplete ? "No charges in the recorded portion of this period." : "Nothing charged in this period."}
        </div>
      )}
      <div className="mn-rows">
        {rows.map((r) => {
          const displayLabel = kind === "agent" ? agentDisplay(r.id, r.label !== r.id ? r.label : undefined) : r.label;
          const zero = r.usd <= 0;
          const share = totalUsd > 0 ? (r.usd / totalUsd) * 100 : 0;
          const shareLabel = zero ? "0%" : share < 1 ? "<1%" : `${Math.round(share)}%`;
          return (
            <div key={r.id} className={`mn-brow${zero ? " zero" : ""}`}>
              <div className="mn-brow-top">
                <span className="n">
                  {kind === "billing" && BILLINGS.includes(r.id) ? (
                    <Chip billing={r.id as Billing} />
                  ) : (
                    <span className="bi-row">
                      {kind === "agent" ? (
                        <BrandIcon kind="agent" id={r.id} name={displayLabel} size={17} />
                      ) : kind === "provider" ? (
                        <BrandIcon kind="provider" id={`${r.id} ${r.label}`} name={r.label} size={17} />
                      ) : null}
                      <span className="mn-brow-name">{displayLabel}</span>
                    </span>
                  )}
                </span>
                <span className="mn-brow-right">
                  {totalUsd > 0 && <span className="mn-share">{shareLabel}</span>}
                  <span className="v"><Charged text={usd(r.usd)} note={incomplete} /></span>
                </span>
              </div>
              <span className="bar" role="img" aria-label={`${displayLabel} ${incomplete ? "at least " : ""}${usd(r.usd)}`}>
                <i style={{ width: `${zero ? 0 : Math.max(4, (r.usd / max) * 100)}%` }} />
              </span>
              {r.note && <span className="sub code">{r.note}</span>}
            </div>
          );
        })}
      </div>
    </section>
  );
}

/** "read 17 s ago", with a neutral outlined "Stale" label when the reading is old. */
function Age({ age, stale }: { age: number | null; stale?: boolean }) {
  if (age == null) return <span>read time unknown</span>;
  const s = isStale(age, stale);
  return <>{s && <span className="mn-stale">Stale</span>}<span>read {ago(age)}</span></>;
}

function Windows({ d }: { d: MoneyDocX }) {
  const providers = [...new Set(d.plan_windows.map((w) => w.provider_label ?? w.provider))].join(" · ");
  const hasAny = d.plan_windows.length > 0 || (d.plan_windows_missing?.length ?? 0) > 0;
  return (
    <section className="mn-sec" aria-label="Plan windows">
      <Head right={providers || "Subscription quotas"}>Plan windows &amp; quotas</Head>
      {!hasAny && (
        <div className="mn-empty-box">
          <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
            <circle cx="12" cy="12" r="9" strokeDasharray="3 2.5" />
            <path d="M12 7v5l3 2" strokeLinecap="round" />
          </svg>
          <div>
            <b>No plan windows reported</b>
            <span>Subscription rate-limit windows appear here once an active plan reports usage.</span>
          </div>
        </div>
      )}
      <div className="mn-win-list">
        {d.plan_windows.map((w: WindowX, i) => {
          const label = w.label ?? w.window;
          const who = w.provider_label ?? w.provider;
          const tone = quotaTone(w.used_pct);
          const rst = resetLabel(w.resets_at);
          return (
            <div key={i} className={`mn-win ${tone}`}>
              <div className="mn-win-top">
                <div className="mn-win-id">
                  <div className="bi-row">
                    <BrandIcon kind="provider" id={`${w.provider} ${w.provider_label ?? ""}`} name={who} size={18} />
                    <b>{label}</b>
                    <span className="who">· {who}</span>
                  </div>
                  <div className="mn-win-acct">
                    {w.account ? (
                      <span data-testid="win-account">for <Who label={w.account.label} accountKey={w.account.key} /></span>
                    ) : (
                      <span>account not named</span>
                    )}
                  </div>
                </div>
                <div className={`pct ${tone}`}>{Math.round(w.used_pct)}%</div>
              </div>
              <ThresholdBar
                pct={w.used_pct}
                tone={tone}
                label={`${who} ${label} ${Math.round(w.used_pct)} percent used`}
              />
              <div className="meta">
                {rst && (
                  <span className="mn-reset-pill">
                    <b>{rst.countdown}</b> · {rst.clock}
                  </span>
                )}
                <span className="mn-age"><Age age={w.age_s} stale={w.stale} /></span>
              </div>
            </div>
          );
        })}
        {d.plan_windows_missing?.map((m) => (
          <div key={`${m.provider}:${m.label}`} className="mn-win off">
            <div className="mn-win-top">
              <div className="mn-win-id">
                <div className="bi-row">
                  <BrandIcon kind="provider" id={`${m.provider} ${m.provider_label ?? ""}`} name={m.provider_label ?? m.provider} size={18} />
                  <b>{m.label}</b>
                  <span className="who">· {m.provider_label ?? m.provider}</span>
                </div>
              </div>
              <div className="pct off">Not reported</div>
            </div>
            <div className="mn-qbar off" role="img" aria-label={`${m.label}: not reported`} />
            <div className="meta">Not reported: {m.reason}.</div>
          </div>
        ))}
      </div>
    </section>
  );
}

function Balances({ d }: { d: MoneyDocX }) {
  return (
    <section className="mn-sec" aria-label="Balances">
      <Head right="Credited vs remaining">Prepaid balances</Head>
      {d.balances.length === 0 && (
        <div className="mn-empty-box">
          <svg width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
            <rect x="3" y="6" width="18" height="12" rx="2" />
            <path d="M3 10h18" />
          </svg>
          <div>
            <b>No provider balances</b>
            <span>{d.balances_note ?? "No prepaid credit balances are tracked right now."}</span>
          </div>
        </div>
      )}
      <div className="mn-win-list">
        {d.balances.map((b: BalanceX) => {
          const left = b.cap_usd ? Math.max(0, Math.min(100, (b.usd / b.cap_usd) * 100)) : null;
          const name = b.label ?? b.provider;
          const low = !!b.error || (left != null && left <= 15);
          const tone: QuotaTone = low ? "hot" : left != null && left <= 35 ? "warn" : "ok";
          return (
            <div key={b.provider} className={`mn-win ${tone}`}>
              <div className="mn-win-top">
                <div className="bi-row">
                  <BrandIcon kind="provider" id={`${b.provider} ${b.label ?? ""}`} name={name} size={18} />
                  <b>{name}</b>
                </div>
                <div className={`pct ${low ? "hot" : ""}`}>{usd(b.usd)}</div>
              </div>
              {left != null && (
                <ThresholdBar
                  pct={left}
                  tone={tone}
                  label={`${name}, ${Math.round(left)} percent of credit left`}
                />
              )}
              <div className="meta">
                {b.cap_usd != null ? <span>of {usd(b.cap_usd)} credited</span> : <span>prepaid credit</span>}
                <span className="mn-age">· <Age age={b.age_s} stale={b.stale} /></span>
                {b.error && <span className="mn-err">· last read failed: {b.error}</span>}
              </div>
            </div>
          );
        })}
      </div>
    </section>
  );
}

const H = 236, MIN_W = 640, PAD = { l: 76, r: 26, t: 24, b: 48 };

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
  const span = days.length
    ? `${shortDay(days[0].day).weekday} ${shortDay(days[0].day).date} to ${shortDay(days[days.length - 1].day).weekday} ${shortDay(days[days.length - 1].day).date}`
    : "";
  return (
    <section className="mn-sec" aria-label="Last 7 days">
      <Head right={`${span ? `${span} · ` : ""}${partly ? "at least " : ""}${money(total)} charged in 7 days`}>Last 7 days</Head>
      <div className="mn-chartwrap">
        {!asTable && (
          <div className="mn-scroll" ref={box}>
            <svg
              className="mn-chart"
              width={W}
              height={H}
              viewBox={`0 0 ${W} ${H}`}
              role="img"
              aria-label={`Charged per day for the last 7 days, ${partly ? "at least " : ""}${money(total)} in total; the table has the values`}
            >
              <g transform={`translate(${PAD.l} ${PAD.t})`}>
                {ticks.map((t) => {
                  const y = ph - (t / max) * ph;
                  return (
                    <g key={t}>
                      <line
                        x1={0}
                        x2={pw}
                        y1={y}
                        y2={y}
                        stroke={t === 0 ? "var(--line-2)" : "var(--line)"}
                        strokeDasharray={t === 0 ? undefined : "3 3"}
                        strokeWidth={1}
                      />
                      <text x={-12} y={y + 4} textAnchor="end" className="mn-tick">{money(t)}</text>
                    </g>
                  );
                })}
                {bars.map((b, idx) => {
                  const s = shortDay(b.day);
                  const inc = days.find((x) => x.day === b.day)?.incomplete === true;
                  const cx = b.x + b.w / 2;
                  const top = Math.max(b.h, 3);
                  const isLatest = idx === bars.length - 1;
                  return (
                    <g key={b.day}>
                      <title>{`${s.weekday} ${s.date}: ${inc ? "at least " : ""}${money(b.value)} charged${inc ? " (incomplete: the meter's ledger does not cover the whole day)" : ""}, ~${money(b.est)} API value`}</title>
                      <rect
                        x={b.x}
                        y={ph - top}
                        width={b.w}
                        height={top}
                        rx={3}
                        fill={b.value <= 0 ? "var(--seg-off)" : isLatest ? "var(--accent)" : "var(--ink-3)"}
                      />
                      {b.est > 0 && (
                        <path
                          d={`M${b.x - 8} ${b.estY} H${b.x + b.w + 8}`}
                          stroke="var(--cache)"
                          strokeWidth={2}
                          strokeDasharray="4 3"
                        />
                      )}
                      {b.value > 0 && (
                        <text x={cx} y={b.y - 7} textAnchor="middle" className="mn-val">
                          {inc ? "≥ " : ""}{money(b.value)}
                        </text>
                      )}
                      <text x={cx} y={ph + 20} textAnchor="middle" className={`mn-day${isLatest ? " today" : ""}`}>
                        {s.weekday} {s.date.split(" ")[1]}
                      </text>
                      <text x={cx} y={ph + 36} textAnchor="middle" className="mn-sub">
                        {inc ? `≥ ${money(b.value)}` : money(b.value)}
                      </text>
                    </g>
                  );
                })}
              </g>
            </svg>
          </div>
        )}
        <div className="mn-legend">
          <span><i className="mn-sw mn-sw-past" />Charged (ledger)</span>
          <span><i className="mn-sw mn-sw-today" />Today</span>
          <span>
            <svg className="mn-sw-line" viewBox="0 0 18 10" aria-hidden="true">
              <path d="M0 5 H18" stroke="var(--cache)" strokeWidth={2} strokeDasharray="4 3" fill="none" />
            </svg>
            ~API value (estimate, not billed)
          </span>
          <Button size="sm" aria-pressed={asTable} onClick={() => setAsTable(!asTable)}>
            {asTable ? "Show chart" : "Show table"}
          </Button>
        </div>
        <div className="mn-scroll">
          <table className={asTable ? "mn-tbl" : "mn-tbl sr-only"}>
            <caption className="sr-only">Charged per day and ~API value, last 7 days</caption>
            <thead><tr><th scope="col">Day</th><th scope="col" className="r">Charged</th><th scope="col" className="r">~API value</th></tr></thead>
            <tbody>
              {days.map((x) => (
                <tr key={x.day}>
                  <th scope="row">{x.day}{x.incomplete && <> <span className="mn-stale">Incomplete</span></>}</th>
                  <td className="r">{x.incomplete ? "at least " : ""}{money(x.charged_usd)}</td>
                  <td className="r">~{money(x.api_value_usd)}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
      {note && <div className="mn-note mn-note-in">{note}</div>}
    </section>
  );
}

function Sources({ rows }: { rows: SourceDetail[] }) {
  return (
    <section className="mn-sec" aria-label="Sources">
      <Head right="Where every number comes from">Sources &amp; provenance</Head>
      <div className="mn-scroll">
        <table className="mn-tbl" style={{ minWidth: 720 }}>
          <thead><tr><th scope="col">Source</th><th scope="col">What it gives</th><th scope="col">Used</th><th scope="col">Why</th></tr></thead>
          <tbody>
            {rows.map((s) => (
              <tr key={s.name}>
                <td><span className="code">{s.name}</span></td>
                <td>{s.gives ?? s.kind ?? ""}</td>
                <td>
                  <span className={`mn-used ${s.used ? "on" : "off"}`}>
                    <span className={`mn-led ${s.used ? "on" : "off"}`} aria-hidden="true" />
                    {s.used ? "Used" : "Not used"}
                  </span>
                </td>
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
  // "today" is the same answer the top bar holds, so the first visit paints at once; "7d" fuels the 7-day KPI tile
  const todayQ = useMoney("today");
  const weekQ = useMoney("7d");
  const activeQ = since === "today" ? todayQ : weekQ;
  const d = activeQ.data as unknown as MoneyDocX | null;
  const todayD = (todayQ.data as unknown as MoneyDocX | null) ?? (since === "today" ? d : null);
  const weekD = (weekQ.data as unknown as MoneyDocX | null) ?? (since === "7d" ? d : null);
  const { error, refreshing } = activeQ;
  const period = since === "today" ? "today" : "last 7 days";
  const incomplete = d ? incompleteOf(d) : null;
  const todayIncomplete = todayD ? incompleteOf(todayD) : null;
  const weekIncomplete = weekD ? incompleteOf(weekD) : null;

  const topWin = useMemo(
    () => d?.plan_windows.reduce<WindowX | null>((best, w) => (!best || w.used_pct > best.used_pct ? w : best), null) ?? null,
    [d],
  );
  const topTone: QuotaTone = topWin ? quotaTone(topWin.used_pct) : "ok";
  const topWinStale = !!topWin && isStale(topWin.age_s, topWin.stale);
  const topReset = topWin ? resetLabel(topWin.resets_at) : null;

  const totalCredit = d ? d.balances.reduce((s, b) => s + b.usd, 0) : 0;
  const staleCredit = d ? d.balances.filter((b) => !!b.error || isStale(b.age_s, b.stale)).length : 0;
  const activePlans = useMemo(() => {
    if (!d) return 0;
    const keys = new Set(d.plan_windows.map((w) => `${w.provider}::${w.account?.key ?? ""}`));
    return keys.size;
  }, [d]);

  const weekMeteredUsd = useMemo(() => {
    if (weekD) {
      const m = rowsOf(weekD, "billing").find((r) => r.id === "metered")?.usd;
      return m ?? weekD.charged.by_billing?.metered ?? weekD.charged.total_usd;
    }
    if (d?.history?.days?.length) {
      return d.history.days.reduce((sum, day) => sum + (day.by_billing?.metered ?? day.charged_usd), 0);
    }
    return null;
  }, [weekD, d]);

  const weekTotalUsd = weekD ? weekD.charged.total_usd : d?.history?.days?.reduce((sum, day) => sum + day.charged_usd, 0) ?? null;

  const periodSwitcher = (
    <div className="mn-head-ctrl">
      <div role="group" aria-label="Period" className="mn-seg">
        <button type="button" className={since === "today" ? "on" : undefined} aria-pressed={since === "today"} onClick={() => setSince("today")}>Today</button>
        <button type="button" className={since === "7d" ? "on" : undefined} aria-pressed={since === "7d"} onClick={() => setSince("7d")}>7 days</button>
      </div>
    </div>
  );

  return (
    <Page refreshing={refreshing}>
      <PageHead
        className="ph-money"
        label="Financial & Quota Studio · ledgers, plan windows and balances"
        title="What it"
        accent="costs"
        aside={periodSwitcher}
        under={
          <div className="mn-toolbar">
            <div className="mn-sum-slot">
              {d && (
                <span className="mn-sum">
                  {d.charged.reconciled === false ? "Ledgers broken down by agent, provider and billing" : <>Agent, provider and billing each sum to <b>{usd(d.charged.total_usd)}</b> {period}</>}
                </span>
              )}
              {incomplete && (
                <span className="mn-inc" role="note" data-testid="mn-incomplete-note">
                  {" "}· <span className="mn-stale" data-testid="mn-incomplete">Incomplete</span> {incomplete}
                </span>
              )}
            </div>
          </div>
        }
      />
      <div className="mn-page">
        {error && <ErrorLine error={error} />}
        {!d && !error && <MoneySkeleton />}
        {d && (
          <>
            <section className="mn-hero" aria-label="Spend and quota overview">
              <div className={`mn-kpi${since === "today" ? " active" : ""}`}>
                <div className="mn-kpi-top">
                  <span className="lbl">Today&apos;s spend</span>
                  {todayIncomplete && <span className="mn-stale">Incomplete</span>}
                </div>
                <div className="mn-kpi-val">
                  {todayD ? <Charged text={usd(todayD.charged.total_usd)} note={todayIncomplete} /> : <Skeleton w={92} h={34} />}
                </div>
                <div className="mn-kpi-sub">
                  {todayD ? `${usd(todayD.est.api_value_usd, true)} est. API value` : "Reading today’s ledger"}
                </div>
              </div>

              <div className={`mn-kpi${since === "7d" ? " active" : ""}`}>
                <div className="mn-kpi-top">
                  <span className="lbl">7-day metered</span>
                  {weekIncomplete && <span className="mn-stale">Incomplete</span>}
                </div>
                <div className="mn-kpi-val">
                  {weekMeteredUsd != null ? <Charged text={usd(weekMeteredUsd)} note={weekIncomplete} /> : <Skeleton w={92} h={34} />}
                </div>
                <div className="mn-kpi-sub">
                  {weekTotalUsd != null && weekTotalUsd !== weekMeteredUsd
                    ? `${usd(weekTotalUsd)} total charged across 7 days`
                    : weekD
                      ? `${usd(weekD.est.api_value_usd, true)} est. API value · 7d`
                      : "Last 7 days ledger"}
                </div>
              </div>

              <div className={`mn-kpi mn-kpi-gauge ${topTone}`}>
                <div className="mn-kpi-top">
                  <span className="lbl">Tightest plan window</span>
                  {topWinStale && <span className="mn-stale">Stale</span>}
                </div>
                <div className="mn-kpi-gauge-row">
                  <div className="mn-kpi-val">
                    {topWin ? `${Math.round(topWin.used_pct)}%` : "–"}
                  </div>
                  <QuotaGauge pct={topWin ? topWin.used_pct : null} tone={topTone} />
                </div>
                <div className="mn-kpi-sub">
                  {topWin
                    ? `${topWin.provider_label ?? topWin.provider} · ${topWin.label ?? topWin.window}${topReset ? ` · ${topReset.countdown}` : ""}`
                    : "No active plan window"}
                </div>
              </div>

              <div className="mn-kpi">
                <div className="mn-kpi-top">
                  <span className="lbl">Active plans</span>
                  {staleCredit > 0 && <span className="mn-stale">{staleCredit} stale</span>}
                </div>
                <div className="mn-kpi-val">
                  {activePlans}
                  <span className="mn-kpi-unit">{activePlans === 1 ? "plan" : "plans"}</span>
                </div>
                <div className="mn-kpi-sub">
                  {d.balances.length > 0
                    ? `${usd(totalCredit)} credit across ${d.balances.length} ${d.balances.length === 1 ? "provider" : "providers"}`
                    : `${d.plan_windows.length} ${d.plan_windows.length === 1 ? "quota window" : "quota windows"} tracked`}
                </div>
              </div>
            </section>

            <div className="mn-two">
              <div className="mn-stack">
                <Windows d={d} />
                <Balances d={d} />
              </div>
              <section className="mn-sec mn-ledger" aria-label={`Breakdown · charged ${period}`}>
                <Head right={`Real money from ledgers · ${period}`}>{`Metered spend ledger · ${period}`}</Head>
                <div className="mn-ledger-cols">
                  <Breakdown incomplete={incomplete} title="Charged by provider" rows={rowsOf(d, "provider")} kind="provider" totalUsd={d.charged.total_usd} />
                  <Breakdown incomplete={incomplete} title="Charged by agent" rows={rowsOf(d, "agent")} kind="agent" totalUsd={d.charged.total_usd} />
                  <Breakdown incomplete={incomplete} title="Charged by billing" rows={rowsOf(d, "billing")} kind="billing" totalUsd={d.charged.total_usd} />
                </div>
              </section>
            </div>

            {d.history && <History days={d.history.days} note={d.history.note} />}
            {d.source_details && <Sources rows={d.source_details} />}
            <div className="mn-note">~ {d.est.note ?? "estimate from the price table"}. Charged amounts come from the ledgers only.</div>
          </>
        )}
      </div>
    </Page>
  );
}
