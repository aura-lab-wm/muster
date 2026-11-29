import { humanExit, stepStopped } from "../state/steps";
import { Fragment, memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api, ApiError } from "../api/client";
import type { PermOption, Route, SessionStatus } from "../api/types";
import { BrandIcon } from "../components/BrandIcon";
import { PickerSheet } from "../components/PickerSheet";
import { Chip, Meter, Rich } from "../components/ui";
import { StatusStrip } from "../components/StatusStrip";
import { openContext } from "../state/contextOpen";
import { barFigures, compactShare, fitCache, sessionCompactShare, tapeLayers } from "../state/coreSample";
import { rightPanel, setPanelView, tabForKey, usePanelView, useRightPanel, useWindowWidth, type RightTab } from "../state/rightPanel";
import { CorePanel, type PanelView } from "./context/CorePanel";
import { CoreTape, type TapeSeg } from "./context/Strata";
import { shellKind } from "../state/menubar";
import { ReadoutSkeleton, TranscriptSkeleton, TurnsSkeleton } from "../components/Skeletons";
import { useEscape, useExit } from "../components/overlay";
import { DiffDialog, DiffLines } from "../components/DiffDialog";
import { ageOf, clock, durationMin, folderOf, isEnded, modelOf, pad2, pct, rowTitle, price, resetDate, seconds, sessionHeadline, sizeTag, messageText, startAgainHref, tokens, usd, whereName, displayOf } from "../format";
import { go, href } from "../route";
import { contextTape, tapeKey, detectEffortTier, effortSpecOf, ganttOf, initSession, liveActivityOf, liveOf, permissionVerb, turnTokensPerSec, workingOf, type EffortTier, type Item, type SessionState, type TraceRow, type Turn } from "../state/events";
import { InFrameBootStage, InFrameLiveTurn, liveRate, liveTokens, WorkingLine } from "./LiveTurn";
import { changesKey, pickUndo, sameChanges, sharedNote, undoToast, UNREADABLE_TOAST } from "../state/changes";
import { UndoTurn } from "../components/UndoTurn";
import { composerMode, userLabel } from "../state/steer";
import { cacheLeftMs } from "../state/cache";
import { afterScroll, initialStick, scrolledByUser, showJump, type Stick } from "../state/stick";
import { inboxOf, pickShown, selectRequest, selectSessionInbox, useInboxSel, type Req } from "../state/inbox";
import { stepRequest } from "../state/inbox";
import { useRoutes } from "../state/routes";
import { emptyView } from "../state/emptyView";
import { isFolded } from "../state/fold";
import { groupRuns, sameGroup } from "../state/groups";
import { firstReveal, nextReveal, turnSizes } from "../state/reveal";
import { chargedLine } from "../state/charged";
import { sessionWindows } from "../state/weekly";
import { useAsync, useStoreActions, useStoreSel, type History, type SessionRow } from "../state/store";
import { useClockText } from "../state/clock";
import { changesRetryDue, useSession } from "../api/queries";
import { answerRequest, answeringSessions, pendingWord, useHiddenRequests, withoutHidden } from "../state/answered";
import { usePending } from "../state/pending";
import { closeSession } from "../state/closing";

const EARLIER_CAP = 30;
const RAIL_KEY = "muster-sessions-rail";

function readRailPref(): boolean {
  try {
    return localStorage.getItem(RAIL_KEY) !== "closed";
  } catch {
    return true;
  }
}

function writeRailPref(open: boolean): void {
  try {
    localStorage.setItem(RAIL_KEY, open ? "open" : "closed");
  } catch {
    /* ignore */
  }
}

function errText(e: unknown): string {
  return e instanceof ApiError || e instanceof Error ? e.message : String(e);
}

const mmss = (sec: number) => `${Math.floor(sec / 60)}:${pad2(Math.max(0, Math.floor(sec % 60)))}`;

function splitFilePath(p: string): [string, string] {
  const i = Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\"));
  return i >= 0 ? [p.slice(0, i + 1), p.slice(i + 1)] : ["", p];
}

// ---- clocks: tiny leaves on the one shared clock (state/clock.ts). Each re-renders only itself, and only when its text
// changes; nothing above them renders again because time passed.
/** "m:ss" since `from` (ms since the epoch). */
function Mmss({ from }: { from: number }) {
  return <>{useClockText((now) => mmss(Math.max(0, Math.round((now - from) / 1000))))}</>;
}
/** "N min" since `from` (ms since the epoch). */
function MinSince({ from }: { from: number }) {
  return <>{useClockText((now) => durationMin(Math.max(0, Math.round((now - from) / 60_000))))}</>;
}
/** "N min ago" since an ISO time. */
function Ago({ iso }: { iso: string }) {
  return <>{useClockText((now) => ageOf(iso, now))}</>;
}

/** Same members in the same order (selected lists of logs, requests). */
const sameList = <T,>(a: readonly T[], b: readonly T[]) => a === b || (a.length === b.length && a.every((x, i) => x === b[i]));
const sameReqs = (a: Req[], b: Req[]) => a === b || (a.length === b.length && a.every((x, i) => x.session === b[i].session && x.perm === b[i].perm));
const NO_ROUTES: Route[] = [];
/** How often the live turn's step tables move (see Transcript). */
const LIVE_STEP_MS = 100;
const COUNT = new Intl.NumberFormat("en-US");
const lowerFirst = (s: string) => (s ? s[0].toLowerCase() + s.slice(1) : s);

/** Output speed over a turn as polyline points in a w x h box, or null with fewer than two samples. */
function sparkPoints(turn: Turn | undefined, w: number, h: number): string | null {
  const samples = turn?.samples ?? [];
  if (samples.length < 2) return null;
  const rates: number[] = [];
  // a real report can land a little under the estimate it replaces: the trend never dips below zero
  for (let i = 1; i < samples.length; i++) rates.push(Math.max(0, samples[i].out - samples[i - 1].out) / (Math.max(1, samples[i].t - samples[i - 1].t) / 1000));
  const max = Math.max(...rates, 1);
  const pad = 2;
  return rates.map((r, i) => `${(1 + (i / Math.max(1, rates.length - 1)) * (w - 2)).toFixed(1)},${(h - pad - (r / max) * (h - 2 * pad)).toFixed(1)}`).join(" ");
}

function Led({ status }: { status: SessionStatus }) {
  if (status === "waiting" || status === "error") {
    return <svg width="11" height="11" viewBox="0 0 16 16" aria-hidden="true"><path d="M8 1.5 15 14H1z" fill="currentColor" /></svg>;
  }
  if (status === "done") return <svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="var(--accent)" strokeWidth="2" aria-hidden="true"><path d="M1.5 6.5 4.8 9.5 10.5 2.5" /></svg>;
  if (status === "streaming" || status === "starting") {
    return (
      <svg className="sx-ring-led" width="12" height="12" viewBox="0 0 14 14" aria-hidden="true">
        <circle cx="7" cy="7" r="5.5" fill="none" stroke="var(--accent)" strokeWidth="1.4" strokeDasharray="2.3 1.5" />
        <circle cx="7" cy="7" r="2.6" fill="var(--accent)" />
      </svg>
    );
  }
  return <i className="sx-led off" aria-hidden="true" />;
}

const STATUS_WORD: Record<SessionStatus, string> = {
  starting: "Starting",
  streaming: "Streaming",
  waiting: "Needs you",
  idle: "Idle",
  done: "Done",
  error: "Error",
  exited: "Exited",
};

// ---------------------------------------------------------------------------------------------
// Memoised on the route id alone: the app shell renders again for its own reasons (a toast, the palette) and passes a
// new `onPalette` each time, which this screen does not use. Everything inside reads the store itself.
export const SessionsScreen = memo(function SessionsScreen({ id, onPalette }: { id: string | null; onPalette?: () => void }) {
  void onPalette;
  const sessions = useStoreSel((c) => c.sessions);
  const { select } = useStoreActions();
  const width = useWindowWidth();
  const wide = width >= 1100;
  const [railPref, setRailPref] = useState<boolean>(readRailPref);
  const [drawerOpen, setDrawerOpen] = useState(false);

  const railShown = sessions.length > 0 && (wide ? railPref : drawerOpen);
  const toggleRail = useCallback(() => {
    if (wide) {
      setRailPref((prev) => {
        const next = !prev;
        writeRailPref(next);
        return next;
      });
    } else {
      setDrawerOpen((prev) => !prev);
    }
  }, [wide]);

  useEffect(() => {
    if (wide) setDrawerOpen(false);
  }, [wide]);

  useEscape(!wide && drawerOpen, () => setDrawerOpen(false));

  const current = useMemo(() => {
    if (id) return sessions.find((s) => s.id === id) ?? null;
    return sessions.find((s) => s.needs_you) ?? sessions.find((s) => s.status === "streaming") ?? sessions[0] ?? null;
  }, [sessions, id]);
  // The open session's transcript is loaded now (an ended one is not fetched before it is opened).
  const currentId = current?.id ?? null;
  const log = useStoreSel((c) => (currentId ? c.logs[currentId] : undefined));
  const hist = useStoreSel((c) => (currentId ? c.hist[currentId] : undefined));
  useEffect(() => {
    select(currentId);
    // Opening a session brings its own open request up in the needs-you bar.
    if (currentId) selectSessionInbox(currentId);
  }, [currentId, select]);

  return (
    <div className="sx">
      {!wide && drawerOpen && sessions.length > 0 && (
        <div className="sx-rail-scrim" onClick={() => setDrawerOpen(false)} aria-hidden="true" />
      )}
      {railShown && (
        <SessionsRail
          current={currentId}
          isDrawer={!wide}
          close={() => (wide ? setRailPref(() => { writeRailPref(false); return false; }) : setDrawerOpen(false))}
        />
      )}
      <div className="sx-main">
        {current ? (
          <Fragment key={current.id}>
            <div className="sx-body">
              <Stage
                summary={current}
                log={log}
                hist={hist}
                railShown={railShown}
                onToggleRail={toggleRail}
                hasSessions={sessions.length > 0}
              />
              <Readout summary={current} log={log} hist={hist} />
            </div>
          </Fragment>
        ) : (
          <>
            {sessions.length > 0 && (
              <div className="sx-headbar sx-headbar-bare">
                <SessionsToggleBtn railShown={railShown} onToggle={toggleRail} />
              </div>
            )}
            <NoSession gone={emptyView(id, sessions) === "gone"} />
          </>
        )}
      </div>
    </div>
  );
}, (a, b) => a.id === b.id);

const NoSession = memo(function NoSession({ gone }: { gone: boolean }) {
  if (gone) {
    return (
      <main className="sx-empty">
        <div className="sx-empty-card">
          <div className="h">This session is not in your history any more</div>
          <p>It was archived or removed. Pick another session from the rail, or start a new one.</p>
          <div className="sx-empty-acts">
            <button type="button" className="btn lg" onClick={() => go("sessions")}>Back to sessions</button>
            <button type="button" className="btn fill lg" onClick={() => go("start")}>New session <kbd>⌘T</kbd></button>
          </div>
        </div>
      </main>
    );
  }
  return (
    <main className="sx-empty">
      <div className="sx-empty-card">
        <div className="h">No sessions yet</div>
        <p>Start a session with an agent, a build and a route to open the Muster studio.</p>
        <div className="sx-empty-acts">
          <button type="button" className="btn fill lg" onClick={() => go("start")}>New session <kbd>⌘T</kbd></button>
        </div>
      </div>
    </main>
  );
});

const SessionsToggleBtn = memo(function SessionsToggleBtn({ railShown, onToggle }: { railShown: boolean; onToggle: () => void }) {
  return (
    <button
      type="button"
      className={`sx-ib sx-rail-btn${railShown ? " on" : ""}`}
      aria-label="Switch session"
      aria-pressed={railShown}
      aria-expanded={railShown}
      aria-controls="sx-sessions-rail"
      title={railShown ? "Hide sessions sidebar" : "Show sessions sidebar"}
      onClick={onToggle}
    >
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.45" aria-hidden="true">
        <rect x="2" y="3" width="12" height="10" rx="1.5" />
        <path d="M6.2 3v10" />
      </svg>
      <span>Sessions</span>
    </button>
  );
});

