// Personalization state (Theme, Density, Text size). Persisted in localStorage with safe fallbacks when storage is
// blocked or missing, and applied as data-* attributes on document.documentElement so tokens.css updates sizes, spacing
// and colours without re-rendering the React tree.

export type ThemeMode = "system" | "light" | "dark";
export type ResolvedTheme = "light" | "dark";
export type Density = "comfortable" | "compact";
export type TextSize = "small" | "default" | "large";

export interface Appearance {
  theme: ThemeMode;
  density: Density;
  text: TextSize;
}

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

export const THEME_KEY = "aura-theme";
export const DENSITY_KEY = "aura-density";
export const TEXT_KEY = "aura-text";

// Light is the default (his choice, 2026-11-15): with nothing saved, the OS preference is NOT followed. "System" is
// an explicit choice in the Appearance popover.
export const DEFAULT_APPEARANCE: Readonly<Appearance> = {
  theme: "light",
  density: "comfortable",
  text: "default",
};

export function parseThemeMode(v: unknown): ThemeMode {
  return v === "light" || v === "dark" || v === "system" ? v : "light";
}

export function parseDensity(v: unknown): Density {
  return v === "compact" || v === "comfortable" ? v : "comfortable";
}

export function parseTextSize(v: unknown): TextSize {
  return v === "small" || v === "default" || v === "large" ? v : "default";
}

function defaultStorage(): StorageLike | null {
  try {
    return typeof localStorage !== "undefined" ? localStorage : null;
  } catch {
    return null;
  }
}

function safeGet(storage: StorageLike | null | undefined, key: string): string | null {
  if (!storage) return null;
  try {
    return storage.getItem(key);
  } catch {
    return null;
  }
}

function safeSet(storage: StorageLike | null | undefined, key: string, value: string): void {
  if (!storage) return;
  try {
    storage.setItem(key, value);
  } catch {
    /* storage may be blocked or full; in-memory state and DOM attributes still apply */
  }
}

export function readAppearance(storage: StorageLike | null | undefined = defaultStorage()): Appearance {
  return {
    theme: parseThemeMode(safeGet(storage, THEME_KEY)),
    density: parseDensity(safeGet(storage, DENSITY_KEY)),
    text: parseTextSize(safeGet(storage, TEXT_KEY)),
  };
}

export function systemPrefersDark(): boolean {
  try {
    return typeof window !== "undefined" && typeof window.matchMedia === "function"
      && window.matchMedia("(prefers-color-scheme: dark)").matches;
  } catch {
    return false;
  }
}

export function resolveTheme(mode: ThemeMode, prefersDark = systemPrefersDark()): ResolvedTheme {
  if (mode === "light" || mode === "dark") return mode;
  return prefersDark ? "dark" : "light";
}

/** Set data-theme, data-density and data-text (plus .t-dark and color-scheme) directly on <html>. */
export function applyAppearance(
  appearance: Appearance,
  root: HTMLElement | null = typeof document !== "undefined" ? document.documentElement : null,
  prefersDark = systemPrefersDark(),
): ResolvedTheme {
  const resolved = resolveTheme(appearance.theme, prefersDark);
  if (!root) return resolved;
  root.setAttribute("data-theme", resolved);
  root.setAttribute("data-density", appearance.density);
  root.setAttribute("data-text", appearance.text);
  root.classList.toggle("t-dark", resolved === "dark");
  root.style.colorScheme = resolved;
  const doc = root.ownerDocument;
  if (doc) {
    for (const el of doc.querySelectorAll(".app")) {
      el.classList.toggle("t-dark", resolved === "dark");
      el.classList.toggle("t-light", resolved === "light");
    }
  }
  return resolved;
}

let state: Appearance = readAppearance();
const listeners = new Set<() => void>();

function notify(): void {
  for (const fn of listeners) fn();
}

function commit(next: Appearance): void {
  const changed = next.theme !== state.theme || next.density !== state.density || next.text !== state.text;
  state = next;
  applyAppearance(state);
  if (changed) notify();
}

export function getAppearance(): Appearance {
  return state;
}

export function getResolvedTheme(): ResolvedTheme {
  return resolveTheme(state.theme);
}

export function setThemeMode(mode: ThemeMode, storage: StorageLike | null | undefined = defaultStorage()): void {
  const clean = parseThemeMode(mode);
  safeSet(storage, THEME_KEY, clean);
  commit({ ...state, theme: clean });
}

export function setDensity(density: Density, storage: StorageLike | null | undefined = defaultStorage()): void {
  const clean = parseDensity(density);
  safeSet(storage, DENSITY_KEY, clean);
  commit({ ...state, density: clean });
}

export function setTextSize(text: TextSize, storage: StorageLike | null | undefined = defaultStorage()): void {
  const clean = parseTextSize(text);
  safeSet(storage, TEXT_KEY, clean);
  commit({ ...state, text: clean });
}

export function toggleResolvedTheme(storage: StorageLike | null | undefined = defaultStorage()): void {
  const next: ThemeMode = getResolvedTheme() === "dark" ? "light" : "dark";
  setThemeMode(next, storage);
}

export function subscribeAppearance(fn: () => void): () => void {
  listeners.add(fn);
  return () => { listeners.delete(fn); };
}

/** Sync in-memory state from storage (used on boot, cross-window storage events and tests). */
export function syncAppearance(storage: StorageLike | null | undefined = defaultStorage()): Appearance {
  const next = readAppearance(storage);
  commit(next);
  return next;
}

// Apply immediately when loaded in a browser so the first paint has the saved theme, density and text size.
if (typeof document !== "undefined") {
  applyAppearance(state);
}

if (typeof window !== "undefined") {
  window.addEventListener("storage", (e: StorageEvent) => {
    if (e.key === null || e.key === THEME_KEY || e.key === DENSITY_KEY || e.key === TEXT_KEY) {
      syncAppearance();
    }
  });
  try {
    const mq = window.matchMedia?.("(prefers-color-scheme: dark)");
    mq?.addEventListener?.("change", () => {
      if (state.theme === "system") {
        applyAppearance(state);
        notify();
      }
    });
  } catch {
    /* matchMedia unavailable */
  }
}
