// The left rail (Quiet Instrument): brand, the six screens, the live sessions with their state, and a footer line.
// At phone width (<= 900px) it is a drawer: Chrome's menu button opens it, a link, the scrim or Esc closes it.
import { memo, useEffect, useMemo, useRef, useState } from "react";
import type { SessionRow } from "../state/store";
import { useStoreSel } from "../state/store";
import type { Weekly } from "../state/weekly";
import { displayOf, isEnded, modelOf, pct, tokens } from "../format";
import { href, type Screen } from "../route";
import { preloadScreen } from "../screens/lazy";
import { selectRequest } from "../state/inbox";
import { BrandIcon } from "./BrandIcon";
import { useEscape } from "./overlay";

export const NAV: { id: Screen; label: string }[] = [
  { id: "sessions", label: "Sessions" },
  { id: "start", label: "Start" },
  { id: "routes", label: "Routes" },
  { id: "fleet", label: "Fleet" },
  { id: "money", label: "Money" },
  { id: "doctor", label: "Doctor" },
];

/** The rail's words for a live session's state: lower-case mono, like the mock. */
export function railState(s: Pick<SessionRow, "status" | "needs_you">): { word: string; cls: "live" | "need" | "idle" } {
  if (s.needs_you || s.status === "waiting") return { word: "needs you", cls: "need" };
  if (s.status === "streaming" || s.status === "starting") return { word: "live", cls: "live" };
  return { word: "idle", cls: "idle" };
}

/** Brand mark: an A whose two legs (agent, provider) meet in a green node, with a green crossbar (model). */
function Mark() {
  return (
    <svg className="rail-mark" width="22" height="22" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <path d="M4.5 20 12 5.5 19.5 20" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
      <path d="M8.2 14.6h7.6" stroke="var(--accent)" strokeWidth="1.8" strokeLinecap="round" />
      <circle cx="12" cy="5.5" r="2.3" fill="var(--accent)" />
    </svg>
  );
}

/** The widest window that shows the rail as a drawer (chrome.css uses the same 900px). */
export const PHONE_MAX = 900;
const PHONE_QUERY = `(max-width: ${PHONE_MAX}px)`;

/** Whether the window is phone width, following the window as it is resized. */
export function usePhone(): boolean {
  const [phone, setPhone] = useState(() => window.matchMedia(PHONE_QUERY).matches);
  useEffect(() => {
    const m = window.matchMedia(PHONE_QUERY);
    const on = () => setPhone(m.matches);
    on();
    m.addEventListener("change", on);
    return () => m.removeEventListener("change", on);
  }, []);
  return phone;
}

/** The drawer is shown only at phone width: a drawer left open when the window grows is closed, and its scrim never exists. */
export const drawerShown = (drawer: boolean, phone: boolean): boolean => drawer && phone;

/** The menu button takes the focus back when the drawer closes, unless the palette opened (it takes the focus itself). */
export const returnsFocusToMenu = (wasOpen: boolean, open: boolean, paletteOpen: boolean): boolean => wasOpen && !open && !paletteOpen;

/** Ended sessions the rail shows before "Show all". */
export const EARLIER_SHOWN = 8;

/** The ended sessions, newest end first (a session with no end time goes last), for the rail's Earlier group. */
export function earlierSessions<T extends Pick<SessionRow, "status" | "ended_at" | "started_at">>(rows: readonly T[]): T[] {
  return rows.filter((s) => isEnded(s)).sort((a, b) => (b.ended_at ?? "").localeCompare(a.ended_at ?? "") || b.started_at.localeCompare(a.started_at));
}

const Item = memo(function Item({ s, name, on, ended }: { s: SessionRow; name: string; on: boolean; ended?: boolean }) {
  const { word, cls }: { word: string; cls: string } = ended ? { word: "ended", cls: "ended" } : railState(s);
  const model = modelOf(s);
  const size = s.context?.size ? tokens(s.context.size) : null;
  const used = s.context ? Math.round(pct(s.context.used, s.context.size ?? null)) : null;
  return (
    <a href={href("sessions", s.id)} className={`si ${cls}${on ? " on" : ""}`} aria-current={on ? "true" : undefined}
      aria-label={`${name}, ${model}, ${word}${s.title ? `, ${s.title}` : ""}`} title={s.title ?? undefined}
      onClick={() => selectRequest({ session: s.id })}>
      <span className="gl"><BrandIcon kind="agent" id={s.agent} name={name} size={16} /></span>
      <span className="nm">{name}</span>
      <span className={`rs ${cls}`}>{word}</span>
      {s.title && <span className="ttl">{s.title}</span>}
      <span className="sub">{model}{size ? ` [${size}]` : ""}{used != null && s.context?.size ? ` · ${used}%` : ""}</span>
    </a>
  );
});