const SessionsRail = memo(function SessionsRail({
  current,
  isDrawer,
  close,
}: {
  current: string | null;
  isDrawer: boolean;
  close: () => void;
}) {
  const sessions = useStoreSel((c) => c.sessions);
  const agents = useStoreSel((c) => c.agents);
  const [query, setQuery] = useState("");
  const [all, setAll] = useState(false);

  const q = query.trim().toLowerCase();
  const filtered = useMemo(() => {
    if (!q) return sessions;
    return sessions.filter((s) => {
      const ag = displayOf(agents, s.agent).toLowerCase();
      const mod = modelOf(s).toLowerCase();
      const ttl = rowTitle(s).toLowerCase();
      const fld = folderOf(s.cwd).toLowerCase();
      return ttl.includes(q) || ag.includes(q) || mod.includes(q) || fld.includes(q) || s.id.toLowerCase().includes(q);
    });
  }, [sessions, agents, q]);

  const live = filtered.filter((s) => !isEnded(s));
  const earlier = filtered.filter(isEnded);
  const listed = q ? [...live, ...earlier] : [...live, ...(all ? earlier : earlier.slice(0, EARLIER_CAP))];
  const logs = useStoreSel((c) => listed.map((s) => c.logs[s.id]), sameList);
  const inbox = useStoreSel((c) => inboxOf(c.sessions, c.logs), sameReqs);
  const answering = answeringSessions(inbox, useHiddenRequests());

  return (
    <aside
      id="sx-sessions-rail"
      className={`sx-rail${isDrawer ? " drawer" : ""}`}
      role={isDrawer ? "dialog" : "complementary"}
      aria-modal={isDrawer || undefined}
      aria-label="Sessions"
    >
      <div className="sx-rail-top">
        <div className="sx-rail-hd">
          <span className="sx-rail-t">Sessions</span>
          <span className="sx-rail-cnt code">{live.length > 0 ? `${live.length} live` : sessions.length}</span>
          <button type="button" className="sx-ib sx-rail-close" aria-label="Hide sessions sidebar" title="Hide sessions sidebar" onClick={close}>
            <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
              <path d="M10 3.5 5.5 8 10 12.5" strokeLinecap="round" strokeLinejoin="round" />
            </svg>
          </button>
        </div>
        <button
          type="button"
          className="btn fill sx-rail-new"
          onClick={() => {
            if (isDrawer) close();
            go("start");
          }}
        >
          <svg width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
            <path d="M8 3v10M3 8h10" strokeLinecap="round" />
          </svg>
          <span>New session</span>
          <kbd>⌘T</kbd>
        </button>
        <div className="sx-rail-search">
          <svg className="srch-ic" width="13" height="13" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
            <circle cx="7" cy="7" r="4.5" />
            <path d="m10.5 10.5 3.3 3.3" strokeLinecap="round" />
          </svg>
          <input
            type="search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder="Filter sessions…"
            aria-label="Filter sessions"
          />
          {query && (
            <button type="button" className="srch-clr" aria-label="Clear filter" onClick={() => setQuery("")}>
              ×
            </button>
          )}
        </div>
      </div>

      <nav
        className="sx-rail-list"
        aria-label="Session list"
        onClick={(e) => {
          if (isDrawer && (e.target as HTMLElement).closest("a")) close();
        }}
      >
        {listed.length === 0 && (
          <div className="sx-rail-empty">No sessions match “{query.trim()}”.</div>
        )}
        {listed.map((s, i) => (
          <Fragment key={s.id}>
            {(i === 0 || i === live.length) && (
              <div className="sx-rail-grp">
                <span>{isEnded(s) ? "Earlier" : "Live"}</span>
                <span className="code">{isEnded(s) ? earlier.length : live.length}</span>
              </div>
            )}
            <Channel
              s={s}
              n={isEnded(s) ? undefined : i + 1}
              sel={s.id === current}
              name={displayOf(agents, s.agent)}
              log={logs[i]}
              answering={answering.has(s.id)}
            />
          </Fragment>
        ))}
        {!q && earlier.length > EARLIER_CAP && (
          <button type="button" className="btn sm sx-rail-more" onClick={() => setAll(!all)}>
            {all ? "Show fewer" : `Show all ${earlier.length} earlier`}
          </button>
        )}
      </nav>
    </aside>
  );
});

/** One session row in the left rail. Memoised: renders again only when its own session, log or selection changes. */
const Channel = memo(function Channel({
  s,
  n,
  sel,
  name,
  log,
  answering = false,
}: {
  s: SessionRow;
  n?: number;
  sel: boolean;
  name: string;
  log: SessionState | undefined;
  answering?: boolean;
}) {
  const ended = isEnded(s);
  const size = s.context?.size ?? null;
  const p = s.context ? pct(s.context.used, size) : 0;
  const model = modelOf(s);
  const startMs = Date.parse(s.started_at);
  const perm = log?.pending[0];
  const turn = log?.turns[log.turns.length - 1];
  const rate = s.status === "streaming" && log && turn ? turnTokensPerSec(turn, log.lastT, log) : null;
  const rateEst = !!(log && turn && liveOf(log, turn).estimated);
  const status = answering ? "Answering…" : STATUS_WORD[s.status];
  const isLive = !ended && !s.needs_you && (s.status === "streaming" || s.status === "starting");
  const isAttn = s.needs_you && !answering;
  const hasTitle = !!s.title?.trim();
  const cls = ["sx-ch", sel ? "sel" : "", isAttn ? "attn" : "", isLive ? "live" : "", ended ? "ended" : ""].filter(Boolean).join(" ");
  const dotCls = isAttn ? "attn" : s.status === "error" ? "err" : isLive ? "live" : ended ? "ended" : "idle";

  return (
    <a
      href={href("sessions", s.id)}
      className={cls}
      aria-current={sel ? "true" : undefined}
      onClick={() => selectRequest({ session: s.id })}
      aria-label={`${n ? `Channel ${n}, ` : ""}${name}, ${model}, ${rowTitle(s)}, ${ended ? `ended ${ageOf(s.ended_at ?? s.started_at)}` : status.toLowerCase()}`}
    >
      <div className="sx-ch-r1">
        <span className={`sx-sdot ${dotCls}`} aria-hidden="true" />
        <span className={`sx-ch-title${hasTitle ? "" : " dim"}`} title={rowTitle(s)}>
          {rowTitle(s)}
        </span>
        <span className="sx-ch-tm code">
          {ended ? (
            <Ago iso={s.ended_at ?? s.started_at} />
          ) : s.status === "waiting" ? (
            perm ? <Mmss from={startMs + perm.t} /> : mmss(0)
          ) : (
            <MinSince from={startMs} />
          )}
        </span>
      </div>
      <div className="sx-ch-r2">
        <span className="sx-ch-badge">
          <BrandIcon kind="agent" id={s.agent} name={name} size={14} />
          <span className="ag">{name}</span>
          <span className="sep" aria-hidden="true">·</span>
          <span className="md code">{model}</span>
        </span>
        <span className="sx-ch-right">
          {isAttn ? (
            <span className="sx-ch-pill attn">Needs you</span>
          ) : (s.status === "streaming" || s.status === "starting") && rate != null ? (
            <span className="sx-ch-pill live code" data-testid="row-rate">
              {rateEst ? "≈" : ""}{Math.round(rate)} tok/s
            </span>
          ) : !ended && s.context ? (
            <span className="sx-ch-pill code">{Math.round(p)}%</span>
          ) : null}
        </span>
      </div>
      {isAttn && perm && (
        <div className="sx-ch-perm code" title={perm.title}>{perm.title}</div>
      )}
      {!ended && s.context && (sel || isLive) && (
        <div className="sx-ch-bar" aria-hidden="true">
          <i style={{ width: `${Math.min(100, Math.max(2, p))}%` }} />
        </div>
      )}
    </a>
  );
});

// ---- needs-you bar ---------------------------------------------------------------------------
const NeedsYouBar = memo(function NeedsYouBar({ current }: { current: string }) {
  const sessions = useStoreSel((c) => c.sessions);
  const agents = useStoreSel((c) => c.agents);
  const { say } = useStoreActions();
  const chosen = useInboxSel();
  const hidden = useHiddenRequests();
  const pending = usePending();
  // A request answered a moment ago is gone from the bar at once; it returns, with an error toast, if the answer fails.
  const open = useStoreSel((c) => inboxOf(c.sessions, c.logs), sameReqs);
  const inbox = withoutHidden(open, hidden);
  const live = pickShown(inbox, chosen);
  // The bar stays a moment while it leaves, so it fades out instead of vanishing.
  const { value: shown, leaving } = useExit(live);
  if (!shown) return null;
  const { session, perm } = shown.req;
  const sum = sessions.find((s) => s.id === session);
  const name = sum ? displayOf(agents, sum.agent) : session;
  const liveSessions = sessions.filter((s) => !isEnded(s));
  const idx = liveSessions.findIndex((s) => s.id === session);
  if (session !== current) return null;
  const opts = perm.options;
  const decide = (opt: PermOption) => void pending.run(`${session}:${perm.id}:${opt}`, () => answerRequest(api.permission, session, perm.id, perm.t, opt, say));
  const anyBusy = pending.busy();
  const label = (opt: PermOption, text: string) => (pending.busy(`${session}:${perm.id}:${opt}`) ? pendingWord(opt) : text);
  const go_ = (dir: 1 | -1) => { const r = stepRequest(inbox, shown.index, dir); if (r) { selectRequest({ session: r.session, perm: r.perm.id }); if (r.session !== current) go("sessions", r.session); } };
  return (
    <section className={`sx-need${leaving ? " leaving" : ""}`} aria-label="Needs you" aria-hidden={leaving || undefined} data-perm={perm.id} data-session={session}>
      <span className="tri" aria-hidden="true"><svg width="16" height="16" viewBox="0 0 16 16"><path d="M8 1.5 15 14H1z" fill="currentColor" /><rect x="7.2" y="6" width="1.6" height="4.2" fill="var(--panel)" /><rect x="7.2" y="11" width="1.6" height="1.6" fill="var(--panel)" /></svg></span>
      <div className="mx" role="alert">
        <a className="lbl" href={href("sessions", session)}>{idx >= 0 ? `CH ${pad2(idx + 1)}` : "Session"}</a>
        <span className="nm">{name} {lowerFirst(permissionVerb(perm.tool))}</span>
        <span className="cmdc" title={perm.title}>{perm.title}</span>
      </div>
      <span className="wt">waiting {sum ? <Mmss from={Date.parse(sum.started_at) + perm.t} /> : mmss(0)}</span>
      <div className="act">
        {opts.includes("allow_once") && <button type="button" className="btn attn" disabled={anyBusy || leaving} aria-busy={pending.busy(`${session}:${perm.id}:allow_once`) || undefined} onClick={() => decide("allow_once")}>{label("allow_once", "Allow once")} <kbd>⌘⏎</kbd></button>}
        {opts.includes("allow_always") && <button type="button" className="btn" disabled={anyBusy || leaving} aria-busy={pending.busy(`${session}:${perm.id}:allow_always`) || undefined} onClick={() => decide("allow_always")}>{label("allow_always", "Always allow")}</button>}
        {opts.includes("reject_once") && <button type="button" className="btn" disabled={anyBusy || leaving} aria-busy={pending.busy(`${session}:${perm.id}:reject_once`) || undefined} onClick={() => decide("reject_once")}>{label("reject_once", "Reject")}</button>}
        {opts.includes("reject_always") && !opts.includes("reject_once") && <button type="button" className="btn" disabled={anyBusy || leaving} aria-busy={pending.busy(`${session}:${perm.id}:reject_always`) || undefined} onClick={() => decide("reject_always")}>{label("reject_always", "Never allow")}</button>}
        <span className="reqnav">
          {inbox.length > 1 && <button type="button" className="btn sm" aria-label="Previous request" onClick={() => go_(-1)}>‹</button>}
          <span className="lbl of" aria-live="polite">{shown.index + 1} of {inbox.length}</span>
          {inbox.length > 1 && <button type="button" className="btn sm" aria-label="Next request" onClick={() => go_(1)}>›</button>}
        </span>
      </div>
    </section>
  );
});

// ---- stage -----------------------------------------------------------------------------------
const Stage = memo(function Stage({
  summary,
  log,
  hist,
  railShown,
  onToggleRail,
  hasSessions,
}: {
  summary: SessionRow;
  log: SessionState | undefined;
  hist: History | undefined;
  railShown: boolean;
  onToggleRail: () => void;
  hasSessions: boolean;
}) {
  const agents = useStoreSel((c) => c.agents);
  const sessions = useStoreSel((c) => c.sessions);
  const doc = useRoutes(summary.agent);
  const route = doc?.routes.find((r) => r.id === summary.route) ?? null;
  const agent = agents.find((a) => a.name === summary.agent);
  const ended = isEnded(summary);
  const turnN = ended ? Math.max(summary.turns, log?.turns.length ?? 0) : (log?.turns.length ?? summary.turns);
  const waiting = sessions.filter((s) => s.needs_you);
  const nextRequest = waiting.find((s) => s.id !== summary.id) ?? waiting[0];
  const agentName = displayOf(agents, summary.agent);

  return (
    <main className="sx-stage" data-session-id={summary.id} aria-label={`Session ${agentName}`}>
      <SessionHeader
        summary={summary}
        agentName={agentName}
        waitingCount={waiting.length}
        nextRequest={nextRequest}
        railShown={railShown}
        onToggleRail={onToggleRail}
        hasSessions={hasSessions}
      />
      {ended && (
        <div className="sx-eyebrow lbl" data-testid="ended-head">
          <i className="sx-led off" aria-hidden="true" />
          <span>{sessionHeadline(summary, turnN)}</span>
        </div>
      )}
      <RouteLine summary={summary} route={route} agentName={agentName} version={agent?.version ?? null} log={log} />
      <Tape summary={summary} log={log} />
      <Transcript summary={summary} log={log} hist={hist} agentName={agentName.split(" ")[0]} />
      <NeedsYouBar current={summary.id} />
      {ended ? <EndedBar summary={summary} route={route} /> : <Composer summary={summary} log={log} routes={doc?.routes ?? NO_ROUTES} route={route} />}
      {!ended && summary.agent === "claude" && <StatusStrip key={summary.id} session={summary.id} />}
    </main>
  );
});

