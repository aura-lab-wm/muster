// Keyboard shortcuts: the table the palette lists, and the pure decisions the shell's key handler makes.
import type { Screen } from "../route";

export interface KeyLike { key: string; metaKey: boolean; ctrlKey: boolean; altKey: boolean; shiftKey: boolean }

/** The screens Cmd-1 to Cmd-5 reach, in the top bar's order. */
export const NUMBERED: readonly Screen[] = ["sessions", "routes", "fleet", "money", "doctor"];

const plain = (e: KeyLike) => (e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey;

/** The screen Cmd-1..5 goes to, or null for any other key. */
export function screenForKey(e: KeyLike): Screen | null {
  if (!plain(e)) return null;
  const n = Number(e.key);
  return Number.isInteger(n) && n >= 1 && n <= NUMBERED.length ? NUMBERED[n - 1] : null;
}

/** Cmd-[ is previous (-1), Cmd-] is next (1). */
export function stepForKey(e: KeyLike): 1 | -1 | null {
  if (!plain(e)) return null;
  return e.key === "[" ? -1 : e.key === "]" ? 1 : null;
}

/**
 * What Cmd-[ / Cmd-] does for this key press: the session to open, or null when the key must be left alone.
 * Only the desktop shell binds them (in a browser they are Back and Forward), and an action that has nowhere
 * to go (no other live session) is not consumed either.
 */
export function sessionStep<T extends { id: string }>(e: KeyLike, desktop: boolean, live: readonly T[], currentId: string | null): T | null {
  if (!desktop) return null;
  const dir = stepForKey(e);
  return dir ? adjacentLive(live, currentId, dir) : null;
}

/** The live session `dir` steps from `currentId` in list order, wrapping; the first one when none is current. */
export function adjacentLive<T extends { id: string }>(live: readonly T[], currentId: string | null, dir: 1 | -1): T | null {
  if (live.length === 0) return null;
  const i = live.findIndex((s) => s.id === currentId);
  if (i < 0) return dir === 1 ? live[0] : live[live.length - 1];
  return live[(i + dir + live.length) % live.length];
}

/** True while the user is typing in a field: global keys other than the palette stay out of the way. */
export function isTyping(t: { tagName?: string; isContentEditable?: boolean } | null): boolean {
  return !!t && (t.tagName === "INPUT" || t.tagName === "TEXTAREA" || t.tagName === "SELECT" || t.isContentEditable === true);
}

export interface Shortcut { keys: string; group: string; label: string }

/** Every shortcut, with its hint. The palette lists them all, so none is a secret. */
export const SHORTCUTS: readonly Shortcut[] = [
  { keys: "⌘K", group: "Keyboard", label: "Open the command palette" },
  { keys: "⌘T", group: "Start", label: "Start a new session" },
  ...NUMBERED.map((s, i): Shortcut => ({ keys: `⌘${i + 1}`, group: "Go to", label: `${s[0].toUpperCase()}${s.slice(1)}` })),
  { keys: "⌘[", group: "Session", label: "Previous live session" },
  { keys: "⌘]", group: "Session", label: "Next live session" },
  { keys: "⌘⏎", group: "Needs you", label: "Allow once the request in the needs-you bar" },
  { keys: "⌘Z", group: "Undo", label: "Undo the last turn with file changes" },
  { keys: "⌘R", group: "Route", label: "Switch route (on the Routes screen)" },
  { keys: "esc", group: "Keyboard", label: "Close the topmost dialog or menu, else stop the running turn" },
];

export interface ShortcutCmd { id: string; group: string; label: string; hint: string; run: () => void }

/**
 * The palette entries for the shortcuts that can act right now: `actions` maps a shortcut's keys to what it does.
 * A shortcut with no action (no request waiting, no session to undo) is left out rather than shown dead.
 * `unbound` lists keys that are not bound in this shell: their commands stay, with no key hint.
 */
export function shortcutCommands(actions: Readonly<Record<string, (() => void) | undefined>>, unbound: readonly string[] = []): ShortcutCmd[] {
  return SHORTCUTS.flatMap((s): ShortcutCmd[] => {
    const run = actions[s.keys];
    // a command whose key is not bound here (Cmd-[ in a browser) stays in the palette, without a key hint
    return run ? [{ id: `k:${s.keys}`, group: s.group, label: s.label, hint: unbound.includes(s.keys) ? "" : s.keys, run }] : [];
  });
}
