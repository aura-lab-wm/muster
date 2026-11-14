import type { ReactNode } from "react";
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
  search?: boolean;
  meta?: string;
  permission?: "bypass" | "ask" | null;
  newSession?: boolean;
  extra?: ReactNode;
}) {
  const active: Screen = p.screen === "start" ? "sessions" : p.screen;
  return (
    <header className="chrome">
      <a className="brand" href={href("sessions")} aria-label="aura-ai, sessions">
        <img src={markUrl} alt="" />
        <b>aura<i>·</i>ai</b>
      </a>
      <nav style={{ display: "flex" }} aria-label="Screens">
        {NAV.map((n) => (
          <a key={n.id} className={`nv${active === n.id ? " on" : ""}`} href={href(n.id)} aria-current={active === n.id ? "page" : undefined}>{n.label}</a>
        ))}
      </nav>
      {p.search ? (
        <button className="search" onClick={p.onPalette} aria-label="Search sessions, switch route, run a command">
          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true"><circle cx="11" cy="11" r="7" /><path d="m20 20-3.5-3.5" /></svg>
          <span>Search sessions, switch route, run a command</span>
          <kbd>⌘K</kbd>
        </button>
      ) : (
        <div style={{ flex: 1 }} />
      )}
      {p.meta && <span className="meta">{p.meta}</span>}
      {p.permission && (
        <span className={`bypass ${p.permission}`}><i aria-hidden="true" />{p.permission === "bypass" ? "Bypass" : "Ask"}</span>
      )}
      {p.extra}
      <button className="theme" onClick={p.onTheme} aria-label={p.theme === "dark" ? "Switch to light theme" : "Switch to dark theme"} title="Light / dark">
        {p.theme === "dark" ? (
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true"><circle cx="12" cy="12" r="4" /><path d="M12 2v2M12 20v2M4.9 4.9l1.4 1.4M17.7 17.7l1.4 1.4M2 12h2M20 12h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4" /></svg>
        ) : (
          <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true"><path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8z" /></svg>
        )}
      </button>
      {p.newSession !== false && (
        <button className="bt go" onClick={() => go("start")}>New session <kbd>⌘T</kbd></button>
      )}
    </header>
  );
}