const SplitToggle = memo(function SplitToggle() {
  const { shown } = useRightPanel();
  return (
    <button
      type="button"
      className={`sx-ib${shown ? " on" : ""}`}
      aria-label="Session details"
      aria-pressed={shown}
      title="Session details"
      onClick={() => rightPanel.toggleShown()}
    >
      <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4" aria-hidden="true">
        <rect x="2" y="3" width="12" height="10" rx="1.5" />
        <path d="M9.5 3v10" />
      </svg>
      <span>Details</span>
    </button>
  );
});

const SessionHeader = memo(function SessionHeader({
  summary,
  agentName,
  waitingCount,
  nextRequest,
  railShown,
  onToggleRail,
  hasSessions,
}: {
  summary: SessionRow;
  agentName: string;
  waitingCount: number;
  nextRequest: SessionRow | undefined;
  railShown: boolean;
  onToggleRail: () => void;
  hasSessions: boolean;
}) {
  const [menu, setMenu] = useState(false);
  const { say } = useStoreActions();
  const agents = useStoreSel((c) => c.agents);
  const pending = usePending();
  useEscape(menu, () => setMenu(false));
  const title = summary.title?.trim() || `${agentName} session`;
  const isLive = summary.status === "streaming" || summary.status === "starting";
  const isWait = summary.status === "waiting";
  const stCls = isWait ? "wait" : isLive ? "live" : summary.status === "error" ? "err" : "idle";

  return (
    <header className="sx-headbar">
      {hasSessions && <SessionsToggleBtn railShown={railShown} onToggle={onToggleRail} />}
      <div className="sx-head-title">
        <h1 title={title}>{title}</h1>
        <span className={`sx-head-st ${stCls}`}>
          <Led status={summary.status} />
          <span>{STATUS_WORD[summary.status]}</span>
        </span>
      </div>
      {nextRequest && nextRequest.id !== summary.id && (
        <a
          className="btn sm sx-waiting"
          href={href("sessions", nextRequest.id)}
          aria-label={`Review request from ${displayOf(agents, nextRequest.agent)}`}
        >
          {waitingCount} waiting
        </a>
      )}
      <div className="sx-acts">
        <button
          type="button"
          className="sx-ib sx-ctxbtn"
          aria-label="Open the context window"
          title="Open the context window in its own window"
          onClick={() => openContext(shellKind(window as unknown as { __musterShell?: unknown }))(summary.id)}
        >
          <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
            <rect x="2.5" y="2.5" width="11" height="3" rx="1" />
            <rect x="2.5" y="6.5" width="11" height="3" rx="1" />
            <rect x="2.5" y="10.5" width="11" height="3" rx="1" />
          </svg>
          <span className="t">Context</span>
          <span aria-hidden="true">↗</span>
        </button>
        <SplitToggle />
        <button
          type="button"
          className="sx-ib"
          aria-label="More"
          aria-haspopup="menu"
          aria-expanded={menu}
          onClick={() => setMenu((m) => !m)}
        >
          <svg width="14" height="14" viewBox="0 0 16 16" fill="currentColor" aria-hidden="true">
            <circle cx="3.5" cy="8" r="1.1" />
            <circle cx="8" cy="8" r="1.1" />
            <circle cx="12.5" cy="8" r="1.1" />
          </svg>
        </button>
      </div>
      {menu && (
        <div className="menu" role="menu" style={{ right: 16, top: 44 }}>
          <button
            role="menuitem"
            disabled={pending.busy("close")}
            aria-busy={pending.busy("close") || undefined}
            onClick={() =>
              void pending.run("close", async () => {
                try {
                  say((await closeSession(api.close, summary)) === "closed" ? "Session closed" : "Session already ended");
                } catch (e) {
                  say(errText(e));
                } finally {
                  setMenu(false);
                }
              })
            }
          >
            {pending.busy("close") ? "Closing…" : "Close session"}
          </button>
          <button
            role="menuitem"
            onClick={() => {
              setMenu(false);
              void (navigator.clipboard?.writeText(summary.id) ?? Promise.reject(new Error("no clipboard"))).then(
                () => say(`Copied ${summary.id}`),
                () => say("Could not copy the session id"),
              );
            }}
          >
            Copy session id
          </button>
        </div>
      )}
    </header>
  );
});

/** Memoised: of the log it reads only the context size, so a streamed chunk does not render it again. */
const RouteLine = memo(function RouteLine({ summary, log, route, agentName, version }: { summary: SessionRow; log: SessionState | undefined; route: Route | null; agentName: string; version: string | null }) {
  const size = log?.context?.size ?? summary.context?.size ?? null;
  const model = route?.model ?? summary.label.split("·")[1]?.trim() ?? summary.route;
  // "Google" beside its PLAN chip, as Start and Routes write it (not "Google plan" and PLAN again)
  const where = route ? whereName(route) : (summary.label.split("·")[2]?.trim() ?? "").replace(/ plan$/, "");
  const down = route ? route.health === "down" : false;
  const ok = !down && summary.status !== "error" && summary.status !== "exited";
  const wireCls = summary.status === "waiting" ? " wait" : (summary.status === "streaming" || summary.status === "starting") && ok ? " live" : "";
  return (
    <section className={`sx-routeln${wireCls}`} aria-label={`Route: ${agentName} ${version ?? ""} ${summary.build}, to ${model}, running on ${where}, billed ${summary.billing === "plan" ? "to your plan" : summary.billing}`}>
      <div className="sx-hop"><span className={`sx-ring${ok ? " ok" : ""}`} /><BrandIcon kind="agent" id={summary.agent} name={agentName} size={18} /><span className="nm">{agentName}</span><span className="v">{version ? `${version} · ` : ""}{summary.build}</span></div>
      <span className="sx-wire" aria-hidden="true" />
      <div className="sx-hop"><span className={`sx-ring${ok ? " ok" : ""}`} /><BrandIcon kind="model" id={model} size={18} /><span className="nm">{model}</span>{sizeTag(model, size) ? <span className="v">{sizeTag(model, size)}</span> : null}</div>
      <span className="sx-wire" aria-hidden="true" />
      <div className="sx-hop"><span className={`sx-ring${ok ? " ok" : ""}`} /><BrandIcon kind="provider" id={route?.where ?? where} name={where} size={18} /><span className="nm">{where || "Route"}</span><Chip billing={summary.billing} /></div>
    </section>
  );
}, (a, b) => a.summary === b.summary && a.route === b.route && a.agentName === b.agentName && a.version === b.version && a.log?.context?.size === b.log?.context?.size);

/** `tapeKey` of a log, kept for as long as that log object lives: the comparator sees each log twice (as the new props, then
 *  as the old ones), and the key walks every turn and stringifies the tape. */
const tapeKeys = new WeakMap<SessionState, string>();
function cachedTapeKey(log: SessionState | undefined): string {
  if (!log) return "";
  let k = tapeKeys.get(log);
  if (k === undefined) tapeKeys.set(log, (k = tapeKey(log)));
  return k;
}

/** Memoised on what it draws (the context, the cache and the turns): a streamed chunk changes none of them. The bar is
 *  the core sample sideways (solid = measured by the agent, hatched = Muster's estimate, the orange mark = where THIS
 *  agent compacts), the compact indicator above the transcript. A click (or Enter/Space) opens the same core sample in
 *  full in the right panel's Context tab and gives that tab the focus; the transcript never moves and is never covered. */
const Tape = memo(function Tape({ summary, log }: { summary: SessionRow; log: SessionState | undefined }) {
  const size0 = log?.context?.size ?? summary.context?.size ?? null;
  const used0 = log?.context?.used ?? summary.context?.used ?? 0;
  const { tab, shown } = useRightPanel();
  const open = shown && tab === "context";
  // open, the bar draws the panel's own core (the agent's breakdown); otherwise the session's usage reports
  const panelView = usePanelView(summary.id);
  const pv = open ? panelView : null;
  const size = pv && pv.max > 0 ? pv.max : size0;
  const used = pv ? pv.total : used0;
  if (!size) return null;
  // one compaction point everywhere: the open panel's view, else the summary's (the same value), else the events'
  const compactAt = pv ? compactShare(pv.threshold, size, null) : sessionCompactShare(summary.context, log?.compactAt);
  // the cache figure of the source drawn: the panel's (its own measurement) while open, the session's events otherwise
  const f = barFigures(used, size, pv ? pv.cache : log?.cacheRead ?? null, compactAt);
  const layers = tapeLayers(log ? contextTape(log) : [], used);
  let turnIx = 0;
  const segs: TapeSeg[] = pv ? pv.segs : layers.map((l, i) => ({
    key: `${l.kind}-${l.turn ?? i}`, kind: l.kind, prov: l.prov, tokens: l.tokens, live: l.live,
    alt: l.kind !== "start" ? turnIx++ % 2 === 1 : false, text: l.turn != null ? pad2(l.turn) : undefined,
    title: `${l.kind === "start" ? "At the first call (bedrock + loaded at start)" : l.kind === "older" ? "What the last compaction left" : l.turn != null ? `Turn ${l.turn}` : "In context"}: ${l.prov === "estimate" ? "≈" : ""}${tokens(l.tokens)}`,
  }));
  const label = `Context ${tokens(used)} of ${tokens(size)}. ${f.cache != null ? `${tokens(f.cache)} served from cache. ` : ""}${f.label ? `${f.label[0].toUpperCase()}${f.label.slice(1)}.` : ""}`;
  return (
    <section className={`sx-tape${open ? " open" : ""}`} aria-label="Context">
      <div className="sx-tape-in" role="button" tabIndex={0} aria-expanded={open} aria-controls={TAB_PANEL.context} aria-label={`${label} Show the context in detail in the side panel.`} title="Show everything about the context in the side panel"
        onClick={() => rightPanel.openContext()} onKeyDown={(e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); rightPanel.openContext(); } }}>
        <CoreTape segs={segs} size={size} compactAt={compactAt} label={label} />
        <div className="sx-rl" aria-hidden="true">
          <span style={{ left: 0 }}>0</span>
          <span style={{ left: "25%" }}>{tokens(size * 0.25)}</span>
          <span style={{ left: "50%" }}>{tokens(size * 0.5)}</span>
          {f.label && compactAt != null && <span className="cmp" style={{ left: `${Math.min(compactAt, 0.86) * 100}%` }}>{f.label.toUpperCase()}</span>}
          <span style={{ right: 0 }}>{tokens(size)}</span>
        </div>
        <div className="sx-tf">
          <span><b>{tokens(used)}</b> of {tokens(size)} · <b>{Math.round(f.pct)}%</b></span>
          {f.cache != null && <span className="c"><b>{tokens(f.cache)}</b> from cache</span>}
          {f.toCompaction != null && <span><b>{tokens(f.toCompaction)}</b> to compaction</span>}
          <span className="sx-det">Details<svg width="10" height="10" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true"><path d="M4.5 2.5 8 6 4.5 9.5" /></svg></span>
        </div>
      </div>
    </section>
  );
}, (a, b) => a.summary === b.summary && !a.log === !b.log && cachedTapeKey(a.log) === cachedTapeKey(b.log));

// ---- transcript ------------------------------------------------------------------------------
type UserItem = Extract<Item, { k: "user" }>;
type Block = { k: "user"; item: UserItem } | { k: "agent"; items: Item[] };

const sameItems = (a: Item[], b: Item[]) => a.length === b.length && a.every((x, i) => x === b[i]);

/** One row per block, memoised: a streamed chunk changes the live item only, so only its block renders again. */
const TurnHead = memo(function TurnHead({ n, ts, live = false }: { n: number; ts: string | null; live?: boolean }) {
  return (
    <div className={`sx-thead${live ? " live" : ""}`}>
      <span className="n">{pad2(n)}</span>
      <span className="t">Turn</span>
      <span className="hz-line" aria-hidden="true" />
      {ts && <span className="ts">{ts}</span>}
    </div>
  );
});

/** The agent's speaker label. In a user row it is drawn hidden behind "You", so every row's speaker column is as wide
 *  as the agent's name: the columns line up and a long name ("Antigravity") never runs into the text. */
function AgentLabel({ agentName, agentId }: { agentName: string; agentId: string }) {
  return <span className="bi-row"><BrandIcon kind="agent" id={agentId} name={agentName} size={16} />{agentName}</span>;
}

const UserMsg = memo(function UserMsg({ item, agentName, agentId }: { item: UserItem; agentName: string; agentId: string }) {
  return (
    <div className={`sx-msg user${item.steer && !item.queued ? " steer" : ""}`}>
      <span className="lbl w"><span>{userLabel(item)}</span><span className="sx-ghost" aria-hidden="true"><AgentLabel agentName={agentName} agentId={agentId} /></span></span>
      <div className="usr"><p><Rich text={item.text} /></p></div>
    </div>
  );
});

const sameTurnTiming = (a: Turn | undefined, b: Turn | undefined) =>
  a === b || (!!a && !!b && a.startT === b.startT && a.endT === b.endT);

const sameTurnCosts = (a: Turn[] | undefined, b: Turn[] | undefined) =>
  a === b || (!!a && !!b && a.length === b.length && a.every((t, i) => t.costUsd === b[i].costUsd));

