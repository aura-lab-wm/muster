import { describe, expect, it } from "vitest";
import {
  applyAppearance,
  DEFAULT_APPEARANCE,
  DENSITY_KEY,
  getAppearance,
  getResolvedTheme,
  parseDensity,
  parseTextSize,
  parseThemeMode,
  readAppearance,
  resolveTheme,
  setDensity,
  setTextSize,
  setThemeMode,
   subscribeAppearance,
  syncAppearance,
  TEXT_KEY,
  THEME_KEY,
  toggleResolvedTheme,
  type StorageLike,
} from "./appearance";

function memStorage(initial: Record<string, string> = {}): StorageLike & { data: Record<string, string> } {
  const data = { ...initial };
  return {
    data,
    getItem: (k) => (k in data ? data[k] : null),
    setItem: (k, v) => { data[k] = v; },
  };
}

const throwingStorage: StorageLike = {
  getItem: () => { throw new Error("SecurityError: storage disabled"); },
  setItem: () => { throw new Error("QuotaExceededError"); },
};

describe("appearance parsing and storage safety", () => {
  it("defaults to system (follows OS preference) when nothing is saved", () => {
    expect(DEFAULT_APPEARANCE.theme).toBe("system");
    expect(readAppearance(memStorage({})).theme).toBe("system");
  });

  it("falls back to safe defaults when storage is missing or throws", () => {
    expect(readAppearance(null)).toEqual(DEFAULT_APPEARANCE);
    expect(readAppearance(undefined)).toEqual(DEFAULT_APPEARANCE);
    expect(readAppearance(throwingStorage)).toEqual(DEFAULT_APPEARANCE);
  });

  it("keeps existing muster-theme values ('light' and 'dark') and supports 'system'", () => {
    expect(readAppearance(memStorage({ [THEME_KEY]: "dark" })).theme).toBe("dark");
    expect(readAppearance(memStorage({ [THEME_KEY]: "light" })).theme).toBe("light");
    expect(readAppearance(memStorage({ [THEME_KEY]: "system" })).theme).toBe("system");
  });

  it("rejects unknown or corrupted values cleanly", () => {
    const s = memStorage({ [THEME_KEY]: "<script>", [DENSITY_KEY]: "huge", [TEXT_KEY]: "99px" });
    expect(readAppearance(s)).toEqual(DEFAULT_APPEARANCE);
    expect(parseThemeMode("neon")).toBe("system");
    expect(parseDensity("")).toBe("comfortable");
    expect(parseTextSize(null)).toBe("default");
  });

  it("resolves system theme against prefers-color-scheme and honours explicit light/dark", () => {
    expect(resolveTheme("system", false)).toBe("light");
    expect(resolveTheme("system", true)).toBe("dark");
    expect(resolveTheme("light", true)).toBe("light");
    expect(resolveTheme("dark", false)).toBe("dark");
  });
});

describe("appearance persistence and store updates", () => {
  it("persists theme, density and text size and notifies subscribers only on real changes", () => {
    const s = memStorage();
    syncAppearance(s);
    let calls = 0;
    const unsub = subscribeAppearance(() => { calls++; });

    setThemeMode("dark", s);
    expect(s.data[THEME_KEY]).toBe("dark");
    expect(getAppearance().theme).toBe("dark");
    expect(getResolvedTheme()).toBe("dark");
    expect(calls).toBe(1);

    // Setting the same value again does not fire redundant notifications
    setThemeMode("dark", s);
    expect(calls).toBe(1);

    setDensity("compact", s);
    expect(s.data[DENSITY_KEY]).toBe("compact");
    expect(getAppearance().density).toBe("compact");
    expect(calls).toBe(2);

    setTextSize("large", s);
    expect(s.data[TEXT_KEY]).toBe("large");
    expect(getAppearance().text).toBe("large");
    expect(calls).toBe(3);

    toggleResolvedTheme(s);
    expect(s.data[THEME_KEY]).toBe("light");
    expect(getResolvedTheme()).toBe("light");
    expect(calls).toBe(4);

    unsub();
    // Survives throwing storage while still updating in-memory state
    expect(() => setDensity("comfortable", throwingStorage)).not.toThrow();
    expect(getAppearance().density).toBe("comfortable");
  });
});

describe("applyAppearance DOM attributes", () => {
  it("sets data-theme, data-density, data-text, .t-dark and colorScheme on documentElement", () => {
    const attrs = new Map<string, string>();
    const classes = new Set<string>();
    const appClasses = new Set<string>(["app", "t-light"]);
    const fakeApp = {
      classList: {
        toggle: (cls: string, on?: boolean) => {
          if (on) appClasses.add(cls); else appClasses.delete(cls);
          return !!on;
        },
      },
    };
    const fakeRoot = {
      setAttribute: (k: string, v: string) => { attrs.set(k, v); },
      classList: {
        toggle: (cls: string, on?: boolean) => {
          if (on) classes.add(cls); else classes.delete(cls);
          return !!on;
        },
      },
      style: { colorScheme: "" },
      ownerDocument: {
        querySelectorAll: (sel: string) => (sel === ".app" ? [fakeApp] : []),
      },
    } as unknown as HTMLElement;

    const resolved = applyAppearance({ theme: "system", density: "compact", text: "small" }, fakeRoot, true);
    expect(resolved).toBe("dark");
    expect(attrs.get("data-theme")).toBe("dark");
    expect(attrs.get("data-density")).toBe("compact");
    expect(attrs.get("data-text")).toBe("small");
    expect(classes.has("t-dark")).toBe(true);
    expect(fakeRoot.style.colorScheme).toBe("dark");
    expect(appClasses.has("t-dark")).toBe(true);
    expect(appClasses.has("t-light")).toBe(false);

    applyAppearance({ theme: "light", density: "comfortable", text: "large" }, fakeRoot, true);
    expect(attrs.get("data-theme")).toBe("light");
    expect(attrs.get("data-density")).toBe("comfortable");
    expect(attrs.get("data-text")).toBe("large");
    expect(classes.has("t-dark")).toBe(false);
    expect(fakeRoot.style.colorScheme).toBe("light");
    expect(appClasses.has("t-light")).toBe(true);
    expect(appClasses.has("t-dark")).toBe(false);
  });
});