/** Memoised: it renders for a change of the session list, the screen, the drawer or the footer figures only. */
export const Rail = memo(function Rail(p: {
  screen: Screen;
  /** The session the Sessions screen shows (selected row). */
  currentId: string | null;
  open: boolean;
  onClose: () => void;
  conn: boolean;
  week: Weekly | null;
}) {
  const sessions = useStoreSel((c) => c.sessions);
  const agents = useStoreSel((c) => c.agents);
  const live = sessions.filter((s) => !isEnded(s));
  const ended = useMemo(() => earlierSessions(sessions), [sessions]);
  const [allEarlier, setAllEarlier] = useState(false);
  const earlier = allEarlier ? ended : ended.slice(0, EARLIER_SHOWN);
  const rail = useRef<HTMLElement>(null);
  useEscape(p.open, p.onClose);
  useEffect(() => {
    if (p.open) rail.current?.querySelector<HTMLElement>(".nav a")?.focus({ preventScroll: true });
  }, [p.open]);
  const w = p.week;
  return (
    <>
      <aside ref={rail} id="aura-rail" className={`rail${p.open ? " open" : ""}`} aria-label="Sidebar" onClick={(e) => { if ((e.target as HTMLElement).closest("a")) p.onClose(); }}>
        <a className="brand" href={href("sessions")} aria-label="aura-ai, sessions"><Mark /><span>aura<span className="brand-ai">ai</span></span></a>
        <nav className="nav" aria-label="Screens">
          {NAV.map((n) => (
            <a key={n.id} className={p.screen === n.id ? "on" : undefined} href={href(n.id)} aria-current={p.screen === n.id ? "page" : undefined}
              onPointerEnter={() => preloadScreen(n.id)} onFocus={() => preloadScreen(n.id)} onPointerDown={() => preloadScreen(n.id)}>{n.label}</a>
          ))}
        </nav>
        <div className="rh"><span>Live sessions</span><span>{live.length}</span></div>
        <div className="rail-live">
          <div role="list" aria-label="Live sessions">
            {live.length === 0 && <div className="rail-none">No live sessions.</div>}
            {live.map((s) => (
              <div role="listitem" key={s.id}><Item s={s} name={displayOf(agents, s.agent)} on={p.screen === "sessions" && s.id === p.currentId} /></div>
            ))}
          </div>
          {ended.length > 0 && (
            <>
              <div className="rh rh-earlier"><span>Earlier</span><span>{ended.length}</span></div>
              <div role="list" aria-label="Earlier sessions">
                {earlier.map((s) => (
                  <div role="listitem" key={s.id}><Item s={s} name={displayOf(agents, s.agent)} on={p.screen === "sessions" && s.id === p.currentId} ended /></div>
                ))}
              </div>
              {ended.length > EARLIER_SHOWN && (
                <button type="button" className="rail-more" aria-expanded={allEarlier} onClick={(e) => { e.stopPropagation(); setAllEarlier((v) => !v); }}>
                  {allEarlier ? "Show fewer" : `Show all ${ended.length}`}
                </button>
              )}
            </>
          )}
        </div>
        <div className="rail-foot" role="status">
          {/* the top bar says "reconnecting…" when the server is gone; the rail only confirms a live connection */}
          {p.conn && <span className="conn ok"><i aria-hidden="true" />connected</span>}
          {w && (
            <span className="plan" title={w.notReportedFor ? `${w.provider} plan: not reported for ${w.notReportedFor}` : `${w.provider} plan for ${w.account ?? "this account"}, all models, this week`}>
              {w.pct == null ? "plan window not reported" : <>plan · week <b>{Math.round(w.pct)}%</b>{w.stale ? " (stale)" : ""}</>}
            </span>
          )}
        </div>
      </aside>
      {p.open && <div className="rail-scrim" onClick={p.onClose} aria-hidden="true" />}
    </>
  );
});
