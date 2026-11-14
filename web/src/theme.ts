import { useCallback, useEffect, useState } from "react";

export type Theme = "light" | "dark";
const KEY = "aura-theme";

function initial(): Theme {
  try {
    const v = localStorage.getItem(KEY);
    if (v === "light" || v === "dark") return v;
  } catch {
    /* storage may be blocked; fall through */
  }
  return window.matchMedia?.("(prefers-color-scheme: dark)").matches ? "dark" : "light";
}

export function useTheme(): [Theme, () => void] {
  const [theme, setTheme] = useState<Theme>(initial);
  useEffect(() => {
    try {
      localStorage.setItem(KEY, theme);
    } catch {
      /* per-viewer convenience only */
    }
    document.body.style.background = theme === "dark" ? "#0d1210" : "#ffffff";
    document.documentElement.style.colorScheme = theme;
  }, [theme]);
  const toggle = useCallback(() => setTheme((t) => (t === "dark" ? "light" : "dark")), []);
  return [theme, toggle];
}