const AgentBlock = memo(
  function AgentBlock({ items, turn, lastT, session, agentName, agentId, cursor, over = false, tailSlot = null }: { items: Item[]; turn: Turn | undefined; lastT: number; session: string; agentName: string; agentId: string; cursor: Item | null; over?: boolean; tailSlot?: React.ReactNode }) {
    return (
      <div className="sx-msg agent">
        <span className="lbl w cl"><AgentLabel agentName={agentName} agentId={agentId} /></span>
        <div className="ag" style={{ minWidth: 0 }}>
          {items.map((it, ii) => <AgentItem key={ii} it={it} turn={turn} lastT={lastT} session={session} cursor={cursor === it} over={over} />)}
          {tailSlot}
        </div>
      </div>
    );
  },
  (a, b) =>
    a.session === b.session &&
    a.agentName === b.agentName &&
    a.agentId === b.agentId &&
    a.cursor === b.cursor &&
    a.over === b.over &&
    a.tailSlot === b.tailSlot &&
    sameItems(a.items, b.items) &&
    (!b.items.some((it) => it.k === "trace") || (a.lastT === b.lastT && sameTurnTiming(a.turn, b.turn))),
);

/** Draws a run of blocks with their turn heads. A block's key is its turn and its place in that turn, not its place in the
 *  list: when earlier turns unfold above, the blocks already on screen keep their keys and are left alone. */
function renderBlocks(blocks: Block[], c: { turns: Turn[]; startMs: number; session: string; agent: string; agentName: string; ended: boolean; liveT: number; cursor: Item | null; tailSlot?: React.ReactNode }): React.ReactNode[] {
  let lastTurn = -1;
  let inTurn = 0;
  const out: React.ReactNode[] = [];
  blocks.forEach((b, idx) => {
    const isLast = idx === blocks.length - 1;
    const turnN = b.k === "user" ? b.item.turn : b.items[0].turn;
    const turn = c.turns[turnN - 1];
    const fin = !!turn && turn.endT != null;
    if (turnN !== lastTurn) {
      lastTurn = turnN;
      inTurn = 0;
      out.push(<TurnHead key={`h${turnN}`} n={turnN} ts={turn ? clock(c.startMs + turn.startT) : null} live={!fin && !c.ended} />);
    }
    const key = `b${turnN}.${inTurn++}`;
    if (b.k === "user") {
      out.push(<UserMsg key={key} item={b.item} agentName={c.agentName} agentId={c.agent} />);
      if (isLast && c.tailSlot) {
        out.push(
          <div key={`b${turnN}.${inTurn++}`} className="sx-msg agent">
            <span className="lbl w cl"><AgentLabel agentName={c.agentName} agentId={c.agent} /></span>
            <div className="ag" style={{ minWidth: 0 }}>{c.tailSlot}</div>
          </div>,
        );
      }
    } else {
      out.push(
        <AgentBlock
          key={key} items={b.items} turn={turn} lastT={fin ? 0 : c.liveT} session={c.session} agentName={c.agentName} agentId={c.agent} over={c.ended}
          cursor={c.cursor && b.items.includes(c.cursor) ? c.cursor : null}
          tailSlot={isLast ? c.tailSlot : null}
        />,
      );
    }
  });
  return out;
}

/** A group of turns, memoised on what it draws: its blocks, the timing of its turns, and (while one of its turns is
 *  live) the step-table clock and the cursor. The next chunk of a reply leaves every older group alone. */
const TurnGroup = memo(
  function TurnGroup({ blocks, turns, startMs, session, agent, agentName, ended, liveT, cursor, tailSlot = null }: { blocks: Block[]; turns: Turn[]; startMs: number; session: string; agent: string; agentName: string; ended: boolean; liveT: number; cursor: Item | null; tailSlot?: React.ReactNode }) {
    return <div className="sx-grp">{renderBlocks(blocks, { turns, startMs, session, agent, agentName, ended, liveT, cursor, tailSlot })}</div>;
  },
  (a, b) => {
    if (a.session !== b.session || a.agent !== b.agent || a.agentName !== b.agentName || a.startMs !== b.startMs || a.ended !== b.ended || a.liveT !== b.liveT || a.cursor !== b.cursor || a.tailSlot !== b.tailSlot) return false;
    return sameGroup(a.blocks, a.turns, b.blocks, b.turns);
  },
);

