import type { ReactNode } from "react";
import type { Weekly } from "../state/weekly";
import { Charged } from "./Charged";
import markUrl from "../assets/aura-mark-on-chrome.svg";
import { go, href, type Screen } from "../route";
import type { Theme } from "../theme";

const NAV: { id: Screen; label: string }[] = [
  { id: "sessions", label: "Sessions" },
  { id: "routes", label: "Routes" },
  { id: "fleet", label: "Fleet" },
  { id: "money", label: "Money" },
  { id: "doctor", label: "Doctor" },
];

export function Chrome(p: {
  screen: Screen;
  theme: Theme;
  onTheme: () => void;
  onPalette: () => void;
  /** The working folder (already shortened) and its branch, shown in code type. */
  folder?: string;
  branch?: string | null;
  /** Shown instead of the folder, e.g. while the connection is down. */
  status?: string;
  /** "$X today · week N%": today's charged amount and the tightest weekly plan window. */
  cash?: { today: string; todayNote?: string | null; week: Weekly | null };
  permission?: "bypass" | "ask" | null;
  newSession?: boolean;
  extra?: ReactNode;
}) {
  const active: Screen = p.screen === "start" ? "sessions" : p.screen;
  return (
    <header className="chrome">
      <a className="brand" href={href("sessions")} aria-label="aura-ai, sessions">
        <img src={markUrl} alt="" />
        <span>aura<span className="brand-dot">·</span>ai</span>
      </a>
      <nav className="nav" aria-label="Screens">
        {NAV.map((n) => (
          <a key={n.id} className={active === n.id ? "on" : undefined} href={href(n.id)} aria-current={active === n.id ? "page" : undefined}>{n.label}</a>
        ))}
      </nav>
      <button type="button" className="search" onClick={p.onPalette} aria-label="Search sessions, switch route, run a command">
        <svg width="14" height="14" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.4" aria-hidden="true"><circle cx="7" cy="7" r="4.5" /><path d="M10.5 10.5 14 14" /></svg>
        <span>Search sessions, switch route, run a command</span>
        <kbd>⌘K</kbd>
      </button>
      {/* Always there, even empty: it takes the room the bar has left, so the search box keeps one size and place on
          every screen and for every session, whatever the folder, the cash or the buttons on the right. */}
      {p.status ? <div className="crumb" role="status">{p.status}</div> : <div className="crumb" title={p.folder}>{p.folder ? <><b>{p.folder}</b>{p.branch ? ` · ${p.branch}` : ""}</> : null}</div>}
      {p.cash && (
        <div className="cash"><b><Charged text={p.cash.today} note={p.cash.todayNote} /></b> today{p.cash.week && <> · <span title={p.cash.week.notReportedFor ? `${p.cash.week.provider} plan: not reported for ${p.cash.week.notReportedFor}` : `${p.cash.week.provider} plan for ${p.cash.week.account ?? "this account"}, all models, this week`}>{p.cash.week.pct == null ? <>week <em className="nr">not reported</em></> : <>week <b>{Math.round(p.cash.week.pct)}%</b></>}{p.cash.week.stale && <em className="stale"> stale</em>}</span></>}</div>
      )}
      {p.permission && (
        <span className={`bypass ${p.permission}`}><i aria-hidden="true" />{p.permission === "bypass" ? "Bypass" : "Ask"}</span>
      )}
      {p.extra}
      <button type="button" className="theme" onClick={p.onTheme} aria-label={p.theme === "dark" ? "Switch to light theme" : "Switch to dark theme"} title="Light / dark">
        {p.theme === "dark" ? (
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true"><circle cx="12" cy="12" r="4" /><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" /></svg>
        ) : (
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true"><path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z" /></svg>
        )}
      </button>
      {p.newSession !== false && (
        <button type="button" className="btn fill" onClick={() => go("start")}>New session <kbd>⌘T</kbd></button>
      )}
    </header>
  );
}
