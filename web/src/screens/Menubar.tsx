// The menu bar popover (380 x 520), served at /menubar: what needs you, what is live, and the three
// app actions. It reads the same store as the main window; Allow once / Reject are the same API calls
// as the Sessions screen. In the desktop app its buttons navigate to the shell's exact /desktop/... paths.
import { useMemo, useState } from "react";
import { api, ApiError } from "../api/client";
import type { PermOption } from "../api/types";
import markUrl from "../assets/aura-mark-on-chrome.svg";
import { Chip, Meter } from "../components/ui";
import { menubarModel, openHref, quitHref, shellKind, type MbLive, type MbRequest } from "../state/menubar";
import { StoreProvider, useStore } from "../state/store";
import { cashOf } from "../state/weekly";
import { useTheme } from "../theme";

const shell = shellKind(window as unknown as { __auraShell?: unknown });
const visit = (href: string) => window.location.assign(href);
const errText = (e: unknown) => (e instanceof ApiError || e instanceof Error ? e.message : String(e));

function Request({ r }: { r: MbRequest }) {
  const { say } = useStore();
  const [busy, setBusy] = useState(false);
  const decide = async (opt: PermOption) => {
    setBusy(true);
    try { await api.permission(r.session, r.request, opt); } catch (e) { say(errText(e)); } finally { setBusy(false); }
  };
  return (
    <li className="mb-req" data-perm={r.request} data-session={r.session}>
      <div className="mb-r1"><b>{r.agent}</b><span className="mb-ttl" title={r.title}>{r.title}</span></div>
      <div className="mb-cmd code" title={`${r.tool} ${r.target}`}><span className="mb-tool">{r.tool}</span> {r.target}</div>
      <div className="mb-act">
        {r.allowOnce && <button type="button" className="btn attn sm" disabled={busy} onClick={() => void decide("allow_once")}>Allow once</button>}
        {r.reject && <button type="button" className="btn sm" disabled={busy} onClick={() => void decide(r.reject!.option)}>{r.reject.label}</button>}
        <button type="button" className="btn quiet sm mb-open" aria-label={`Open ${r.agent}: ${r.title}`} onClick={() => visit(openHref(shell, { session: r.session }))}>Open</button>
      </div>
    </li>
  );
}

function Live({ s }: { s: MbLive }) {
  return (
    <li>
      <button type="button" className={`mb-row${s.attn ? " attn" : ""}`} onClick={() => visit(openHref(shell, { session: s.id }))} aria-label={`${s.agent}, ${s.title}, ${s.state}. Open`}>
        <span className="mb-r1"><i className={`sx-led${s.state === "Idle" ? " off" : ""}`} aria-hidden="true" /><b>{s.agent}</b><span className="mb-st">{s.state}</span></span>
        <span className="mb-ttl" title={s.title}>{s.title}</span>
        <span className="mb-r3">
          {s.ctx != null ? <><span className="lbl">CTX</span><Meter pct={s.ctx} limit label={`Context ${Math.round(s.ctx)} percent`} /><span className="mb-pc">{Math.round(s.ctx)}%</span></> : <span className="mb-model code">{s.model}</span>}
          <Chip billing={s.billing} />
        </span>
      </button>
    </li>
  );
}

function Popover() {
  const { sessions, logs, agents, money, conn, toast } = useStore();
  const [theme] = useTheme();
  const display = (a: string) => agents.find((x) => x.name === a)?.display ?? a;
  const model = useMemo(() => menubarModel(sessions, logs, display), [sessions, logs, agents]);
  const current = sessions.find((s) => s.needs_you) ?? sessions.find((s) => s.status === "streaming") ?? sessions[0] ?? null;
  const cash = cashOf(money, current?.agent);
  const quit = quitHref(shell);
  const empty = model.live.length === 0 && model.requests.length === 0;
  return (
    <div className={`app mb t-${theme}`}>
      <header className="chrome mb-head">
        <div className="brand"><img src={markUrl} alt="" /><span>aura<span className="brand-dot">·</span>ai</span></div>
        {!conn ? <div className="crumb" role="status">reconnecting…</div> : null}
        <div className="cash"><b>{cash.today}</b> today{cash.week && <> · <span title={`${cash.week.provider} plan, all models, this week`}>week <b>{Math.round(cash.week.pct)}%</b>{cash.week.stale && <em className="stale"> stale</em>}</span></>}</div>
      </header>
      <main className="mb-body" aria-label="aura-ai sessions">
        {model.requests.length > 0 && (
          <section className="mb-sec need" aria-label="Needs you">
            <h2 className="lbl attn">Needs you <b>{model.requests.length}</b></h2>
            <ul>{model.requests.map((r) => <Request key={r.key} r={r} />)}</ul>
          </section>
        )}
        {model.live.length > 0 && (
          <section className="mb-sec live" aria-label="Live">
            <h2 className="lbl">Live <b>{model.live.length}</b></h2>
            <ul>{model.live.map((s) => <Live key={s.id} s={s} />)}</ul>
          </section>
        )}
        {empty && (
          <section className="mb-empty" aria-label="Nothing running">
            <div className="h">Nothing running</div>
            <div className="sub">Start a session with any coding agent.</div>
            <button type="button" className="btn fill" onClick={() => visit(openHref(shell, { view: "start" }))}>New session</button>
          </section>
        )}
      </main>
      <footer className="mb-foot">
        <button type="button" className="btn sm" onClick={() => visit(openHref(shell))}>Open aura-ai</button>
        {/* The empty state's centre button is the one New session; the footer repeats it only with live sessions. */}
        {!empty && <button type="button" className="btn sm" onClick={() => visit(openHref(shell, { view: "start" }))}>New session</button>}
        {quit && <button type="button" className="btn quiet sm mb-quit" onClick={() => visit(quit)}>{model.quit}</button>}
      </footer>
      {toast && <div className="toast" role="status" key={toast.id}>{toast.text}</div>}
    </div>
  );
}

export default function MenubarApp() {
  return <StoreProvider><Popover /></StoreProvider>;
}
