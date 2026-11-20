// The menu bar popover (380 x 520), served at /menubar: answer an agent without leaving what you are doing, see what is
// live at a glance, and start work from a quiet moment. It reads the same store as the main window; Allow once, Always
// and Reject are the same API calls as the Sessions screen. In the desktop app its buttons navigate to the shell's exact
// /desktop/... paths.
//
// Reads stay narrow (PR #32): `logs` is never read here, so a streamed chunk does not redraw the popover. The open
// requests come from `useInbox`; the tokens per second of a streaming row are read on demand by one small leaf on the
// shared clock, and every elapsed time is a leaf too.
import { memo, useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { api } from "../api/client";
import type { PermOption } from "../api/types";
import { BrandIcon } from "../components/BrandIcon";
import { Charged } from "../components/Charged";
import { ToastStack } from "../components/Toasts";
import { ageOf, agoMin, displayOf, durationMin, tokens, userHome } from "../format";
import { sessionAccount } from "../state/accounts";
import { answerRequest, answeringSessions, pendingWord, requestKey, useHiddenRequests } from "../state/answered";
import { getAppearance, setThemeMode, subscribeAppearance, type ThemeMode } from "../state/appearance";
import { useClockText } from "../state/clock";
import {
  menubarModel, openHref, planMeter, popoverKey, quitHref, shellKind, spendBreakdown, tokRateText,
  type MbFolder, type MbLive, type MbRecent, type MbRequest, type PlanMeter,
} from "../state/menubar";
import { usePending } from "../state/pending";
import { StoreProvider, useInbox, useStore, useStoreGet } from "../state/store";
import { cashOf } from "../state/weekly";
import { useTheme } from "../theme";

const shell = shellKind(window as unknown as { __auraShell?: unknown });
const visit = (href: string) => window.location.assign(href);

/** How long a pressed popover button shows its pending label (the desktop shell hides the popover on its own). */
const VISIT_MS = 1500;
/** How often a streaming row's tokens per second may change. */
const RATE_MS = 2000;
const MINUTE_MS = 60_000;
/** What the desktop app's global hotkey is called (apps/desktop/src/tray_logic.rs, HOTKEY_LABEL). */
const HOTKEY = "⌥Space";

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
  // one object per `going`, so the memoised rows are not redrawn by a render that changed nothing they read
  return useMemo(() => ({ going, go }), [going, go]);
}

// ---- clocks: leaves on the shared clock, each re-rendering only itself and only when its text changes -----------------
const Elapsed = memo(function Elapsed({ from }: { from: number | null }) {
  return <>{useClockText((now) => (from == null ? "" : durationMin(Math.max(0, (now - from) / MINUTE_MS))), MINUTE_MS)}</>;
});
const Waited = memo(function Waited({ since }: { since: number | null }) {
  return <>{useClockText((now) => (since == null ? "" : agoMin(Math.max(0, (now - since) / MINUTE_MS))), MINUTE_MS)}</>;
});
const Ago = memo(function Ago({ iso }: { iso: string }) {
  return <>{useClockText((now) => ageOf(iso, now), MINUTE_MS)}</>;
});
/** A streaming session's speed, read from its log when the clock ticks: the popover itself never subscribes to `logs`. */
const Rate = memo(function Rate({ id }: { id: string }) {
  const get = useStoreGet();
  const text = useClockText(() => tokRateText(get().logs[id]), RATE_MS);
  return <>{text || "Streaming"}</>;
});

// ---- small pieces ------------------------------------------------------------------------------------------------------
/** The Route mark: two legs and one bar make an A, the green node is where agent and provider meet. */
function RouteMark() {
  return (
    <svg className="mb-mark" width="18" height="18" viewBox="0 0 36 36" fill="none" aria-hidden="true">
      <path d="M7 31 15.2 14.3M29 31 20.8 14.3" stroke="currentColor" strokeWidth="3.4" strokeLinecap="round" />
      <path d="M11.4 22.2h13.2" stroke="currentColor" strokeWidth="3.4" strokeLinecap="round" />
      <circle cx="18" cy="8.6" r="5" fill="var(--accent)" />
    </svg>
  );
}

