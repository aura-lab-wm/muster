// The session screen's inspector (the right panel): which tab it shows (Context: the ring and the core sample; Details:
// the session's facts, this turn and money; Changes: the files changed, with undo), whether it is shown at all (the
// Details button in the header), how wide it is per display class, including the narrow sheet. One small store, so the
// context bar (in the stage) and the panel beside it agree.
// The tab is remembered in this browser; storage can be missing or throw (a private window, blocked site data), then
// nothing is remembered and the Context tab is the default (so is a tab name an older build stored).
import { useEffect, useState, useSyncExternalStore } from "react";
import type { PanelView } from "../screens/context/CorePanel";

export type RightTab = "context" | "details" | "changes";
export const TABS: readonly RightTab[] = ["context", "details", "changes"];

const KEY = "aura-right-tab";
type Store = Pick<Storage, "getItem" | "setItem">;
const store = (): Store | null => { try { return typeof localStorage === "undefined" ? null : localStorage; } catch { return null; } };

export function readTab(s: Store | null = store()): RightTab {
  try { const t = s?.getItem(KEY); return t === "details" || t === "changes" ? t : "context"; } catch { return "context"; }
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
// ONE width for the panel, whichever tab is open: switching tabs never changes its size or folds the rail. The width grows with the window (the Context tab needs room); below 901 px details open in a sheet.
/** The right panel's width (px), the same on both tabs, per display class; null for the narrow details sheet. */
export function panelWidth(w: number): number | null {
  if (w <= 900) return null;
  if (w < 1512) return 440;
  if (w < 1920) return 500;
  if (w < 2560) return 600;
  return 720;
}
// ---- the store ------------------------------------------------------------------------------------------------------
interface State { tab: RightTab; shown: boolean; /** bumps when the context bar asks for the Context tab's focus */ focus: number }
let state: State = { tab: readTab(), shown: false, focus: 0 };
const subs = new Set<() => void>();
const set = (next: Partial<State>) => { state = { ...state, ...next }; subs.forEach((f) => f()); };
const subscribe = (f: () => void) => { subs.add(f); return () => { subs.delete(f); }; };
const get = () => state;

export const rightPanel = {
  get,
  setTab(tab: RightTab): void { if (tab !== state.tab) { writeTab(tab); set({ tab }); } },
  /** The Details button: show or hide the panel. */
  toggleShown(): void { set({ shown: !state.shown }); },
  /** Show the panel on one tab (the Changes count in the header, a link to Details). */
  show(tab: RightTab): void { writeTab(tab); set({ tab, shown: true }); },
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