const Transcript = memo(function Transcript({ summary, log, hist, agentName }: { summary: SessionRow; log: SessionState | undefined; hist: History | undefined; agentName: string }) {
  const [expanded, setExpanded] = useState(false);
  // Unfolding a long history is drawn newest first, a budget of items a task (state/reveal.ts): the latest turns paint at
  // once and the older ones are added above them in the tasks after (the view is held at the bottom; a frame can paint
  // between any two), so the click never waits for hundreds of turns to render in one go, and no task runs long.
  // `reveal` is how many of the earliest turns are still to come.
  const [reveal, setReveal] = useState(0);
  const sizes = useRef<number[]>([]);
  useEffect(() => {
    if (!expanded || reveal === 0) return;
    const t = setTimeout(() => setReveal((r) => nextReveal(r, sizes.current)), 0);
    return () => clearTimeout(t);
  }, [expanded, reveal]);
  const scroller = useRef<HTMLElement>(null);
  const stick = useRef<Stick>(initialStick());
  const programmatic = useRef(false);
  const lastInput = useRef(0);
  const dragging = useRef(false);
  const [away, setAway] = useState(false);
  const L = log;
  const turns = L?.turns ?? [];
  const hidden = expanded ? Math.min(reveal, Math.max(0, turns.length - 1)) : Math.max(0, turns.length - 1);
  const startMs = Date.parse(summary.started_at);
  const items = L?.items;

  // Follow the live end while the reader is there; a layout effect so the new line never paints below the fold.
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || !stick.current.pinned) return;
    if (el.scrollHeight - el.scrollTop - el.clientHeight > 1) {
      programmatic.current = true;
      el.scrollTop = el.scrollHeight;
    }
  });

  // The transcript's own size changes too (the right panel's Context tab narrows it, the window resizes): its messages
  // wrap again without any new item, so the effect above does not run. A reader at the latest message stays there; a
  // reader further up keeps the message in view (the browser's scroll anchoring).
  const hasLog = !!L;
  useEffect(() => {
    const el = scroller.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const ro = new ResizeObserver(() => {
      if (!stick.current.pinned || el.scrollHeight - el.scrollTop - el.clientHeight <= 1) return;
      programmatic.current = true;
      el.scrollTop = el.scrollHeight;
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [hasLog]);

  const blocks = useMemo(() => {
    const out: Block[] = [];
    for (const it of items ?? []) {
      if (isFolded(it.turn, hidden)) continue;
      if (it.k === "user") out.push({ k: "user", item: it });
      else {
        const last = out[out.length - 1];
        if (last && last.k === "agent") last.items.push(it);
        else out.push({ k: "agent", items: [it] });
      }
    }
    return out;
  }, [items, hidden]);

  const isStreaming = summary.status === "streaming" || summary.status === "starting";
  const tailSlot = useMemo(
    () => <SessionInFrameLive sessionId={summary.id} startedAt={summary.started_at} streaming={isStreaming} />,
    [summary.id, summary.started_at, isStreaming],
  );
  const modelLabel = summary.label.split("·")[1]?.trim() ?? summary.route;

  if (!L) return <NoLog summary={summary} hist={hist} agentName={agentName} model={modelLabel} />;

  const collapsed = turns.slice(0, hidden);
  let lastAgentItem: Item | undefined;
  for (let i = L.items.length - 1; i >= 0; i--) if (L.items[i].k !== "user") { lastAgentItem = L.items[i]; break; }
  const cursor = L.open !== null && lastAgentItem?.k === "agent" && !lastAgentItem.done ? lastAgentItem : null;

  // The live turn's step tables run their bars and times to the last event. They are drawn to the next tenth of a second
  // (what their "0.1 s" times show), not on every streamed chunk: a busy turn holds dozens of them.
  const liveT = Math.ceil(L.lastT / LIVE_STEP_MS) * LIVE_STEP_MS;
  const ended = isEnded(summary);
  // Blocks are drawn in groups of turns (state/groups.ts): a streamed chunk renders the newest group only, and the
  // browser lays out one box per older group instead of every message in it.
  const runs = groupRuns(blocks.map((b) => (b.k === "user" ? b.item.turn : b.items[0].turn)));
  const out: React.ReactNode[] = runs.map((r, rIdx) => {
    const mine = blocks.slice(r.from, r.to);
    const unfinished = mine.some((b) => { const t = turns[(b.k === "user" ? b.item.turn : b.items[0].turn) - 1]; return !t || t.endT == null; });
    const held = cursor && mine.some((b) => b.k === "agent" && b.items.includes(cursor)) ? cursor : null;
    const isLastRun = rIdx === runs.length - 1;
    return (
      <TurnGroup key={r.key} blocks={mine} turns={turns} startMs={startMs} session={summary.id} agent={summary.agent} agentName={agentName}
        ended={ended} liveT={unfinished ? liveT : 0} cursor={held} tailSlot={isLastRun ? tailSlot : null} />
    );
  });

  const onScroll = (e: React.UIEvent<HTMLElement>) => {
    const el = e.currentTarget;
    const next = afterScroll(stick.current, { scrollHeight: el.scrollHeight, scrollTop: el.scrollTop, clientHeight: el.clientHeight }, { programmatic: programmatic.current, byUser: scrolledByUser(performance.now(), lastInput.current, dragging.current) });
    programmatic.current = false;
    stick.current = next;
    setAway(showJump(next, out.length > 0));
  };
  const touch = () => { lastInput.current = performance.now(); };
  // A pressed pointer (the scrollbar thumb included) is the reader's until it is released, however long they pause.
  const press = () => {
    touch();
    dragging.current = true;
    const end = () => {
      dragging.current = false;
      lastInput.current = performance.now();
      for (const t of ["pointerup", "pointercancel", "mouseup", "blur"]) window.removeEventListener(t, end, true);
    };
    for (const t of ["pointerup", "pointercancel", "mouseup", "blur"]) window.addEventListener(t, end, true);
  };
  const jump = () => {
    const el = scroller.current;
    stick.current = { pinned: true, top: el?.scrollTop ?? 0 };
    setAway(false);
    if (el) { programmatic.current = true; el.scrollTop = el.scrollHeight; }
  };

  return (
    <section ref={scroller} className="sx-scroll" aria-label="Transcript" aria-live="polite" aria-relevant="additions"
      onScroll={onScroll} onWheel={touch} onTouchMove={touch} onPointerDown={press} onKeyDown={touch}>
      {hidden > 0 && !expanded && (
        <button type="button" className="sx-collapsed" onClick={() => { sizes.current = turnSizes(L.items, turns.length); setReveal(firstReveal(turns.length, sizes.current)); setExpanded(true); }} aria-expanded={false}>
          <span className="ids">{pad2(1)}{hidden > 1 ? `–${pad2(hidden)}` : ""}</span>
          <span className="t">{collapsed.map((t) => t.prompt || `Turn ${t.n}`).join(" · ")}</span>
          <span className="m">{summaryOf(collapsed)}</span>
          <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4" aria-hidden="true"><path d="M4 6l4 4 4-4" /></svg>
        </button>
      )}
      {expanded && turns.length > 1 && <button type="button" className="btn sm" style={{ marginBottom: 8 }} onClick={() => setExpanded(false)}>Collapse earlier turns</button>}
      {out.length === 0 && (
        isEnded(summary)
          ? <div style={{ color: "var(--ink-3)", padding: "12px 0" }}>This session has no messages.</div>
          : <InFrameBootStage agentName={agentName} model={modelLabel} streaming={isStreaming} />
      )}
      {out}
      {L.truncated && <div role="status" className="sx-note n code">This transcript stops here: the stored copy reached its size limit.</div>}
      {away && (
        <button type="button" className="btn sm sx-jump" onClick={jump}>
          <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true"><path d="M8 3v10M3.5 8.5 8 13l4.5-4.5" /></svg>
          Jump to latest
        </button>
      )}
    </section>
  );
}, (a, b) =>
  a.summary === b.summary &&
  a.hist === b.hist &&
  a.agentName === b.agentName &&
  (a.log === b.log ||
    (!!a.log &&
      !!b.log &&
      a.log.items === b.log.items &&
      a.log.open === b.log.open &&
      a.log.truncated === b.log.truncated &&
      a.log.turns.length === b.log.turns.length &&
      (b.log.open === null || Math.ceil(a.log.lastT / LIVE_STEP_MS) === Math.ceil(b.log.lastT / LIVE_STEP_MS)))),
);

/** What the transcript pane shows while there is no log: loading, no transcript, or the turn records. */
const NoLog = memo(function NoLog({ summary, hist, agentName, model }: { summary: SessionRow; hist: History | undefined; agentName?: string; model?: string }) {
  const ended = isEnded(summary);
  if (hist === "empty") return <section className="sx-pane" aria-label="Transcript">The transcript contains no events.</section>;
  if (hist === "error") return <section className="sx-pane" aria-label="Transcript">The transcript could not be loaded. It loads again when the connection is back.</section>;
  if (!ended) {
    return hist === "none" ? (
      <section className="sx-pane" aria-label="Transcript">
        <InFrameBootStage
          agentName={agentName ?? summary.agent}
          model={model ?? summary.route}
          streaming={summary.status === "starting" || summary.status === "streaming"}
        />
      </section>
    ) : <TranscriptSkeleton />;
  }
  if (hist !== "none") return <TranscriptSkeleton />;
  return <LegacyTurns summary={summary} />;
});

/** An ended session with no stored events: say so, and still show what was recorded per turn. */
const LegacyTurns = memo(function LegacyTurns({ summary }: { summary: SessionRow }) {
  const { data, error } = useSession(summary.id);
  const turns = data?.turns ?? [];
  const metered = summary.billing === "metered";
  const cols = { gridTemplateColumns: "56px repeat(4, minmax(0, 1fr))", minWidth: 0 } as const;
  return (
    <section className="sx-pane" aria-label="Transcript">
      <div data-testid="no-transcript" style={{ padding: "12px 14px", background: "var(--sunken)", boxShadow: "inset 3px 0 0 var(--line-2)", color: "var(--ink-2)", fontSize: 14, lineHeight: 1.5 }}>
        {summary.recording_issues && "transcript" in summary.recording_issues
          ? "The transcript could not be saved. Turn records are shown below."
          : "No saved transcript is available for this session."}
      </div>
      <div className="lbl" style={{ margin: "22px 0 8px", color: "var(--ink)" }}>Turns that were recorded</div>
      {error && <div role="alert" style={{ color: "var(--del-ink)", fontSize: 13.5 }}>{error}</div>}
      {!data && !error && <TurnsSkeleton />}
      {data && turns.length === 0 && <div style={{ fontSize: 13.5 }}>No turns were recorded either.</div>}
      {turns.length > 0 && (
        <div className="sx-tt" role="table" aria-label="Recorded turns">
          <div role="row" className="row h" style={cols}>
            {["Turn", "In", "Out", "Thinking", "API value"].map((h, i) => <span key={h} role="columnheader" style={i ? { textAlign: "right" } : undefined}>{h}</span>)}
          </div>
          {turns.map((t) => {
            const c = t.cost ? (metered ? t.cost.charged_usd : t.cost.est_usd) : null;
            return (
              <div role="row" className="row" key={t.n} style={cols}>
                <span className="a">{pad2(t.n)}</span>
                <span className="code" style={{ textAlign: "right" }}>{tokens(t.usage?.input)}</span>
                <span className="code" style={{ textAlign: "right" }}>{tokens(t.usage?.output)}</span>
                <span className="code" style={{ textAlign: "right" }}>{tokens(t.usage?.thought)}</span>
                <span className="code" style={{ textAlign: "right" }}>{c != null ? usd(c, !metered) : "–"}</span>
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
});

function summaryOf(ts: Turn[]): string {
  const ctx = ts[ts.length - 1]?.contextEnd;
  const ms = ts.reduce((a, t) => a + (t.durationMs ?? (t.endT != null ? t.endT - t.startT : 0)), 0);
  const cost = ts.reduce((a, t) => a + (t.costUsd ?? 0), 0);
  return [ctx != null ? `${tokens(ctx)} ctx` : null, ms ? seconds(ms) : null, cost ? usd(cost, true) : null].filter(Boolean).join(" · ");
}

/** Memoised: in the live turn's block only the item that grew renders again, and the step tables (their bars run to the
 *  last event, `lastT`); a finished message or diff above them is left alone. */
const AgentItem = memo(function AgentItem({ it, turn, lastT, session, cursor, over = false }: { it: Item; turn: Turn | undefined; lastT: number; session: string; cursor: boolean; over?: boolean }) {
  const [open, setOpen] = useState<{ turn: number; path: string } | null>(null);
  switch (it.k) {
    case "agent":
      return (
        <p>
          <Rich text={messageText(it.text)} />
          {cursor && <span className="sx-cur" aria-hidden="true" />}
        </p>
      );
    case "trace":
      return turn ? <TraceTable rows={it.rows} turn={turn} lastT={lastT} over={over} /> : null;
    case "diff": {
      const [dir, base] = splitFilePath(it.diff.path);
      return (
        <div className="sx-diff">
          <div className="sx-dh">
            <span className="dh-path" title={it.diff.path}>
              {dir && <span className="dir">{dir}</span>}
              <span>{base}</span>
            </span>
            <span className="hk">{it.diff.header}</span>
            <span className="cn">
              <span className="plus">+{it.diff.added}</span>
              <span className="minus">−{it.diff.removed}</span>
              <a href="#open-diff" onClick={(e) => { e.preventDefault(); setOpen({ turn: it.turn, path: it.diff.path }); }}>Open diff →</a>
            </span>
          </div>
          <DiffLines lines={it.diff.lines} limit={40} />
          {open && <DiffDialog session={session} turn={open.turn} path={open.path} onClose={() => setOpen(null)} />}
        </div>
      );
    }
    case "version":
      return <div role="status" className="sx-ver" data-version={it.n}><span className="hz" aria-hidden="true" /><b>Context v{it.n}</b><span>{it.from ? `v${it.from} brought back · ` : ""}{it.summary} · {it.via === "resume" ? "restarted on the same conversation" : it.via === "live+resume" ? "live, then restarted on the same conversation" : "live"}</span><button type="button" className="lnk" onClick={() => openContext(shellKind(window as unknown as { __musterShell?: unknown }))(session)}>Open context</button><span className="hz" aria-hidden="true" /></div>;
    case "note":
      return <div role={it.level === "error" ? "alert" : "status"} className={`sx-note ${it.level === "error" ? "e" : "n"}`}><b>{it.level === "error" ? "Error: " : "Notice: "}</b>{humanExit(it.text)}</div>;
    default:
      return null;
  }
}, (a, b) => a.it === b.it && a.cursor === b.cursor && a.session === b.session && a.over === b.over && (a.it.k !== "trace" || (a.lastT === b.lastT && sameTurnTiming(a.turn, b.turn))));

const STEP: Record<string, string> = { thought: "Thought", read: "Read", edit: "Edit", search: "Search", run: "Run", fetch: "Fetch", think: "Thought", other: "Tool" };

function stepOf(r: TraceRow): string {
  if (r.kind === "edit" && r.diff && r.diff.removed === 0 && r.diff.lines.every((l) => l.kind === "add")) return "Create";
  return STEP[r.kind] ?? r.kind;
}

function ToolKindIcon({ kind, create = false }: { kind: string; create?: boolean }) {
  switch (kind) {
    case "thought":
    case "think":
      return (
        <svg className="sk-ic" width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
          <path d="M8 2v12M2 8h12M3.8 3.8l8.4 8.4M12.2 3.8l-8.4 8.4" strokeLinecap="round" />
        </svg>
      );
    case "run":
      return (
        <svg className="sk-ic" width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
          <path d="m4 5 3.5 3L4 11M8.5 11.5H13" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
    case "edit":
      return create ? (
        <svg className="sk-ic" width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
          <path d="M8 3.5v9M3.5 8h9" strokeLinecap="round" />
        </svg>
      ) : (
        <svg className="sk-ic" width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <path d="M11.2 2.8 13.2 4.8 5.4 12.6 2.8 13.2 3.4 10.6 11.2 2.8Z" strokeLinejoin="round" />
        </svg>
      );
    case "read":
      return (
        <svg className="sk-ic" width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <rect x="3" y="2.2" width="10" height="11.6" rx="1.6" />
          <path d="M5.5 5.8h5M5.5 8.3h5M5.5 10.8h3.2" strokeLinecap="round" />
        </svg>
      );
    case "search":
      return (
        <svg className="sk-ic" width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
          <circle cx="7" cy="7" r="4.2" />
          <path d="m10.2 10.2 3.3 3.3" strokeLinecap="round" />
        </svg>
      );
    case "fetch":
      return (
        <svg className="sk-ic" width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true">
          <path d="M4.5 11.5 11.5 4.5M6 4.5h5.5V10" strokeLinecap="round" strokeLinejoin="round" />
        </svg>
      );
    default:
      return (
        <svg className="sk-ic" width="11" height="11" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <circle cx="8" cy="8" r="4.5" />
        </svg>
      );
  }
}

function resultOf(r: TraceRow, over: boolean): React.ReactNode {
  if (stepStopped(r, over)) return <span className="sx-stopped">stopped</span>;
  if (r.status === "pending" || r.status === "running") return <span className="sx-run-st">running</span>;
  if (r.status === "failed") return <span className="minus">failed</span>;
  if (r.diff) {
    const create = r.diff.removed === 0 && r.diff.lines.every((l) => l.kind === "add");
    return create ? <span className="plus">+{r.diff.added}</span> : <><span className="plus">+{r.diff.added}</span> <span className="minus">−{r.diff.removed}</span></>;
  }
  if (r.kind === "thought") return <span className="sx-ok">trace</span>;
  if (r.kind === "read" && r.output) return `${r.output.split("\n").filter(Boolean).length} ln`;
  return <span className="sx-ok">ok</span>;
}

const TraceStepRow = memo(
  function TraceStepRow({ r, turn, lastT, over }: { r: TraceRow; turn: Turn; lastT: number; over: boolean }) {
    const [open, setOpen] = useState(false);
    const g = ganttOf(r, turn, lastT);
    const dur = (r.endMs ?? turn.endT ?? lastT) - r.startMs;
    const th = r.kind === "thought" || r.kind === "think";
    const lv = r.endMs == null && !over;
    const isCreate = r.kind === "edit" && !!r.diff && r.diff.removed === 0 && r.diff.lines.every((l) => l.kind === "add");
    const hasExtraCmd = !th && !!r.title && r.title !== r.target;
    const inspectable = !!r.output || !!r.diff || hasExtraCmd || (th && r.title.trim().length > 0);
    const offsetMs = Math.max(0, r.startMs - turn.startT);
    const failed = r.status === "failed";

    return (
      <div className={`sx-step-wrap${open ? " is-open" : ""}`}>
        <div
          role="row"
          className={`row${th ? " th" : ""}${lv ? " lv" : ""}${failed ? " fail" : ""}${inspectable ? " clickable" : ""}`}
          data-kind={isCreate ? "create" : r.kind}
          tabIndex={inspectable ? 0 : undefined}
          aria-expanded={inspectable ? open : undefined}
          onClick={inspectable ? () => setOpen((v) => !v) : undefined}
          onKeyDown={inspectable ? (e) => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); setOpen((v) => !v); } } : undefined}
        >
          <span role="cell" className="a">{pad2(r.n)}</span>
          <span role="cell" className={`sk${th ? " dim" : ""}`} data-kind={isCreate ? "create" : r.kind}>
            <span className="sk-pill">
              <ToolKindIcon kind={r.kind} create={isCreate} />
              <span>{stepOf(r)}</span>
            </span>
          </span>
          {th ? (
            <span role="cell" className="tg it" title={r.title}>{r.title}</span>
          ) : (
            <span role="cell" className="tg" title={r.title || r.target}>
              <span className="tg-main">{r.target}</span>
              {hasExtraCmd && <span className="tg-cmd">{r.title}</span>}
            </span>
          )}
          <span role="cell" className="tc">
            <span className="sx-trk" aria-hidden="true"><i className={lv ? "lv" : undefined} style={{ left: `${g.left * 100 * (1 - g.width)}%`, width: `${g.width * 100}%` }} /></span>
            <span className="dur">{seconds(Math.max(0, dur))}</span>
          </span>
          <span role="cell" className="r">
            {resultOf(r, over)}
            {inspectable && (
              <svg className={`sx-step-chev${open ? " on" : ""}`} width="10" height="10" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
                <path d="M6 4l4 4-4 4" strokeLinecap="round" strokeLinejoin="round" />
              </svg>
            )}
          </span>
        </div>
        {open && inspectable && (
          <div className="sx-step-drawer" data-kind={isCreate ? "create" : r.kind} role="region" aria-label={`Step ${pad2(r.n)} details`}>
            <div className="sd-head">
              <span className="sd-tag">{stepOf(r).toUpperCase()} · #{pad2(r.n)}</span>
              {!th && r.title && <code className="sd-cmd">{r.title}</code>}
              <span className="sd-time">+{seconds(offsetMs)} → {seconds(Math.max(0, dur))}</span>
            </div>
            {th && r.title && <div className="sd-thought">{r.title}</div>}
            {!th && r.output && <pre className="sd-out">{r.output}</pre>}
            {!th && r.diff && (
              <div className="sd-diff">
                <DiffLines lines={r.diff.lines} limit={16} />
              </div>
            )}
            {!th && !r.output && !r.diff && (
              <div className="sd-meta">Target: <code>{r.target}</code> · Status: <b>{r.status}</b></div>
            )}
          </div>
        )}
      </div>
    );
  },
  (a, b) =>
    a.over === b.over &&
    a.lastT === b.lastT &&
    a.turn.startT === b.turn.startT &&
    a.turn.endT === b.turn.endT &&
    a.r.id === b.r.id &&
    a.r.n === b.r.n &&
    a.r.kind === b.r.kind &&
    a.r.title === b.r.title &&
    a.r.target === b.r.target &&
    a.r.startMs === b.r.startMs &&
    a.r.endMs === b.r.endMs &&
    a.r.status === b.r.status &&
    a.r.inferredEnd === b.r.inferredEnd &&
    a.r.output === b.r.output &&
    a.r.diff === b.r.diff,
);

const TraceTable = memo(
  function TraceTable({ rows, turn, lastT, over: sessionOver = false }: { rows: TraceRow[]; turn: Turn; lastT: number; over?: boolean }) {
    const over = sessionOver || turn.endT != null;
    const span = (turn.endT ?? lastT) - turn.startT;
    return (
      <div className="sx-tt sx-trace sx-spine" role="table" aria-label="Steps this turn">
        <div role="row" className="row h sr-only">
          <span role="columnheader">#</span><span role="columnheader">Step</span><span role="columnheader">Target</span>
          <span role="columnheader">Time · {seconds(span)}</span><span role="columnheader" style={{ textAlign: "right" }}>Result</span>
        </div>
        {rows.map((r) => <TraceStepRow key={r.id} r={r} turn={turn} lastT={lastT} over={over} />)}
      </div>
    );
  },
  (a, b) => a.rows === b.rows && a.over === b.over && a.lastT === b.lastT && sameTurnTiming(a.turn, b.turn),
);

// ---- ended -----------------------------------------------------------------------------------
/** Takes the composer's place once a session has ended: it cannot take another message. */
const EndedBar = memo(function EndedBar({ summary, route }: { summary: SessionRow; route: Route | null }) {
  const model = route?.model ?? summary.label.split("·")[1]?.trim() ?? summary.route;
  const again = () => { window.location.hash = startAgainHref(summary); };
  return (
    <section className="sx-endbar" aria-label="Session ended">
      <span className="msgt"><b>This session has ended.</b> <span>Read-only. Starting again keeps the agent, route and folder.</span></span>
      <button type="button" className="btn fill" onClick={again}>Start again on {model}</button>
    </section>
  );
});

const SessionWorkingLine = memo(function SessionWorkingLine({
  sessionId,
  startedAt,
  streaming,
}: {
  sessionId: string;
  startedAt: string;
  streaming: boolean;
}) {
  const log = useStoreSel((c) => c.logs[sessionId]);
  const working = useMemo(() => (log ? workingOf(log) : null), [log]);
  return <WorkingLine startedAt={startedAt} lastT={log?.lastT ?? 0} view={working} streaming={streaming} />;
});

const SessionInFrameLive = memo(function SessionInFrameLive({
  sessionId,
  startedAt,
  streaming,
}: {
  sessionId: string;
  startedAt: string;
  streaming: boolean;
}) {
  const log = useStoreSel((c) => c.logs[sessionId]);
  const activity = useMemo(() => liveActivityOf(log, streaming), [log, streaming]);
  return <InFrameLiveTurn startedAt={startedAt} lastT={log?.lastT ?? 0} activity={activity} streaming={streaming} />;
});

function EffortBars({ bars }: { bars: 1 | 2 | 3 | 4 }) {
  return (
    <span className="sx-ebars" aria-hidden="true">
      {[1, 2, 3, 4].map((n) => (
        <i key={n} className={n <= bars ? "on" : undefined} style={{ height: `${4 + n * 2}px` }} />
      ))}
    </span>
  );
}

const EFFORT_TIERS: EffortTier[] = ["low", "medium", "high", "xhigh"];
const EFFORT_SPECS_LABEL: Record<EffortTier, string> = { low: "Low", medium: "Medium", high: "High", xhigh: "xHigh" };

// ---- composer --------------------------------------------------------------------------------
const Composer = memo(
  function Composer({ summary, log, routes, route }: { summary: SessionRow; log: SessionState | undefined; routes: Route[]; route: Route | null }) {
    const { say } = useStoreActions();
    const [text, setText] = useState("");
    const [queued, setQueued] = useState(0);
    const [menu, setMenu] = useState(false);
    const [effortOpen, setEffortOpen] = useState(false);
    const [effortOverride, setEffortOverride] = useState<EffortTier | null>(() => {
      try {
        const v = localStorage.getItem(`muster-effort:${summary.id}`);
        return v === "low" || v === "medium" || v === "high" || v === "xhigh" ? v : null;
      } catch {
        return null;
      }
    });
    const pending = usePending();
    useEscape(menu, () => setMenu(false));
    useEscape(effortOpen, () => setEffortOpen(false));
    const streaming = summary.status === "streaming" || summary.status === "waiting";
    // "Steer now" only where the agent takes a message into its running turn; elsewhere it is queued
    const mode = composerMode(streaming, summary.native_steer);
    const ta = useRef<HTMLTextAreaElement>(null);
    const prompts = log?.counts.user_prompt ?? 0;
    const seen = useRef(prompts);
    useEffect(() => {
      if (prompts > seen.current && queued > 0) setQueued((q) => Math.max(0, q - (prompts - seen.current)));
      seen.current = prompts;
    }, [prompts, queued]);

    useEffect(() => {
      try {
        const v = localStorage.getItem(`muster-effort:${summary.id}`);
        setEffortOverride(v === "low" || v === "medium" || v === "high" || v === "xhigh" ? v : null);
      } catch {
        setEffortOverride(null);
      }
    }, [summary.id]);

    useLayoutEffect(() => {
      const el = ta.current;
      if (!el) return;
      el.style.height = "auto";
      if (text) {
        el.style.height = `${Math.min(132, el.scrollHeight)}px`;
      } else {
        el.style.height = "";
      }
    }, [text]);

    const avg = useMemo(() => {
      const turns = log?.turns.filter((t) => t.costUsd != null) ?? [];
      return turns.length ? turns.reduce((a, t) => a + (t.costUsd ?? 0), 0) / turns.length : null;
    }, [log?.turns]);
    const note = avg == null ? "Cost of the next turn shows after the first turn finishes"
      : summary.billing === "plan" ? `Next turn ${usd(avg, true)} API value · covered by plan`
      : summary.billing === "metered" ? `Next turn ${usd(avg, true)} · metered`
      : `Next turn ${usd(avg, true)} API value · $0 charged`;
    const model = route?.model ?? summary.label.split("·")[1]?.trim() ?? summary.route;
    const where = route?.group ?? route?.where ?? "";

    const detectedTier = useMemo(
      () => detectEffortTier(route?.id ?? summary.route, model, log?.reasoningEffort),
      [route?.id, summary.route, model, log?.reasoningEffort],
    );
    const activeTier: EffortTier = effortOverride ?? detectedTier;
    const effortSpec = useMemo(() => effortSpecOf(summary.agent, activeTier), [summary.agent, activeTier]);

    const { totalOut, totalThink, thinkShare } = useMemo(() => {
      const ts = log?.turns ?? [];
      let o = 0;
      let th = 0;
      for (const t of ts) {
        const lv = log ? liveOf(log, t) : { out: t.usage.output, think: t.usage.thought };
        o += lv.out;
        th += lv.think;
      }
      return { totalOut: o, totalThink: th, thinkShare: o > 0 ? Math.min(100, Math.round((th / o) * 100)) : 0 };
    }, [log]);

    const selectEffort = (tier: EffortTier) => {
      setEffortOverride(tier);
      try { localStorage.setItem(`muster-effort:${summary.id}`, tier); } catch { /* ignore */ }
      try { window.dispatchEvent(new CustomEvent("muster:effort", { detail: { sessionId: summary.id, tier } })); } catch { /* ignore */ }
      const baseFamily = model.replace(/\s*\(effort[^)]*\)/i, "").replace(/-(low|medium|high|xhigh)\b/i, "").trim().toLowerCase();
      const sibling = routes.find((r) => {
        if (r.health === "down" || r.disabled) return false;
        const m = r.model.toLowerCase();
        const id = r.id.toLowerCase();
        return m.includes(baseFamily) && (id.includes(`-${tier}`) || m.includes(`effort ${tier}`));
      });
      if (sibling && sibling.id !== summary.route) {
        void pending.run(`route:${sibling.id}`, async () => {
          try {
            await api.setModel(summary.id, sibling.id);
            say(`Effort → ${EFFORT_SPECS_LABEL[tier]} (${sibling.model})`);
          } catch {
            say(`Effort → ${EFFORT_SPECS_LABEL[tier]} (${effortSpecOf(summary.agent, tier).budgetLabel})`);
          }
        });
      } else {
        say(`Effort → ${EFFORT_SPECS_LABEL[tier]} (${effortSpecOf(summary.agent, tier).budgetLabel})`);
      }
    };

    const send = (steer: boolean) => {
      const t = text.trim();
      if (!t) return Promise.resolve();
      const steerNow = steer && mode.steer;
      return pending.run(steerNow ? "steer" : "send", async () => {
        try {
          if (steerNow) {
            const r = await api.steer(summary.id, t);
            if (r.queued) setQueued((q) => q + 1);
          } else {
            const r = await api.prompt(summary.id, t);
            if (r.turn === null) setQueued((q) => q + 1);
          }
          setText("");
        } catch (e) { say(errText(e)); }
      });
    };
    const stop = () => pending.run("stop", async () => { try { await api.cancel(summary.id); } catch (e) { say(errText(e)); } });

    useEffect(() => {
      const on = () => void stop();
      window.addEventListener("muster:stop", on);
      return () => window.removeEventListener("muster:stop", on);
      // eslint-disable-next-line react-hooks/exhaustive-deps
    }, [summary.id]);

    const pick = (r: Route) => pending.run(`route:${r.id}`, async () => {
      try { await api.setModel(summary.id, r.id); say(`Switched to ${r.model}`); } catch (e) { say(errText(e)); } finally { setMenu(false); }
    });
    const choices = useMemo(() => routes.filter((r) => r.health !== "down" && !r.disabled).slice(0, 14), [routes]);

    return (
      <section className="sx-comp" aria-label="Message">
        <div className="top">
          <button type="button" className="sx-rsel" aria-haspopup="listbox" aria-expanded={menu} onClick={() => { setEffortOpen(false); setMenu((m) => !m); }}>
            <span className="sx-ring ok" style={{ width: 8, height: 8 }} /><BrandIcon kind="model" id={model} size={16} />{model}{where ? ` · ${where}` : ""} <Chip billing={summary.billing} />
            <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4" aria-hidden="true"><path d="M4 6l4 4 4-4" /></svg>
          </button>
          <button
            type="button"
            className={`sx-effort-btn${effortOpen ? " on" : ""}`}
            data-tier={activeTier}
            data-testid="effort-control"
            aria-haspopup="dialog"
            aria-expanded={effortOpen}
            title={`Reasoning effort: ${effortSpec.label} (${effortSpec.budgetLabel}) — click to adjust & inspect technical impact`}
            onClick={() => { setMenu(false); setEffortOpen((o) => !o); }}
          >
            <EffortBars bars={effortSpec.bars} />
            <span className="ef-k">Effort</span>
            <b className="ef-v">{effortSpec.shortLabel}</b>
            <span className="ef-b code">{effortSpec.budgetLabel}</span>
          </button>
          <span className="nt">{note}</span>
          {queued > 0 && <span className="q lbl" role="status">{queued} queued</span>}
        </div>
        {effortOpen && (
          <div className="sx-effort-pop" role="dialog" aria-label="Model reasoning effort & technical impact" data-testid="effort-popover">
            <div className="ef-pop-hd">
              <div>
                <div className="ef-pop-title">Reasoning effort · <b>{effortSpec.label}</b></div>
                <div className="ef-pop-sub">Controls pre-action thinking budget, wire parameters, TTFT latency & plan-bar burn</div>
              </div>
              <span className="ef-badge code" data-tier={activeTier}>{effortSpec.budgetLabel}</span>
            </div>
            <div className="ef-seg" role="radiogroup" aria-label="Effort tier">
              {EFFORT_TIERS.map((t) => {
                const sp = effortSpecOf(summary.agent, t);
                const on = t === activeTier;
                return (
                  <button
                    key={t}
                    type="button"
                    role="radio"
                    aria-checked={on}
                    className={on ? "on" : undefined}
                    data-tier={t}
                    onClick={() => selectEffort(t)}
                  >
                    <span className="r1"><EffortBars bars={sp.bars} /><b>{sp.shortLabel}</b></span>
                    <span className="r2 code">{sp.budgetLabel}</span>
                  </button>
                );
              })}
            </div>
            <dl className="ef-specs">
              <div>
                <dt>Wire protocol</dt>
                <dd className="code">{effortSpec.wireProtocol}</dd>
              </div>
              <div>
                <dt>Billing & quota</dt>
                <dd>{effortSpec.billingNote}</dd>
              </div>
              <div>
                <dt>Latency & TTFT</dt>
                <dd>{effortSpec.latencyNote}</dd>
              </div>
              <div>
                <dt>Compaction</dt>
                <dd>{effortSpec.compactionNote}</dd>
              </div>
            </dl>
            <div className="ef-foot">
              <span>Session reasoning ratio: <b>✻ {tokens(totalThink)} think</b> / <b>↓ {tokens(totalOut)} out</b> ({thinkShare}%)</span>
              <button type="button" className="btn sm" onClick={() => setEffortOpen(false)}>Done</button>
            </div>
          </div>
        )}
        {menu && (
          <div className="menu" role="listbox" aria-label="Switch route">
            {choices.map((r) => (
              <button key={r.id} role="option" aria-selected={r.id === summary.route} disabled={pending.busy() && !pending.busy(`route:${r.id}`)} aria-busy={pending.busy(`route:${r.id}`) || undefined} onClick={() => void pick(r)}>
                <span className="bi-row"><BrandIcon kind="model" id={r.model} size={16} /><b>{r.model}</b>&nbsp;<span style={{ color: "var(--ink-3)" }}>· {r.group ?? r.where}</span></span>
                <span className="code" style={{ fontSize: 10.5, color: "var(--ink-3)" }}>{pending.busy(`route:${r.id}`) ? "Switching…" : price(r)}</span>
              </button>
            ))}
          </div>
        )}
        <div className="in">
          <textarea ref={ta} data-composer value={text} rows={1} aria-label="Message to the agent" placeholder={mode.placeholder}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); void send(e.metaKey || e.ctrlKey); }
            }} />
          <div className="btns">
            {mode.steer && <button type="button" className="btn sx-steer-btn" onClick={() => void send(true)} disabled={!text.trim() || pending.busy("steer") || pending.busy("send")} aria-busy={pending.busy("steer") || undefined}>{pending.busy("steer") ? "Steering…" : "Steer now"}</button>}
            {streaming && <button type="button" className="btn sx-stop-btn" onClick={() => void stop()} disabled={pending.busy("stop")} aria-busy={pending.busy("stop") || undefined}>{pending.busy("stop") ? "Stopping…" : "Stop"} <kbd>esc</kbd></button>}
            <button type="button" className="btn fill" onClick={() => void send(false)} disabled={!text.trim() || pending.busy("send") || pending.busy("steer")} aria-busy={pending.busy("send") || undefined}>{pending.busy("send") ? (streaming ? "Queueing…" : "Sending…") : streaming ? "Queue" : "Send"} <kbd>⏎</kbd></button>
          </div>
        </div>
        <SessionWorkingLine sessionId={summary.id} startedAt={summary.started_at} streaming={summary.status === "streaming" || summary.status === "starting"} />
      </section>
    );
  },
  (a, b) =>
    a.summary === b.summary &&
    a.routes === b.routes &&
    a.route === b.route &&
    (a.log?.counts.user_prompt ?? 0) === (b.log?.counts.user_prompt ?? 0) &&
    sameTurnCosts(a.log?.turns, b.log?.turns),
);

// ---- readout: the right panel, two tabs ------------------------------------------------------------------------------
const TAB_ID: Record<RightTab, string> = { session: "sx-tab-session", context: "sx-tab-context" };
const TAB_PANEL: Record<RightTab, string> = { session: "sx-tabpanel-session", context: "sx-tabpanel-context" };

/** The right panel (`308px` on desktop): the Session tab (context dial, this turn, effort, money, changes, plan, events)
 *  and the Context tab (the core sample in full). */
const Readout = memo(function Readout({ summary, log: given, hist }: { summary: SessionRow; log: SessionState | undefined; hist: History | undefined }) {
  // An ended session may have no stored events: the readout still works from the summary and turn records.
  const empty = useMemo(() => initSession(summary.id), [summary.id]);
  const log = given ?? empty;
  const settled = !!given || hist === "none" || hist === "error" || isEnded(summary);
  const { tab, shown, focus } = useRightPanel();
  const width = useWindowWidth();
  const agents = useStoreSel((c) => c.agents);
  const tabs = useRef<Partial<Record<RightTab, HTMLButtonElement | null>>>({});
  // the context bar asked for the Context tab: it gets the focus
  const asked = useRef(focus);
  useEffect(() => { if (focus !== asked.current) { asked.current = focus; tabs.current.context?.focus({ preventScroll: true }); } }, [focus]);
  // the bar above the transcript draws the open panel's core; leaving the tab (or the session) hands it back
  useEffect(() => { if (tab !== "context" || !shown) setPanelView(summary.id, null); }, [tab, shown, summary.id]);
  useEffect(() => () => setPanelView(summary.id, null), [summary.id]);
  const onView = useCallback((v: PanelView | null) => setPanelView(summary.id, v), [summary.id]);
  const pv = usePanelView(summary.id);
  if (!shown) return null;
  const ctx = tab === "context";
  const pick = (t: RightTab) => { rightPanel.setTab(t); tabs.current[t]?.focus({ preventScroll: true }); };
  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "Escape" && ctx && !e.defaultPrevented) { e.preventDefault(); e.stopPropagation(); pick("session"); }
  };
  const isSheet = width <= 900;
  const size = log.context?.size ?? summary.context?.size ?? null;
  // the tab's figure is the bar's: the open panel's own core while it is open, the session's usage otherwise
  const p = ctx && pv && pv.max > 0 ? Math.round(pct(pv.total, pv.max)) : size ? Math.round(pct(log.context?.used ?? summary.context?.used ?? 0, size)) : null;
  const panel = (
    <aside className={`sx-readout${ctx ? " ctx" : ""}`} aria-label="Readout" onKeyDown={onKey} data-testid="readout">
      <div className="sx-tabs-bar">
        <div className="sx-tabs" role="tablist" aria-label="Side panel">
          {(["session", "context"] as const).map((t) => (
            <button key={t} ref={(el) => { tabs.current[t] = el; }} type="button" role="tab" id={TAB_ID[t]} aria-selected={tab === t} aria-controls={TAB_PANEL[t]} tabIndex={tab === t ? 0 : -1}
              onClick={() => pick(t)} onKeyDown={(e) => { const n = tabForKey(e.key, tab); if (n) { e.preventDefault(); pick(n); } }}>
              {t === "session" ? "Session" : <>Context{p != null && <span className="pc">{p}%</span>}</>}
            </button>
          ))}
        </div>
        {!isSheet && (
          <button type="button" className="sx-ib sx-rd-close" aria-label="Close readout" title="Hide details" onClick={() => rightPanel.toggleShown()}>
            <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
              <path d="M4 4l8 8M12 4l-8 8" strokeLinecap="round" />
            </svg>
          </button>
        )}
      </div>
      {ctx ? (
        <div role="tabpanel" id={TAB_PANEL.context} aria-labelledby={TAB_ID.context} className="sx-tp ctx">
          <CorePanel id={summary.id} who={displayOf(agents, summary.agent)} fallbackMax={size} onView={onView} panelId={`ctx-panel-${summary.id}`} />
        </div>
      ) : (
        <div role="tabpanel" id={TAB_PANEL.session} aria-labelledby={TAB_ID.session} className="sx-tp">
          {!settled ? <ReadoutSkeleton /> : (
            <>
              <ContextSec summary={summary} log={log} />
              <TurnSec summary={summary} log={log} />
              <MoneySec summary={summary} log={log} />
              <ChangesSec summary={summary} log={log} />
              {log.plan.length > 0 && <PlanSec log={log} />}
              <EventsSec log={log} summary={summary} recorded={!!given} />
            </>
          )}
        </div>
      )}
    </aside>
  );
  return isSheet ? <PickerSheet title="Session details" close={() => rightPanel.toggleShown()}>{panel}</PickerSheet> : panel;
});

