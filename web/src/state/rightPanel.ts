// The session screen's right panel: which tab it shows (Session: today's readout; Context: the core sample in full),
// whether it is shown at all (the split-view button), how wide it is per display class, and when the earlier-sessions
// rail folds to make room. One small store, so the context bar (in the stage), the panel beside it and the rail agree.
// The tab is remembered in this browser; storage can be missing or throw (a private window, blocked site data), then
// nothing is remembered and the Session tab is the default.
import { useEffect, useState, useSyncExternalStore } from "react";
import type { PanelView } from "../screens/context/CorePanel";

export type RightTab = "session" | "context";
export const TABS: readonly RightTab[] = ["session", "context"];

const KEY = "aura-right-tab";
type Store = Pick<Storage, "getItem" | "setItem">;
const store = (): Store | null => { try { return typeof localStorage === "undefined" ? null : localStorage; } catch { return null; } };

export function readTab(s: Store | null = store()): RightTab {
  try { return s?.getItem(KEY) === "context" ? "context" : "session"; } catch { return "session"; }
}
export function writeTab(t: RightTab, s: Store | null = store()): void {
  try { s?.setItem(KEY, t); } catch { /* not remembered */ }
}

/** The tab a key moves to in the tablist (arrows wrap, Home/End go to the ends); null: not a tablist key. */
export function tabForKey(key: string, cur: RightTab): RightTab | null {
  const i = TABS.indexOf(cur), n = TABS.length;
  if (key === "ArrowRight" || key === "ArrowDown") return TABS[(i + 1) % n];
  if (key === "ArrowLeft" || key === "ArrowUp") return TABS[(i + n - 1) % n];
  if (key === "Home") return TABS[0];
  if (key === "End") return TABS[n - 1];
  return null;
}

// ---- width per display class ----------------------------------------------------------------------------------------
// The Context tab needs room: the panel widens with the window. Below 901 px the session screen stacks (the panel is
// full width under the stage), so no width is set there.
/** The panel's width while the Context tab is open, per display class (px); null: the stacked narrow layout. */
export function contextWidth(w: number): number | null {
  if (w <= 900) return null;
  if (w < 1280) return 440;
  if (w < 1512) return 480;
  if (w < 1920) return 560;
  if (w < 2560) return 640;
  return 760;
}
/** The session panel's width (styles/sessions.css .sx-readout): 300 below 1280, else 360. */
export const sessionWidth = (w: number): number => (w < 1280 ? 300 : 360);
/** The open rail's width (styles/sessions.css .sx-rail): 250 below 1280, else 300. */
export const railWidth = (w: number): number => (w < 1280 ? 250 : 300);
/** The narrowest the transcript column may get beside the wide Context tab before the rail folds. */
export const STAGE_MIN = 640;
/** The screen's fixed horizontal chrome with the rail open: its left margin, the body's padding and the gap (4 × 16). */
const CHROME = 64;
/** Does the earlier-sessions rail fold to give the transcript room? Only while the Context tab is open and the
 *  transcript would get narrower than STAGE_MIN beside the rail and the wide panel. */
export function railFolds(w: number, contextOpen: boolean): boolean {
  const c = contextWidth(w);
  if (!contextOpen || c == null) return false;
  return w - railWidth(w) - c - CHROME < STAGE_MIN;
}

// ---- the store ------------------------------------------------------------------------------------------------------
interface State { tab: RightTab; shown: boolean; /** bumps when the context bar asks for the Context tab's focus */ focus: number }
let state: State = { tab: readTab(), shown: true, focus: 0 };
const subs = new Set<() => void>();
const set = (next: Partial<State>) => { state = { ...state, ...next }; subs.forEach((f) => f()); };
const subscribe = (f: () => void) => { subs.add(f); return () => { subs.delete(f); }; };
const get = () => state;

export const rightPanel = {
  get,
  setTab(tab: RightTab): void { if (tab !== state.tab) { writeTab(tab); set({ tab }); } },
  /** The split-view button: show or hide the panel. */
  toggleShown(): void { set({ shown: !state.shown }); },
  /** The context bar: show the panel on its Context tab and give that tab the focus. */
  openContext(): void { writeTab("context"); set({ tab: "context", shown: true, focus: state.focus + 1 }); },
};

export function useRightPanel(): State {
  return useSyncExternalStore(subscribe, get, get);
}

// ---- the open panel's view, for the bar above the transcript --------------------------------------------------------
// While the Context tab is open, the bar draws the panel's own core (so the two never disagree, even when the agent's
// per-call usage and its own breakdown differ).
const views = new Map<string, PanelView>();
const viewSubs = new Set<() => void>();
export function setPanelView(id: string, v: PanelView | null): void {
  if ((views.get(id) ?? null) === v) return;
  if (v) views.set(id, v); else views.delete(id);
  viewSubs.forEach((f) => f());
}
export function usePanelView(id: string): PanelView | null {
  return useSyncExternalStore((f) => { viewSubs.add(f); return () => { viewSubs.delete(f); }; }, () => views.get(id) ?? null, () => null);
}

/** The window's inner width, kept current on resize. */
export function useWindowWidth(): number {
  const [w, setW] = useState(() => (typeof window === "undefined" ? 1512 : window.innerWidth));
  useEffect(() => {
    const on = () => setW(window.innerWidth);
    window.addEventListener("resize", on);
    return () => window.removeEventListener("resize", on);
  }, []);
  return w;
}
