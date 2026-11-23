import { useEffect, useState } from "react";

export type Screen = "sessions" | "start" | "routes" | "fleet" | "money" | "doctor" | "setup";
export interface Loc { screen: Screen; id: string | null }

export function parse(hash: string): Loc {
  const parts = hash.replace(/^#\/?/, "").split("?")[0].split("/").filter(Boolean);
  const s = parts[0] as Screen | undefined;
  if (s === "start" || s === "routes" || s === "fleet" || s === "money" || s === "doctor" || s === "setup") return { screen: s, id: null };
  return { screen: "sessions", id: parts[0] === "sessions" ? parts[1] ?? null : null };
}

export const href = (screen: Screen, id?: string | null) => `#/${screen}${id ? `/${id}` : ""}`;

export function useLoc(): Loc {
  const [loc, setLoc] = useState<Loc>(() => parse(window.location.hash));
  useEffect(() => {
    const on = () => setLoc(parse(window.location.hash));
    window.addEventListener("hashchange", on);
    return () => window.removeEventListener("hashchange", on);
  }, []);
  return loc;
}

export const go = (screen: Screen, id?: string | null) => {
  window.location.hash = href(screen, id);
};

/** `#/context/<session>`: the standalone Context window (no app nav). The id, or null for any other hash. */
export function contextId(hash: string): string | null {
  const parts = hash.replace(/^#\/?/, "").split("?")[0].split("/").filter(Boolean);
  if (parts[0] !== "context" || !parts[1]) return null;
  try { return decodeURIComponent(parts[1]); } catch { return null; }
}
