// The last answer per key, so a screen opened again paints what it showed before while it asks again. Each key has a
// request generation: only the newest request may write, so a slow older one finishing late never replaces newer data.
export interface Answers {
  get<T>(key: string): T | undefined;
  has(key: string): boolean;
  /** Start a request for `key`: the token that may commit its result, as long as no newer request starts. */
  begin(key: string): number;
  /** Store `value` unless a newer request began after `token`. Returns whether it was stored. */
  commit(key: string, token: number, value: unknown): boolean;
}

export function createAnswers(): Answers {
  const data = new Map<string, unknown>();
  const gen = new Map<string, number>();
  return {
    get: <T,>(key: string) => data.get(key) as T | undefined,
    has: (key) => data.has(key),
    begin(key) { const n = (gen.get(key) ?? 0) + 1; gen.set(key, n); return n; },
    commit(key, token, value) {
      if (gen.get(key) !== token) return false;
      data.set(key, value);
      return true;
    },
  };
}
