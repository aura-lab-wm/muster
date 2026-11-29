// Settings kept in localStorage used to live under `aura-*` keys. Each one is read once: its value
// is copied to the `muster-*` key (unless that key already has a value) and the old key is removed.
// Everything else in this app reads and writes only the `muster-*` names.

export interface KeyStore {
  readonly length: number;
  key(i: number): string | null;
  getItem(k: string): string | null;
  setItem(k: string, v: string): void;
  removeItem(k: string): void;
}

const OLD_PREFIX = "aura-";
const NEW_PREFIX = "muster-";

/** Move every `aura-*` entry to `muster-*`. Returns the number of keys moved. Never throws. */
export function migrateLegacyStorage(store: KeyStore | null): number {
  if (!store) return 0;
  try {
    const old: string[] = [];
    for (let i = 0; i < store.length; i++) {
      const k = store.key(i);
      if (k && k.startsWith(OLD_PREFIX)) old.push(k);
    }
    for (const k of old) {
      const next = NEW_PREFIX + k.slice(OLD_PREFIX.length);
      const v = store.getItem(k);
      if (v !== null && store.getItem(next) === null) store.setItem(next, v);
      store.removeItem(k);
    }
    return old.length;
  } catch {
    return 0; // storage blocked or full: the settings fall back to their defaults
  }
}

function browserStore(): KeyStore | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

migrateLegacyStorage(browserStore());
