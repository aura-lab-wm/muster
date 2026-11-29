import { memo, useCallback, useEffect, useRef, useState, useSyncExternalStore, type KeyboardEvent as ReactKeyboardEvent, type ReactNode } from "react";
import type { Weekly } from "../state/weekly";
import {
  DEFAULT_APPEARANCE,
  getAppearance,
  setDensity,
  setTextSize,
  setThemeMode,
  subscribeAppearance,
  type Density,
  type TextSize,
  type ThemeMode,
} from "../state/appearance";
import { Charged } from "./Charged";
import { useEscape, useExit } from "./overlay";
import markUrl from "../assets/aura-mark-on-chrome.svg";
import { go, href, type Screen } from "../route";
import { preloadScreen } from "../screens/lazy";
import type { UpdateStatusDoc } from "../api/types";
import type { Theme } from "../theme";

const NAV: { id: Screen; label: string }[] = [
  { id: "sessions", label: "Sessions" },
  { id: "routes", label: "Routes" },
  { id: "fleet", label: "Fleet" },
  { id: "money", label: "Money" },
  { id: "doctor", label: "Doctor" },
  { id: "setup", label: "Accounts" },
];

const THEMES: { id: ThemeMode; label: string }[] = [
  { id: "system", label: "System" },
  { id: "light", label: "Light" },
  { id: "dark", label: "Dark" },
];

const DENSITIES: { id: Density; label: string }[] = [
  { id: "comfortable", label: "Comfortable" },
  { id: "compact", label: "Compact" },
];

const TEXT_SIZES: { id: TextSize; label: string }[] = [
  { id: "small", label: "Small" },
  { id: "default", label: "Default" },
  { id: "large", label: "Large" },
];

function useRadioKeys<T extends string>(options: { id: T }[], value: T, onChange: (next: T) => void) {
  const rowRef = useRef<HTMLDivElement>(null);
  const onKey = (e: ReactKeyboardEvent<HTMLDivElement>) => {
    const dir = e.key === "ArrowRight" || e.key === "ArrowDown" ? 1 : e.key === "ArrowLeft" || e.key === "ArrowUp" ? -1 : 0;
    if (!dir) return;
    e.preventDefault();
    const idx = Math.max(0, options.findIndex((o) => o.id === value));
    const nextIdx = (idx + dir + options.length) % options.length;
    onChange(options[nextIdx].id);
    const btns = rowRef.current?.querySelectorAll<HTMLButtonElement>('[role="radio"]');
    btns?.[nextIdx]?.focus({ preventScroll: true });
  };
  return { rowRef, onKey };
}