/** The cache, on the shared clock: `text(left ms | null)` re-renders its reader only when it changes, and the clock
 *  ticks for it only while the cache is hot. Only a model call that reported cache use renews the cache, and only for a
 *  provider whose cache lifetime is known. */
function useCacheText(ttlMs: number | null, startMs: number, cacheT: number | null, ended: boolean, text: (left: number | null) => string): string {
  const leftAt = (now: number) => (ended ? null : cacheLeftMs(ttlMs, startMs, cacheT, now));
  return useClockText((now) => text(leftAt(now)), 1000, (leftAt(Date.now()) ?? 0) > 0);
}

function CacheMark({ ttlMs, startMs, cacheT, ended }: { ttlMs: number | null; startMs: number; cacheT: number | null; ended: boolean }) {
  const hot = useCacheText(ttlMs, startMs, cacheT, ended, (left) => (left != null && left > 0 ? "hot" : "")) === "hot";
  return <span className={`lbl${hot ? " hot" : ""}`}>{ended ? "Ended" : hot ? "Hot" : ""}</span>;
}

/** The countdown of the reported lifetime; "TTL not reported" when a call used the cache but none reported the lifetime
 *  of its writes (no provider's lifetime is assumed). */
function CacheLeft({ ttlMs, startMs, cacheT, ended }: { ttlMs: number | null; startMs: number; cacheT: number | null; ended: boolean }) {
  const unknown = ttlMs == null && cacheT != null && !ended;
  return <b className="g">{useCacheText(ttlMs, startMs, cacheT, ended, (left) => (left == null ? (unknown ? "TTL not reported" : "–") : left > 0 ? `hot · ~${mmss(left / 1000)}` : "expired"))}</b>;
}

