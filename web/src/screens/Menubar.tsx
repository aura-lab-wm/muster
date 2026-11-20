// The menu bar popover (380 x 520), served at /menubar: what needs you, what is live, and the three
// app actions. It reads the same store as the main window; Allow once / Reject are the same API calls
// as the Sessions screen. In the desktop app its buttons navigate to the shell's exact /desktop/... paths.
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../api/client";
import type { PermOption } from "../api/types";
import markUrl from "../assets/aura-mark-on-chrome.svg";
import { BrandIcon } from "../components/BrandIcon";
import { ToastStack } from "../components/Toasts";
import { Chip, Meter } from "../components/ui";
import { Charged } from "../components/Charged";
import { displayOf } from "../format";
import { answerRequest, answeringSessions, pendingWord, requestKey, useHiddenRequests } from "../state/answered";
import { inboxOf, type Req } from "../state/inbox";
import { usePending } from "../state/pending";
import { menubarModel, openHref, quitHref, shellKind, type MbLive, type MbRequest } from "../state/menubar";
import { StoreProvider, useStore, useStoreSel } from "../state/store";
import { cashOf } from "../state/weekly";
import { sessionAccount } from "../state/accounts";
import { useTheme } from "../theme";

const shell = shellKind(window as unknown as { __auraShell?: unknown });
const visit = (href: string) => window.location.assign(href);

/** How long a pressed popover button shows its pending label (the desktop shell hides the popover on its own). */
const VISIT_MS = 1500;
type Go = { going: string | null; go: (key: string, href: string) => void };

/** One navigation at a time: the pressed button says what it is doing, and a second press does nothing. */
function useGo(): Go {
  const [going, setGoing] = useState<string | null>(null);
  const lock = useRef(false);
  const timer = useRef<number>();
  useEffect(() => () => window.clearTimeout(timer.current), []);
  const go = useCallback((key: string, href: string) => {
    if (lock.current) return;
    lock.current = true;
    setGoing(key);
    visit(href);
    timer.current = window.setTimeout(() => { lock.current = false; setGoing(null); }, VISIT_MS);
  }, []);
  return { going, go };
}

function Request({ r, nav }: { r: MbRequest; nav: Go }) {
  const { say } = useStore();
  const pending = usePending();
  // The request leaves the list as soon as a button is pressed, and comes back with an error toast if the answer fails.
  const decide = (opt: PermOption) => void pending.run(`${r.request}`, () => answerRequest(api.permission, r.session, r.request, r.t, opt, say));
  const busy = pending.busy();
  const word = (opt: PermOption, text: string) => (busy ? pendingWord(opt) : text);
  return (
    <li className="mb-req" data-perm={r.request} data-session={r.session}>
      <div className="mb-r1">
        <BrandIcon kind="agent" id={r.agentId} name={r.agent} size={16} />
        <b>{r.agent}</b>
        <span className="mb-ttl" title={r.title}>{r.title}</span>
      </div>
      <div className="mb-cmd code" title={`${r.tool} ${r.target}`}>
        <span className="mb-tool">{r.tool}</span> {r.target}
      </div>
      <div className="mb-act">
        {r.allowOnce && (
          <button type="button" className="btn attn sm mb-allow" disabled={busy} aria-busy={busy || undefined} onClick={() => decide("allow_once")}>
            {word("allow_once", "Allow once")}
          </button>
        )}
        {r.reject && (
          <button type="button" className="btn sm mb-rej" disabled={busy} aria-busy={busy || undefined} onClick={() => decide(r.reject!.option)}>
            {word(r.reject.option, r.reject.label)}
          </button>
        )}
        <button
          type="button"
          className="btn quiet sm mb-open"
          disabled={nav.going !== null}
          aria-label={`Open ${r.agent}: ${r.title}`}
          onClick={() => nav.go(`open:${r.request}`, openHref(shell, { session: r.session }))}
        >
          {nav.going === `open:${r.request}` ? "Opening…" : "Open"}
        </button>
      </div>
    </li>
  );
}