function ThemeRow({
  value,
  onChange,
  firstRef,
}: {
  value: ThemeMode;
  onChange: (next: ThemeMode) => void;
  firstRef?: React.RefObject<HTMLButtonElement>;
}) {
  const { rowRef, onKey } = useRadioKeys(THEMES, value, onChange);
  return (
    <div className="ap-grp">
      <div className="ap-lbl">Theme</div>
      <div ref={rowRef} className="ap-themes" role="radiogroup" aria-label="Theme" onKeyDown={onKey}>
        {THEMES.map((o) => {
          const checked = o.id === value;
          return (
            <button
              key={o.id}
              ref={checked ? firstRef : undefined}
              type="button"
              role="radio"
              aria-checked={checked}
              tabIndex={checked ? 0 : -1}
              className={`ap-theme-card${checked ? " on" : ""}`}
              onClick={() => onChange(o.id)}
            >
              <span className={`ap-preview ${o.id}`} aria-hidden="true">
                <span className="ap-prev-top" />
                <span className="ap-prev-card">
                  <span className="ap-prev-bar" />
                </span>
              </span>
              <span>{o.label}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
}

function RadioRow<T extends string>({
  label,
  options,
  value,
  onChange,
}: {
  label: string;
  options: { id: T; label: string }[];
  value: T;
  onChange: (next: T) => void;
}) {
  const { rowRef, onKey } = useRadioKeys(options, value, onChange);
  return (
    <div className="ap-grp">
      <div className="ap-lbl">{label}</div>
      <div ref={rowRef} className="ap-seg" role="radiogroup" aria-label={label} onKeyDown={onKey}>
        {options.map((o) => {
          const checked = o.id === value;
          return (
            <button
              key={o.id}
              type="button"
              role="radio"
              aria-checked={checked}
              tabIndex={checked ? 0 : -1}
              className={checked ? "on" : undefined}
              onClick={() => onChange(o.id)}
            >
              {o.label}
            </button>
          );
        })}
      </div>
    </div>
  );
}

/** Signature dashed-ring dial echoing the AURA circuit mark; core reflects System / Light / Dark. */
function AppearanceGlyph({ mode }: { mode: ThemeMode }) {
  return (
    <svg width="16" height="16" viewBox="0 0 18 18" fill="none" aria-hidden="true">
      <circle cx="9" cy="9" r="7" stroke="currentColor" strokeWidth="1.4" strokeDasharray="2.7 1.9" opacity="0.85" />
      {mode === "dark" && <path d="M11.6 10.6A3.6 3.6 0 0 1 7.4 6.4a3.6 3.6 0 1 0 4.2 4.2Z" fill="currentColor" />}
      {mode === "light" && <circle cx="9" cy="9" r="3.1" fill="currentColor" />}
      {mode === "system" && (
        <>
          <circle cx="9" cy="9" r="3.2" stroke="currentColor" strokeWidth="1.3" />
          <path d="M9 5.8a3.2 3.2 0 0 1 0 6.4V5.8Z" fill="currentColor" />
        </>
      )}
    </svg>
  );
}

function AppearanceControl() {
  const appearance = useSyncExternalStore(subscribeAppearance, getAppearance, () => DEFAULT_APPEARANCE);
  const [open, setOpen] = useState(false);
  const shown = useExit(open ? true : null);
  const wrapRef = useRef<HTMLDivElement>(null);
  const btnRef = useRef<HTMLButtonElement>(null);
  const activeThemeRef = useRef<HTMLButtonElement>(null);

  const close = useCallback((returnFocus: boolean) => {
    setOpen(false);
    if (returnFocus) btnRef.current?.focus({ preventScroll: true });
  }, []);

  useEscape(open, () => close(true));

  useEffect(() => {
    if (!open) return;
    activeThemeRef.current?.focus({ preventScroll: true });
    const onPointer = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) close(false);
    };
    document.addEventListener("mousedown", onPointer);
    return () => document.removeEventListener("mousedown", onPointer);
  }, [open, close]);

  return (
    <div
      ref={wrapRef}
      className="chrome-pop"
      onBlur={(e) => {
        if (open && wrapRef.current && e.relatedTarget && !wrapRef.current.contains(e.relatedTarget as Node)) {
          close(false);
        }
      }}
    >
      <button
        ref={btnRef}
        type="button"
        className="theme"
        aria-label="Appearance"
        title="Appearance"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={shown.value ? "aura-appearance" : undefined}
        onClick={() => (open ? close(true) : setOpen(true))}
      >
        <AppearanceGlyph mode={appearance.theme} />
      </button>
      {shown.value && (
        <div
          id="aura-appearance"
          role="dialog"
          aria-label="Appearance"
          className={`app-pop${shown.leaving ? " leaving" : ""}`}
        >
          <div className="ap-hd">
            <span>Appearance</span>
            <span className="ap-trace" aria-hidden="true" />
          </div>
          <ThemeRow value={appearance.theme} onChange={setThemeMode} firstRef={activeThemeRef} />
          <RadioRow label="Density" options={DENSITIES} value={appearance.density} onChange={setDensity} />
          <RadioRow label="Text size" options={TEXT_SIZES} value={appearance.text} onChange={setTextSize} />
        </div>
      )}
    </div>
  );
}

/** Memoised: the shell around it renders for every session change, the bar only when what it shows moved. A link
 *  under the pointer or focus starts its screen's code download, so the click finds it already there. */
export const Chrome = memo(function Chrome(p: {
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
  updateAvailable?: { version: string; status: UpdateStatusDoc["status"] } | null;
  platform?: string;
  extra?: ReactNode;
}) {
  const active: Screen = p.screen === "start" ? "sessions" : p.screen;
  const isWin = p.platform
    ? /^win/i.test(p.platform)
    : typeof navigator !== "undefined" && /\bwin/i.test(navigator.platform || navigator.userAgent || "");
  const cmdK = isWin ? "Ctrl+K" : "⌘K";
  const cmdT = isWin ? "Ctrl+T" : "⌘T";
  return (
    <header className="chrome">
      <div className="chrome-left">
        <a className="brand" href={href("sessions")} aria-label="Partita, sessions">
          <img src={markUrl} alt="" />
          <span className="brand-word">Partita</span>
        </a>
        <span className="chrome-trace" aria-hidden="true" />
        <nav className="nav" aria-label="Screens">
          {NAV.map((n) => (
            <a
              key={n.id}
              className={active === n.id ? "on" : undefined}
              href={href(n.id)}
              aria-current={active === n.id ? "page" : undefined}
              onPointerEnter={() => preloadScreen(n.id)}
              onFocus={() => preloadScreen(n.id)}
              onPointerDown={() => preloadScreen(n.id)}
            >
              {n.label}
            </a>
          ))}
        </nav>
      </div>
      <button type="button" className="search" onClick={p.onPalette} aria-label="Search sessions, switch route, run a command">
        <svg width="13.5" height="13.5" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="1.6" aria-hidden="true"><circle cx="7" cy="7" r="4.5" /><path d="M10.5 10.5 14 14" strokeLinecap="round" /></svg>
        <span>Search or run command…</span>
        <kbd>{cmdK}</kbd>
      </button>
      <div className="chrome-right">
        {p.status ? (
          <div className="crumb chrome-reconnect" role="status"><i className="reconn-dot" aria-hidden="true" />{p.status}</div>
        ) : (
          <div className="crumb" title={p.folder}>
            {p.folder ? <><b>{p.folder}</b>{p.branch ? <span className="br">{` · ${p.branch}`}</span> : ""}</> : null}
          </div>
        )}
        {(p.cash || p.permission) && (
          <div className="chrome-status">
            {p.cash && (
              <div className="cash">
                <b><Charged text={p.cash.today} note={p.cash.todayNote} /></b> today
                {p.cash.week && (
                  <>
                    {" · "}
                    <span title={p.cash.week.notReportedFor ? `${p.cash.week.provider} plan: not reported for ${p.cash.week.notReportedFor}` : `${p.cash.week.provider} plan for ${p.cash.week.account ?? "this account"}, all models, this week`}>
                      {p.cash.week.pct == null ? <>week <em className="nr">not reported</em></> : <>week <b>{Math.round(p.cash.week.pct)}%</b></>}
                      {p.cash.week.stale && <em className="stale"> stale</em>}
                    </span>
                  </>
                )}
              </div>
            )}
            {p.permission && (
              <span className={`bypass ${p.permission}`}><i aria-hidden="true" />{p.permission === "bypass" ? "Bypass" : "Ask"}</span>
            )}
          </div>
        )}
        {p.updateAvailable && (() => {
          const raw = p.updateAvailable.version.trim();
          const ver = raw ? (raw.startsWith("v") ? raw : `v${raw}`) : "";
          const ready = p.updateAvailable.status === "ready_to_restart";
          const downloading = p.updateAvailable.status === "downloading";
          const label = ready
            ? (ver ? `Restart ${ver}` : "Restart to update")
            : downloading
              ? (ver ? `Downloading ${ver}` : "Downloading update")
              : (ver ? `Update ${ver}` : "Update available");
          const title = ready
            ? `Update ${ver || "ready"} is ready to restart`
            : downloading
              ? `Downloading update ${ver}`.trim()
              : `Update ${ver} available — open Setup & updates`.trim();
          return (
            <a
              className={`chrome-update${ready ? " is-ready" : ""}`}
              href={href("setup")}
              title={title}
              aria-label={title}
              onPointerEnter={() => preloadScreen("setup")}
              onFocus={() => preloadScreen("setup")}
              onPointerDown={() => preloadScreen("setup")}
            >
              <i className="upd-dot" aria-hidden="true" />
              <span>{label}</span>
            </a>
          );
        })()}
        {p.extra}
        <AppearanceControl />
        {p.newSession !== false && (
          <button
            type="button"
            className="btn fill chrome-new"
            aria-label="New session"
            title={`New session (${cmdT})`}
            onClick={() => go("start")}
          >
            <svg width="12" height="12" viewBox="0 0 16 16" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" aria-hidden="true">
              <path d="M8 3v10M3 8h10" />
            </svg>
            <span>New</span>
            <kbd>{cmdT}</kbd>
          </button>
        )}
      </div>
    </header>
  );
});