function SessionRing({ pct: raw, compactAt }: { pct: number; compactAt: number | null }) {
  const p = Math.max(0, Math.min(100, Number.isFinite(raw) ? raw : 0));
  const cmp = compactAt != null ? Math.round(compactAt * 100) : null;
  const nearCompact = cmp != null && p >= cmp - 6;
  return (
    <svg className="sx-cring" width="70" height="70" viewBox="0 0 80 80" aria-hidden="true">
      <circle cx="40" cy="40" r="32" fill="none" stroke="var(--seg-off)" strokeWidth="5.5" />
      <circle cx="40" cy="40" r="32" fill="none" stroke="var(--line-2)" strokeWidth="1" strokeDasharray="2.4 3.4" opacity="0.55" />
      {p > 0 && (
        <circle
          cx="40"
          cy="40"
          r="32"
          fill="none"
          stroke={nearCompact ? "var(--attn)" : "var(--cache)"}
          strokeWidth="5.5"
          strokeLinecap="round"
          pathLength="100"
          strokeDasharray={`${p} ${100 - p}`}
          transform="rotate(-90 40 40)"
        />
      )}
      {cmp != null && (
        <circle
          cx="40"
          cy="40"
          r="32"
          fill="none"
          stroke="var(--attn)"
          strokeWidth="9.5"
          pathLength="100"
          strokeDasharray="1.2 98.8"
          strokeDashoffset={-(cmp - 0.6)}
          transform="rotate(-90 40 40)"
        />
      )}
    </svg>
  );
}

/** Memoised on what it reads: the context, the cache and the summary (a streamed chunk changes none of them). */
const ContextSec = memo(function ContextSec({ summary, log }: { summary: SessionRow; log: SessionState }) {
  const size = log.context?.size ?? summary.context?.size ?? null;
  const used = log.context?.used ?? summary.context?.used ?? 0;
  const ended = isEnded(summary);
  const p = pct(used, size);
  // the one cache rule (state/coreSample fitCache): only a figure that fits the context shown
  const cache = fitCache(log.cacheRead, used);
  const startMs = Date.parse(summary.started_at);
  // the same compaction point as the context bar and the Context window (never a guess)
  const compactAt = sessionCompactShare(summary.context, log.compactAt);
  return (
    <div className="sx-sec">
      <div className="sx-sh"><span className="sh-t">Context</span><CacheMark ttlMs={log.cacheTtlMs} startMs={startMs} cacheT={log.cacheT} ended={ended} /></div>
      <div className="sx-ctxg">
        <div className="sx-cring-box">
          <SessionRing pct={size ? p : 0} compactAt={compactAt} />
          <div className="sx-big">{size ? <>{Math.round(p)}<small>%</small></> : "–"}</div>
        </div>
        <div className="sx-ctx-kvs">
          <div className="sx-kv"><span>Used</span><b>{size ? `${tokens(used)} / ${tokens(size)}` : tokens(used)}</b></div>
          <div className="sx-kv"><span>From cache</span><b className="g">{cache != null ? tokens(cache) : "–"}</b></div>
          <div className="sx-kv"><span>Cache expires</span><CacheLeft ttlMs={log.cacheTtlMs} startMs={startMs} cacheT={log.cacheT} ended={ended} /></div>
          <div className="sx-kv"><span>Compacts at</span><b>{compactAt != null ? `${Math.round(compactAt * 100)}%` : "–"}</b></div>
        </div>
      </div>
    </div>
  );
}, (a, b) => a.summary === b.summary && a.log.context === b.log.context && a.log.cacheRead === b.log.cacheRead && a.log.cacheT === b.log.cacheT && a.log.cacheTtlMs === b.log.cacheTtlMs && a.log.compactAt === b.log.compactAt);