function Live({ s, nav, answering }: { s: MbLive; nav: Go; answering: boolean }) {
  const attn = s.attn && !answering;
  const streaming = !attn && !answering && s.state !== "Idle";
  const hotCtx = s.ctx != null && s.ctx >= 80;
  const stateLabel = answering ? "Answering…" : s.state;
  const noPrompt = s.title.startsWith("No prompt recorded");
  return (
    <li>
      <button
        type="button"
        className={`mb-row${attn ? " attn" : streaming ? " stream" : ""}${hotCtx ? " hot" : ""}`}
        aria-busy={nav.going === `live:${s.id}` || undefined}
        disabled={nav.going !== null}
        onClick={() => nav.go(`live:${s.id}`, openHref(shell, { session: s.id }))}
        aria-label={`${s.agent}, ${s.title}, ${stateLabel}. Open`}
      >
        <span className="mb-r1">
          <i className={`sx-led${s.state === "Idle" || answering ? " off" : ""}`} aria-hidden="true" />
          <BrandIcon kind="agent" id={s.agentId} name={s.agent} size={16} />
          <b>{s.agent}</b>
          <span className="mb-inline-model code" title={s.model}>{s.model}</span>
          <span className="mb-st">{stateLabel}</span>
        </span>
        <span className={`mb-ttl${noPrompt ? " muted" : ""}`} title={s.title}>{s.title}</span>
        <span className="mb-r3">
          {s.ctx != null ? (
            <>
              <span className="mb-ctx-lbl">Ctx</span>
              <Meter pct={s.ctx} limit label={`Context ${Math.round(s.ctx)} percent`} />
              <span className="mb-pc">{Math.round(s.ctx)}%</span>
            </>
          ) : (
            <span className="mb-model code bi-row"><BrandIcon kind="model" id={s.model} size={14} />{s.model}</span>
          )}
          <Chip billing={s.billing} />
        </span>
      </button>
    </li>
  );
}

const sameReqs = (a: Req[], b: Req[]) => a === b || (a.length === b.length && a.every((x, i) => x.session === b[i].session && x.perm === b[i].perm));
const NO_LOGS = {};

