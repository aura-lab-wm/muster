// The session's context panel (the context bar expanded): whether it is open, per session, and where it opens (in
// place, pushing the transcript down, or floating over it), remembered in this browser. Storage can be missing or
// throw (a private window, blocked site data): then nothing is remembered and the defaults hold.
export type PanelMode = "dock" | "float";

const OPEN = "aura-ctx-open:";
const MODE = "aura-ctx-mode";

type Store = Pick<Storage, "getItem" | "setItem" | "removeItem">;
const store = (): Store | null => { try { return typeof localStorage === "undefined" ? null : localStorage; } catch { return null; } };

export function readOpen(session: string, s: Store | null = store()): boolean {
  try { return s?.getItem(OPEN + session) === "1"; } catch { return false; }
}
export function writeOpen(session: string, open: boolean, s: Store | null = store()): void {
  try { if (open) s?.setItem(OPEN + session, "1"); else s?.removeItem(OPEN + session); } catch { /* not remembered */ }
}
export function readMode(s: Store | null = store()): PanelMode {
  try { return s?.getItem(MODE) === "float" ? "float" : "dock"; } catch { return "dock"; }
}
export function writeMode(m: PanelMode, s: Store | null = store()): void {
  try { s?.setItem(MODE, m); } catch { /* not remembered */ }
}
