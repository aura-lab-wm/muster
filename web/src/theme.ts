import { useCallback, useEffect, useState } from "react";

export type Theme = "light" | "dark";
const KEY = "aura-theme";

/** Light is the default; the OS preference is ignored. Only an explicit, saved choice switches to dark. */
function initial(): Theme {
  try {
    const v = localStorage.getItem(KEY);
    if (v === "light" || v === "dark") return v;
  } catch {
    /* storage may be blocked; fall through */
  }
  return "light";
}

export function useTheme(): [Theme, () => void] {
  const [theme, setTheme] = useState<Theme>(initial);
  useEffect(() => {
    try {
      localStorage.setItem(KEY, theme);
    } catch {
      /* per-viewer convenience only */
    }
    // The page background follows the tokens (body { background: var(--bg) }) through this class on <html>.
    document.documentElement.classList.toggle("t-dark", theme === "dark");
    document.documentElement.style.colorScheme = theme;
  }, [theme]);
  // The saved theme is shared by every window of the app (the main window and the menu bar popover):
  // follow a change made in another one.
  useEffect(() => {
    const on = (e: StorageEvent) => {
      if (e.key === KEY && (e.newValue === "light" || e.newValue === "dark")) setTheme(e.newValue);
    };
    window.addEventListener("storage", on);
    return () => window.removeEventListener("storage", on);
  }, []);
  const toggle = useCallback(() => setTheme((t) => (t === "dark" ? "light" : "dark")), []);
  return [theme, toggle];
}