function Popover() {
  // `logs` is not read: a streamed chunk would build this popover's model again. The open requests are all it needs from them.
  const { sessions, agents, money, conn, toast } = useStore();
  const inbox = useStoreSel((c) => inboxOf(c.sessions, c.logs), sameReqs);
  const [theme] = useTheme();
  const display = (a: string) => displayOf(agents, a);
  const hidden = useHiddenRequests();
  const nav = useGo();
  const answering = useMemo(() => answeringSessions(inbox, hidden), [inbox, hidden]);
  const built = useMemo(() => menubarModel(sessions, NO_LOGS, display, inbox), [sessions, inbox, agents]);
  // answered requests are already gone from the list
  const model = useMemo(() => (hidden.size ? { ...built, requests: built.requests.filter((r) => !hidden.has(requestKey(r.session, r.request, r.t))) } : built), [built, hidden]);
  const current = sessions.find((s) => s.needs_you) ?? sessions.find((s) => s.status === "streaming") ?? sessions[0] ?? null;
  const cash = cashOf(money, current?.agent, sessionAccount(current));
  const quit = quitHref(shell);
  const empty = model.live.length === 0 && model.requests.length === 0;
  return (
    <div className={`app mb t-${theme}`}>
      <header className="chrome mb-head">
        <div className="brand"><img src={markUrl} alt="" /><span>aura<span className="brand-dot">·</span>ai</span></div>
        {!conn ? (
          <div className="crumb" role="status">reconnecting…</div>
        ) : (
          <div className={`mb-status${model.requests.length > 0 ? " attn" : model.live.length > 0 ? " live" : ""}`} aria-hidden="true">
            <i className="mb-status-dot" />
            <span>{model.requests.length > 0 ? `${model.requests.length} needs you` : model.live.length > 0 ? `${model.live.length} live` : "quiet"}</span>
          </div>
        )}
        <div className="cash"><b><Charged text={cash.today} note={cash.todayNote} /></b> today{cash.week && <> · <span title={cash.week.notReportedFor ? `${cash.week.provider} plan: not reported for ${cash.week.notReportedFor}` : `${cash.week.provider} plan, all models, this week`}>week {cash.week.pct == null ? <em>not reported</em> : <b>{Math.round(cash.week.pct)}%</b>}{cash.week.stale && <em className="stale"> stale</em>}</span></>}</div>
      </header>
      <main className="mb-body" aria-label="aura-ai sessions">
        {cash.week && (
          <div className="mb-plan" aria-hidden="true">
            <div className="mb-plan-top">
              <span>{cash.week.provider} plan · {cash.week.pct == null ? <em>not reported</em> : <><b>{Math.round(cash.week.pct)}%</b> of week</>}</span>
              <span className="mb-plan-sub">{cash.week.stale ? "stale" : "weekly window"}</span>
            </div>
            <div className="bar"><i style={{ width: `${Math.max(0, Math.min(100, Math.round(cash.week.pct ?? 0)))}%` }} /></div>
          </div>
        )}
        {model.requests.length > 0 && (
          <section className="mb-sec need" aria-label="Needs you">
            <h2 className="lbl attn"><span>Needs you</span><b>{model.requests.length}</b></h2>
            <ul>{model.requests.map((r) => <Request key={r.key} r={r} nav={nav} />)}</ul>
          </section>
        )}
        {model.live.length > 0 && (
          <section className="mb-sec live" aria-label="Live">
            <h2 className="lbl"><span>Live</span><b>{model.live.length}</b></h2>
            <ul>{model.live.map((s) => <Live key={s.id} s={s} nav={nav} answering={answering.has(s.id)} />)}</ul>
          </section>
        )}
        {empty && (
          <section className="mb-empty" aria-label="Nothing running">
            <svg width="32" height="32" viewBox="0 0 32 32" aria-hidden="true">
              <circle cx="16" cy="16" r="12" fill="none" style={{ stroke: "var(--line-2)" }} strokeWidth="2" strokeDasharray="3.5 2.5" />
              <circle cx="16" cy="16" r="4" style={{ fill: "var(--ink-3)" }} />
            </svg>
            <div className="h">Nothing running</div>
            <div className="sub">Start a session with any coding agent.</div>
            <button type="button" className="btn fill mb-empty-btn" disabled={nav.going !== null} aria-busy={nav.going === "new" || undefined} onClick={() => nav.go("new", openHref(shell, { view: "start" }))}>{nav.going === "new" ? "Opening…" : "New session"}</button>
          </section>
        )}
      </main>
      <footer className="mb-foot">
        <button type="button" className="btn sm mb-app-btn" disabled={nav.going !== null} aria-busy={nav.going === "app" || undefined} onClick={() => nav.go("app", openHref(shell))}>{nav.going === "app" ? "Opening…" : "Open aura-ai"}</button>
        {/* The empty state's centre button is the one New session; the footer repeats it only with live sessions. */}
        {!empty && <button type="button" className="btn sm mb-new-btn" disabled={nav.going !== null} aria-busy={nav.going === "new" || undefined} onClick={() => nav.go("new", openHref(shell, { view: "start" }))}>{nav.going === "new" ? "Opening…" : "New session"}</button>}
        {quit && <button type="button" className="btn quiet sm mb-quit" disabled={nav.going !== null} aria-busy={nav.going === "quit" || undefined} onClick={() => nav.go("quit", quit)}>{nav.going === "quit" ? "Quitting…" : model.quit}</button>}
      </footer>
      <ToastStack toast={toast} />
    </div>
  );
}

export default function MenubarApp() {
  return <StoreProvider><Popover /></StoreProvider>;
}