function FolderGlyph() {
  return (
    <svg className="mb-folder-ic" width="16" height="16" viewBox="0 0 20 20" fill="none" aria-hidden="true">
      <path d="M2.5 5.5A1.5 1.5 0 0 1 4 4h3.2l1.6 1.7H16A1.5 1.5 0 0 1 17.5 7.2v7.3A1.5 1.5 0 0 1 16 16H4a1.5 1.5 0 0 1-1.5-1.5z" stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round" />
    </svg>
  );
}

function GearGlyph() {
  return (
    <svg width="17" height="17" viewBox="0 0 20 20" fill="none" aria-hidden="true">
      <circle cx="10" cy="10" r="2.6" stroke="currentColor" strokeWidth="1.4" />
      <path d="M8.6 2.6h2.8l.5 2 1.5.8 1.9-.8 2 2-.8 1.9.8 1.5 2 .5v2.8l-2 .5-.8 1.5.8 1.9-2 2-1.9-.8-1.5.8-.5 2H8.6l-.5-2-1.5-.8-1.9.8-2-2 .8-1.9-.8-1.5-2-.5V8.6l2-.5.8-1.5-.8-1.9 2-2 1.9.8 1.5-.8z" stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round" transform="scale(.8) translate(2.5 2.5)" />
    </svg>
  );
}

/** A thin bar: `pct` of the track, in the neutral ink (orange when `hot`). */
function Bar({ pct, label, hot = false }: { pct: number; label: string; hot?: boolean }) {
  const p = Math.max(0, Math.min(100, pct));
  return <span className={`mb-bar${hot ? " hot" : ""}`} role="img" aria-label={label}><i style={{ width: `${p}%` }} /></span>;
}

const Keys = ({ k }: { k: string }) => <kbd className="mb-kbd" aria-hidden="true">{k}</kbd>;

// ---- the request card ----------------------------------------------------------------------------------------------------
/** The request as a sentence: who, what, where. `first` carries the shortcut hints: the keys act on the first request. */
const Request = memo(function Request({ r, first, busy, nav, decide }: { r: MbRequest; first: boolean; busy: boolean; nav: Go; decide: (r: MbRequest, opt: PermOption) => void }) {
  const word = (opt: PermOption, text: string) => (busy ? pendingWord(opt) : text);
  const open = `open:${r.request}`;
  return (
    <li className="mb-req" data-perm={r.request} data-session={r.session}>
      <div className="mb-req-top">
        <span className="mb-need-cap"><i aria-hidden="true" />Needs you</span>
        <span className="mb-waited"><Waited since={r.raisedMs} /></span>
        <button type="button" className="mb-open" disabled={nav.going !== null} aria-label={`Open ${r.agent}: ${r.title}`} onClick={() => nav.go(open, openHref(shell, { session: r.session }))}>
          {nav.going === open ? "Opening…" : "Open"}
        </button>
      </div>
      <p className="mb-ask" title={`${r.title}\n${r.tool} ${r.target}`}>
        <b>{r.agent}</b> wants to {r.verb}
        {r.what && <> <code className="mb-code">{r.what}</code></>}
        {r.folder && <> in <span className="mb-f">{r.folder}</span></>}
      </p>
      <div className="mb-acts">
        {r.allowOnce && (
          <button type="button" className="btn attn mb-allow" disabled={busy} aria-busy={busy || undefined} aria-label="Allow once" aria-keyshortcuts={first ? "Meta+Enter" : undefined} onClick={() => decide(r, "allow_once")}>
            {word("allow_once", "Allow once")}{first && !busy && <Keys k="⌘↩" />}
          </button>
        )}
        {r.always && (
          <button type="button" className="btn mb-always" disabled={busy} aria-label="Always allow" aria-keyshortcuts={first ? "Meta+Alt+Enter" : undefined} onClick={() => decide(r, "allow_always")}>
            {word("allow_always", "Always")}{first && !busy && <Keys k="⌘⌥↩" />}
          </button>
        )}
        {r.reject && (
          <button type="button" className="btn mb-rej" disabled={busy} aria-busy={busy || undefined} aria-label={r.reject.label} aria-keyshortcuts={first ? "Meta+Backspace" : undefined} onClick={() => decide(r, r.reject!.option)}>
            {word(r.reject.option, r.reject.label)}{first && !busy && <Keys k="⌘⌫" />}
          </button>
        )}
      </div>
    </li>
  );
});

