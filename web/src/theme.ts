import { useEffect, useSyncExternalStore } from "react";
import { applyAppearance, getAppearance, getResolvedTheme, subscribeAppearance, toggleResolvedTheme } from "./state/appearance";

export type Theme = "light" | "dark";

export function useTheme(): [Theme, () => void] {
  const theme = useSyncExternalStore(subscribeAppearance, getResolvedTheme, (): Theme => "light");
  useEffect(() => {
    applyAppearance(getAppearance());
  }, [theme]);
  return [theme, toggleResolvedTheme];
}