const TurnSec = memo(function TurnSec({ summary, log }: { summary: SessionRow; log: SessionState }) {
  const det = useSession(summary.id).data;
  const turn = log.turns[log.turns.length - 1];
  const ended = isEnded(summary);
  const live = log.open !== null && !ended;
  // With no stored events (an older session) the last recorded turn stands in for the live one.
  const rec = det?.turns[det.turns.length - 1];
  const inTok = turn?.usage.input ?? rec?.usage?.input ?? 0;
  // Out and Think count while the model writes (≈, an estimate) and take the agent's own numbers when it reports
  const lv = turn ? liveOf(log, turn) : null;
  const outTok = lv?.out ?? rec?.usage?.output ?? 0;
  const thinkTok = lv?.think ?? rec?.usage?.thought ?? 0;
  const est = !!lv?.estimated;
  const thinkEst = !!lv?.thinkEstimated;
  const rate = turn ? turnTokensPerSec(turn, log.lastT, log) : null;
  const first = turn && turn.firstChunkT != null ? Math.max(0, turn.firstChunkT - turn.startT) / 1000 : null;
  const sampleLen = turn?.samples.length ?? 0;
  const lastSample = sampleLen > 0 ? turn?.samples[sampleLen - 1] : undefined;
  const spark = useMemo(() => sparkPoints(turn, 68, 16), [turn?.n, sampleLen, lastSample?.t, lastSample?.out]);
  const [effortTier, setEffortTier] = useState<EffortTier>(() => {
    try {
      const v = localStorage.getItem(`muster-effort:${summary.id}`);
      if (v === "low" || v === "medium" || v === "high" || v === "xhigh") return v;
    } catch { /* ignore */ }
    return detectEffortTier(summary.route, summary.label, log.reasoningEffort);
  });
  useEffect(() => {
    const sync = (e?: Event) => {
      const ce = e as CustomEvent<{ sessionId: string; tier: EffortTier }> | undefined;
      if (ce?.detail?.sessionId === summary.id && ce.detail.tier) {
        setEffortTier(ce.detail.tier);
        return;
      }
      try {
        const v = localStorage.getItem(`muster-effort:${summary.id}`);
        if (v === "low" || v === "medium" || v === "high" || v === "xhigh") {
          setEffortTier(v);
          return;
        }
      } catch { /* ignore */ }
      setEffortTier(detectEffortTier(summary.route, summary.label, log.reasoningEffort));
    };
    sync();
    window.addEventListener("muster:effort", sync);
    return () => window.removeEventListener("muster:effort", sync);
  }, [summary.id, summary.route, summary.label, log.reasoningEffort]);
  const effortSpec = useMemo(() => effortSpecOf(summary.agent, effortTier), [summary.agent, effortTier]);
  const thinkShare = outTok > 0 ? Math.min(100, Math.round((thinkTok / outTok) * 100)) : 0;

  return (
    <div className="sx-sec">
      <div className="sx-sh">
        <span className="sh-t">{ended ? "Last turn" : "This turn"}</span>
        {live ? <span className="lv"><Led status="streaming" /><span className="lv-w">Live</span></span> : null}
      </div>
      <div className="sx-cells">
        <div><div className="v">{tokens(inTok)}</div><div className="ck">In</div></div>
        <div><div className="v" data-testid="turn-out" title={est ? "Estimated from what streamed; the agent's own count replaces it when it reports" : undefined}>{liveTokens(outTok, est)}</div><div className="ck">Out</div></div>
        <div><div className="v" data-testid="turn-think">{liveTokens(thinkTok, thinkEst)}</div><div className="ck">Think</div></div>
      </div>
      <div className="sx-turn-meta">
        <div className="sx-kv"><span>Speed</span>
          <span className="sx-spark">
            <svg width="68" height="16" viewBox="0 0 68 16" role="img" aria-label="Output speed over the turn">{spark ? <polyline points={spark} fill="none" stroke={live ? "var(--bar-live)" : "currentColor"} strokeWidth="1.6" /> : <path d="M0 13 L68 13" stroke="var(--line-2)" strokeWidth="1.5" />}</svg>
            <b data-testid="turn-rate">{liveRate(rate, est)}</b>
          </span>
        </div>
        <div className="sx-kv"><span>First token</span><b>{first != null ? `${first.toFixed(1)} s` : "–"}</b></div>
      </div>
      <div className="sx-effort-readout" data-tier={effortTier}>
        <div className="er-top">
          <span className="er-lbl">
            <EffortBars bars={effortSpec.bars} />
            <span className="er-name">Effort</span>
            <span className="er-sep" aria-hidden="true">·</span>
            <b>{effortSpec.shortLabel}</b>
          </span>
          <span className="er-ratio code">{thinkShare}% think</span>
        </div>
        <div className="er-bar" aria-hidden="true">
          <i className="th" style={{ width: `${thinkShare}%` }} />
        </div>
        <div className="er-sub">
          <span className="er-sub-k">Budget</span>
          <span className="er-budget code">{effortSpec.budgetLabel}</span>
        </div>
      </div>
    </div>
  );
});

/** Memoised: of the log it reads only the turns' cost figures. */
const MoneySec = memo(function MoneySec({ summary, log }: { summary: SessionRow; log: SessionState }) {
  const money = useStoreSel((c) => c.money);
  const det = useSession(summary.id).data;
  const turn = log.turns[log.turns.length - 1];
  const ended = isEnded(summary);
  const rec = det?.turns[det.turns.length - 1];
  const turnApi = turn?.costUsd ?? (rec?.cost ? (summary.billing === "metered" ? rec.cost.charged_usd : rec.cost.est_usd) : null);
  const sessionEst = summary.cost?.est_usd ?? log.turns.reduce((a, t) => a + (t.costUsd ?? 0), 0);
  const wins = sessionWindows(money?.plan_windows ?? [], summary.agent, summary.account);
  const has5 = wins.some((w) => /^5-hour/i.test(w.window));
  const resets = (iso: string | number | null | undefined) => {
    const d = resetDate(iso);
    if (!d) return "";
    const diff = d.getTime() - Date.now();
    return diff < 22 * 3600e3 ? `${pad2(d.getHours())}:${pad2(d.getMinutes())}` : d.toLocaleDateString("en-US", { weekday: "short" }) + ` ${pad2(d.getHours())}:${pad2(d.getMinutes())}`;
  };
  return (
    <div className="sx-sec">
      <div className="sx-sh"><span className="sh-t">Money</span><Chip billing={summary.billing} /></div>
      {(() => {
        const c = chargedLine(summary.billing, summary.cost);
        return (
          <div className="sx-money">
            <span className="v">{c.usd != null ? usd(c.usd) : "–"}</span>
            <span>{c.note}</span>
          </div>
        );
      })()}
      <div className="sx-kv2">
        <div className="sx-kv"><span>{ended ? "API value, last turn" : "API value, this turn"}</span><b>{turnApi != null ? usd(turnApi, true) : "–"}</b></div>
        <div className="sx-kv"><span>API value, session</span><b>{usd(sessionEst, true)}</b></div>
      </div>
      {wins.map((w) => (
        <div className="sx-mrow" key={w.window} style={{ marginTop: 6 }}>
          <span className="wname" title={w.window}>{w.window}</span>
          <Meter pct={w.used_pct} label={`${w.window} ${Math.round(w.used_pct)} percent used`} />
          <span className="v"><b>{Math.round(w.used_pct)}%</b>{resets(w.resets_at) ? ` · ${resets(w.resets_at)}` : ""}</span>
        </div>
      ))}
      {wins.length > 0 && !has5 && <div className="sx-fine">5 hours not reported</div>}
      <div className="sx-fine">~ estimate from price table · ledger charged</div>
    </div>
  );
}, (a, b) => a.summary === b.summary && sameTurnCosts(a.log.turns, b.log.turns));

/** Memoised: of the log it reads only the changes key and the open turn. */
const ChangesSec = memo(function ChangesSec({ summary, log }: { summary: SessionRow; log: SessionState }) {
  const { say } = useStoreActions();
  const pendingUndo = usePending();
  // Refetch when a turn completes or a file diff arrives; the end-of-turn snapshot can land a moment after turn_end,
  // so a completed turn the record does not have yet is asked for again a few times.
  const key = changesKey(log);
  const done = log.turns.filter((t) => t.endT != null).length;
  const [tick, setTick] = useState(0);
  const { data, error, reload } = useAsync(() => api.changes(summary.id), [summary.id, key, tick]);
  const behind = log.open === null && done > 0 && (data?.turns.length ?? 0) < done;
  useEffect(() => {
    if (!changesRetryDue(behind, tick, summary.ended_at)) return;
    const t = setTimeout(() => setTick((x) => x + 1), 1500);
    return () => clearTimeout(t);
  }, [behind, tick, data]);
  useEffect(() => { setTick(0); }, [key]);
  // A shell edit leaves no structured diff, so the snapshot record is read beside the log; one selector, shared with Cmd-Z.
  // A failed read picks nothing: the log alone could name an older turn than the shell-only one it missed.
  const pick = pickUndo(log.turns, error || !data ? null : data.turns);
  const unreadable = pick.kind === "unreadable" && !!error;
  const latest = pick.kind === "ok" ? pick.undoable : null;
  const files = latest?.files ?? {};
  const turn: { n: number } | null = latest;
  const [open, setOpen] = useState<{ turn: number; path: string } | null>(null);
  const paths = Object.keys(files);
  const totalFiles = data?.session.files ?? 0;
  // Undoing it would also revert other sessions' work in this tree: said before the button is pressed, and asked again.
  const agents = useStoreSel((c) => c.agents);
  const snap = turn ? data?.turns.find((t) => t.n === turn.n) : undefined;
  const note = sharedNote(snap?.shared, (a) => displayOf(agents, a));
  const undo = async (confirm: string[]) => {
    if (!turn) return;
    await pendingUndo.run("undo", async () => {
      try { const r = await api.undo(summary.id, turn.n, confirm); say(undoToast(latest!, r.redo_ref)); } catch (e) { say(errText(e)); }
      // read again: the tree changed, or another session's turn came in meanwhile (a refusal names it)
      reload();
    });
  };
  return (
    <div className="sx-sec">
      <div className="sx-sh"><span className="sh-t">Changes</span><span className="sh-m">{paths.length} file{paths.length === 1 ? "" : "s"}</span></div>
      {turn && paths.length > 0 ? (
        <>
          <div className="sx-files">
            {paths.map((p) => {
              const f = files[p];
              return <div className="sx-file" key={p}><span className="sx-file-nm" title={p}>{p.split(/[\\/]/).pop()}</span><span className="sx-file-diff"><span className="plus">+{f.added}</span>{f.removed ? <> <span className="minus">−{f.removed}</span></> : null}</span></div>;
            })}
          </div>
          {note && <p className="sx-undo-note" role="note" id={`sx-undo-note-${summary.id}`}>{note}</p>}
          <div className="sx-acts2">
            <UndoTurn n={turn.n} note={note} noteId={`sx-undo-note-${summary.id}`} confirm={snap?.confirm} busy={pendingUndo.busy("undo")} onUndo={(c) => void undo(c)} />
            <button type="button" className="btn sm" onClick={() => setOpen({ turn: turn.n, path: paths[0] })}>Open diff</button>
          </div>
          <div className="sx-fine">Session · {totalFiles} file{totalFiles === 1 ? "" : "s"} <span className="plus">+{data?.session.added ?? 0}</span> <span className="minus">−{data?.session.removed ?? 0}</span></div>
        </>
      ) : <div className="sx-kv"><span>{unreadable ? UNREADABLE_TOAST.replace("; nothing was undone", "") + "." : "No file changes yet."}</span></div>}
      {open && <DiffDialog session={summary.id} turn={open.turn} path={open.path} onClose={() => setOpen(null)} />}
    </div>
  );
}, (a, b) => a.summary === b.summary && sameChanges(a.log, b.log));

const PlanSec = memo(function PlanSec({ log }: { log: SessionState }) {
  const done = log.plan.filter((p) => p.status === "done").length;
  return (
    <div className="sx-sec">
      <div className="sx-sh"><span className="sh-t">Plan</span><span className="sh-m">{done} of {log.plan.length}</span></div>
      <div className="sx-plan">
        {log.plan.map((p, i) => (
          <Fragment key={i}>
            {p.status === "done" ? <span className="pmk done" aria-label="done"><svg width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true"><path d="M1.5 6.5 4.8 9.5 10.5 2.5" /></svg></span>
              : p.status === "running" ? <span className="pmk run" aria-label="running"><i className="sx-led" aria-hidden="true" /></span>
              : <span className="pmk pend" aria-label="pending"><i className="sx-led off" aria-hidden="true" /></span>}
            <span className={p.status === "done" ? "done" : p.status === "running" ? "run" : undefined}>{p.text}</span>
          </Fragment>
        ))}
      </div>
    </div>
  );
}, (a, b) => a.log.plan === b.log.plan);

const EventsSec = memo(function EventsSec({ log, summary, recorded }: { log: SessionState; summary: SessionRow; recorded: boolean }) {
  // The counts move with every streamed event; while the section is folded only its total is drawn.
  const [open, setOpen] = useState(false);
  let total = 0;
  for (const k in log.counts) total += log.counts[k];
  return (
    <details className="sx-sec sx-ev" onToggle={(e) => setOpen(e.currentTarget.open)}>
      <summary className="sx-sh">
        <span className="ev-t">
          <svg className="chev" width="11" height="11" viewBox="0 0 12 12" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true"><path d="M4 2.5 7.5 6 4 9.5" /></svg>
          <span className="sh-t">Events</span>
        </span>
        <span className="sh-m code">{COUNT.format(total)}</span>
      </summary>
      {!recorded && <div className="sx-fine">No events were recorded for this session.</div>}
      {open && <div className="sx-ev-grid">{Object.entries(log.counts).sort((a, b) => b[1] - a[1]).map(([k, n]) => <div className="sx-kv" key={k}><span className="code" style={{ fontSize: 11 }}>{k}</span><b>{COUNT.format(n)}</b></div>)}</div>}
      {recorded && isEnded(summary) && <div className="code sx-fine" style={{ overflowWrap: "anywhere" }}>muster sessions show {summary.id.slice(0, 8)}</div>}
    </details>
  );
});