// ---- live and recent rows -----------------------------------------------------------------------------------------------
const Live = memo(function Live({ s, nav, answering }: { s: MbLive; nav: Go; answering: boolean }) {
  const attn = s.attn && !answering;
  const idle = s.state === "Idle" || answering;
  const streaming = !attn && !answering && s.streaming;
  const hotCtx = s.ctx != null && s.ctx >= 80;
  const stateLabel = answering ? "Answering…" : s.state;
  const noPrompt = s.title.startsWith("No prompt recorded");
  const dot = attn ? "need" : streaming ? "live" : idle ? "idle" : "live";
  return (
    <li>
      <button
        type="button"
        className={`mb-row${attn ? " attn" : streaming ? " stream" : ""}${hotCtx ? " hot" : ""}`}
        aria-busy={nav.going === `live:${s.id}` || undefined}
        disabled={nav.going !== null}
        title={s.title}
        onClick={() => nav.go(`live:${s.id}`, openHref(shell, { session: s.id }))}
        aria-label={`${s.agent}, ${s.title}, ${stateLabel}. Open`}
      >
        <span className="mb-gl"><BrandIcon kind="agent" id={s.agentId} name={s.agent} size={16} /><i className={`mb-sd ${dot}`} aria-hidden="true" /></span>
        <span className="mb-main">
          <span className="mb-r1">
            <b>{s.agent}</b>
            <span className="mb-model code" title={s.model}>{s.model}</span>
            <span className="mb-el"><Elapsed from={s.startMs} /></span>
          </span>
          <span className="mb-r2">
            <span className={`mb-path${s.folder ? " code" : ""}`}>{s.folder ?? (noPrompt ? "" : s.title)}</span>
            <span className={`mb-st${attn ? " attn" : streaming ? " live" : ""}`}>{streaming ? <Rate id={s.id} /> : stateLabel}</span>
          </span>
          {s.ctx != null && (
            <span className="mb-r3">
              <Bar pct={s.ctx} hot={hotCtx} label={`Context ${Math.round(s.ctx)} percent`} />
              <span className="mb-pc">{Math.round(s.ctx)}%</span>
              {s.ctxUsed != null && s.ctxSize != null && <span className="mb-tk">{tokens(s.ctxUsed)} of {tokens(s.ctxSize)}</span>}
            </span>
          )}
        </span>
      </button>
    </li>
  );
});

const Recent = memo(function Recent({ s, nav }: { s: MbRecent; nav: Go }) {
  const key = `recent:${s.id}`;
  return (
    <li>
      <button type="button" className="mb-row" aria-busy={nav.going === key || undefined} disabled={nav.going !== null}
        aria-label={`${s.agent}, ${s.model}${s.endedAt ? `, ended ${ageOf(s.endedAt)}` : ""}. Open`} onClick={() => nav.go(key, openHref(shell, { session: s.id }))}>
        <span className="mb-gl"><BrandIcon kind="agent" id={s.agentId} name={s.agent} size={16} /></span>
        <span className="mb-main">
          <span className="mb-r1">
            <b>{s.agent}</b>
            <span className="mb-model code" title={s.model}>{s.model}</span>
            {s.cost && <span className="mb-cost">{s.cost}</span>}
          </span>
          <span className="mb-r2">
            <span className={`mb-path${s.folder ? " code" : ""}`}>{s.folder ?? (s.failed ? "Ended with an error" : "")}</span>
            {(s.endedAt || s.ranMin != null) && (
              <span className="mb-when">{s.endedAt && <Ago iso={s.endedAt} />}{s.endedAt && s.ranMin != null && " · "}{s.ranMin != null && `ran ${durationMin(s.ranMin)}`}</span>
            )}
          </span>
        </span>
      </button>
    </li>
  );
});

const Folder = memo(function Folder({ f, n, nav }: { f: MbFolder; n: number; nav: Go }) {
  const key = `folder:${n}`;
  return (
    <li>
      <button type="button" className="mb-fold" aria-busy={nav.going === key || undefined} disabled={nav.going !== null}
        aria-label={`Start a session in ${f.name}`} aria-keyshortcuts={`Meta+${n}`} title={f.cwd} onClick={() => nav.go(key, openHref(shell, { view: "start", cwd: f.cwd }))}>
        <FolderGlyph />
        <span className="mb-fold-n"><b>{f.name}</b><span className="mb-fold-p code">{f.path}</span></span>
        <Keys k={`⌘${n}`} />
      </button>
    </li>
  );
});

// ---- the plan window and the settings menu -----------------------------------------------------------------------------
function Plan({ m }: { m: PlanMeter }) {
  return (
    <div className="mb-plan" aria-label={`${m.label} window`}>
      <div className="mb-plan-t">
        {m.pct == null
          ? <span>{m.label} · {m.note}</span>
          : <span>{m.label} · <b>{Math.round(m.pct)}%</b> of the week{m.stale && <em className="mb-stale"> · stale</em>}</span>}
        {m.reset && <span className="mb-reset">{m.reset}</span>}
      </div>
      {m.pct != null && <Bar pct={m.pct} label={`${m.label}, ${Math.round(m.pct)} percent of the week used`} />}
    </div>
  );
}

const THEMES: { id: ThemeMode; label: string }[] = [{ id: "system", label: "System" }, { id: "light", label: "Light" }, { id: "dark", label: "Dark" }];

/** The gear: appearance, and Quit in the desktop app (it ends every live session, so the label says how many). */
function Gear({ quit, quitLabel, nav }: { quit: string | null; quitLabel: string; nav: Go }) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const mode = useSyncExternalStore(subscribeAppearance, () => getAppearance().theme);
  useEffect(() => {
    if (!open) return;
    const key = (e: KeyboardEvent) => { if (e.key === "Escape") { e.stopPropagation(); setOpen(false); } };
    const away = (e: PointerEvent) => { if (box.current && !box.current.contains(e.target as Node)) setOpen(false); };
    window.addEventListener("keydown", key, true);
    window.addEventListener("pointerdown", away, true);
    return () => { window.removeEventListener("keydown", key, true); window.removeEventListener("pointerdown", away, true); };
  }, [open]);
  return (
    <div className="mb-gear-wrap" ref={box}>
      <button type="button" className="mb-gear" aria-label="Settings" aria-haspopup="menu" aria-expanded={open} onClick={() => setOpen(!open)}><GearGlyph /></button>
      {open && (
        <div className="mb-menu" role="menu" aria-label="Settings">
          <div className="mb-menu-cap" id="mb-appearance">Appearance</div>
          <div className="mb-seg" role="radiogroup" aria-labelledby="mb-appearance">
            {THEMES.map((t) => (
              <button key={t.id} type="button" role="radio" aria-checked={mode === t.id} className={mode === t.id ? "on" : undefined} onClick={() => setThemeMode(t.id)}>{t.label}</button>
            ))}
          </div>
          {quit && (
            <button type="button" role="menuitem" className="mb-quit" disabled={nav.going !== null} aria-busy={nav.going === "quit" || undefined} onClick={() => nav.go("quit", quit)}>
              {nav.going === "quit" ? "Quitting…" : quitLabel}
            </button>
          )}
        </div>
      )}
    </div>
  );
}

// ---- the popover ------------------------------------------------------------------------------------------------------------
const NO_LOGS = {};
const pillOf = (needs: number, live: number): { cls: "need" | "live" | "quiet"; text: string } =>
  needs > 0 ? { cls: "need", text: `${needs} needs you` } : live > 0 ? { cls: "live", text: `${live} live` } : { cls: "quiet", text: "Quiet" };

function Popover() {
  // `logs` is not read: a streamed chunk would build this popover's model again. The open requests are all it needs from them.
  const { sessions, agents, money, conn, toast, boot, say } = useStore();
  const inbox = useInbox();
  const [theme] = useTheme();
  const hidden = useHiddenRequests();
  const nav = useGo();
  const pending = usePending();
  const home = userHome(boot?.home);
  const display = useCallback((a: string) => displayOf(agents, a), [agents]);
  const answering = useMemo(() => answeringSessions(inbox, hidden), [inbox, hidden]);
  const built = useMemo(() => menubarModel(sessions, NO_LOGS, display, inbox, home), [sessions, inbox, display, home]);
  // answered requests are already gone from the list
  const model = useMemo(() => (hidden.size ? { ...built, requests: built.requests.filter((r) => !hidden.has(requestKey(r.session, r.request, r.t))) } : built), [built, hidden]);
  const current = sessions.find((s) => s.needs_you) ?? sessions.find((s) => s.status === "streaming") ?? sessions[0] ?? null;
  const cash = cashOf(money, current?.agent, sessionAccount(current));
  const plan = useMemo(() => planMeter(money, current?.agent, sessionAccount(current)), [money, current]);
  const spend = useMemo(() => spendBreakdown(money, display), [money, display]);
  const quit = quitHref(shell);

  // The request leaves the list as soon as a button is pressed, and comes back with an error toast if the answer fails.
  const decide = useCallback((r: MbRequest, opt: PermOption) => void pending.run(r.key, () => answerRequest(api.permission, r.session, r.request, r.t, opt, say)), [pending, say]);

  const needs = new Set(model.requests.map((r) => r.session)).size;
  const quiet = model.live.length === 0 && model.requests.length === 0;
  const pill = pillOf(needs, model.live.length);
  const first = model.requests[0] ?? null;
  const showHint = shell === "desktop";

  // The keys act on the first request, as its card says. A key with nothing to act on is left to the browser.
  const latest = useRef({ first, folders: model.folders, quiet, decide, nav, busy: false });
  latest.current = { first, folders: model.folders, quiet, decide, nav, busy: first ? pending.busy(first.key) : false };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const intent = popoverKey(e);
      if (!intent) return;
      const { first: f, folders, quiet: q, decide: d, nav: n, busy } = latest.current;
      const act = (fn: () => void) => { e.preventDefault(); fn(); };
      if (intent.t === "allow") { if (f?.allowOnce && !busy) act(() => d(f, "allow_once")); }
      else if (intent.t === "always") { if (f?.always && !busy) act(() => d(f, "allow_always")); }
      else if (intent.t === "reject") { if (f?.reject && !busy) act(() => d(f, f.reject!.option)); }
      else if (intent.t === "new") act(() => n.go("new", openHref(shell, { view: "start" })));
      else if (intent.t === "open") act(() => n.go("app", openHref(shell)));
      else if (q && folders[intent.n - 1]) act(() => n.go(`folder:${intent.n}`, openHref(shell, { view: "start", cwd: folders[intent.n - 1].cwd })));
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  const showSpend = spend && model.requests.length === 0 && model.live.length > 0;
  const planLive = model.live.some((s) => s.billing === "plan");
  return (
    <div className={`app mb t-${theme}`}>
      <header className="mb-hd">
        <div className="mb-brand"><RouteMark /><span>aura<span className="mb-dot">·</span>ai</span></div>
        {conn
          ? <span className={`mb-pill ${pill.cls}`} role="status"><i aria-hidden="true" />{pill.text}</span>
          : <span className="mb-pill quiet" role="status"><i aria-hidden="true" />reconnecting…</span>}
        <div className="mb-spend"><b><Charged text={cash.today} note={cash.todayNote} /></b><small>today</small></div>
      </header>
      {plan && <Plan m={plan} />}
      <main className="mb-body" aria-label="aura-ai sessions">
        {model.requests.length > 0 && (
          <section className="mb-sec need" aria-label="Needs you">
            <ul>{model.requests.map((r, i) => <Request key={r.key} r={r} first={i === 0} busy={pending.busy(r.key)} nav={nav} decide={decide} />)}</ul>
          </section>
        )}
        {model.live.length > 0 && (
          <section className="mb-sec live" aria-label="Live">
            <h2 className="mb-lbl"><span>Live</span><b>{model.live.length}</b></h2>
            <ul>{model.live.map((s) => <Live key={s.id} s={s} nav={nav} answering={answering.has(s.id)} />)}</ul>
          </section>
        )}
        {showSpend && (
          <section className="mb-card" aria-label="Charged today">
            <div className="mb-card-t"><span>Charged today</span><b><Charged text={spend.total} note={cash.todayNote} /></b></div>
            <p>From {spend.parts.map((p) => `${p.name} ${p.amount}`).join(", ")}.{planLive && " Sessions on a plan are not charged per token."}</p>
          </section>
        )}
        {quiet && model.recent.length > 0 && (
          <section className="mb-sec recent" aria-label="Recent sessions">
            <h2 className="mb-lbl"><span>Recent sessions</span></h2>
            <ul>{model.recent.map((s) => <Recent key={s.id} s={s} nav={nav} />)}</ul>
          </section>
        )}
        {quiet && model.folders.length > 0 && (
          <section className="mb-sec folders" aria-label="Recent folders">
            <h2 className="mb-lbl"><span>Start from a recent folder</span></h2>
            <ul>{model.folders.map((f, i) => <Folder key={f.cwd} f={f} n={i + 1} nav={nav} />)}</ul>
          </section>
        )}
        {quiet && model.recent.length === 0 && model.folders.length === 0 && (
          <section className="mb-empty" aria-label="Nothing running">
            <div className="h">Nothing running</div>
            <div className="sub">Start a session with any coding agent.</div>
          </section>
        )}
        {showHint && !model.requests.length && <p className="mb-hint"><Keys k={HOTKEY} />opens this from any app</p>}
      </main>
      <footer className="mb-foot">
        <button type="button" className="btn sm mb-new-btn" disabled={nav.going !== null} aria-busy={nav.going === "new" || undefined} aria-keyshortcuts="Meta+T" onClick={() => nav.go("new", openHref(shell, { view: "start" }))}>
          {nav.going === "new" ? "Opening…" : <>New session<Keys k="⌘T" /></>}
        </button>
        <button type="button" className="btn sm mb-app-btn" disabled={nav.going !== null} aria-busy={nav.going === "app" || undefined} aria-keyshortcuts="Meta+O" onClick={() => nav.go("app", openHref(shell))}>
          {nav.going === "app" ? "Opening…" : <>Open aura-ai<Keys k="⌘O" /></>}
        </button>
        <Gear quit={quit} quitLabel={model.quit} nav={nav} />
      </footer>
      <ToastStack toast={toast} />
    </div>
  );
}

export default function MenubarApp() {
  return <StoreProvider><Popover /></StoreProvider>;
}
