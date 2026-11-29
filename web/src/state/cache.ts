/**
 * Milliseconds left on the prompt cache, from the last model call that reported cache read or write usage, for entries
 * that live `ttlMs` (the lifetime the agent's own split of its writes reported: Claude's 5-minute / 1-hour split).
 * Null (unknown) when the lifetime is not reported, or no call has reported cache use: no provider's lifetime is assumed.
 * Prompts, tool output, notices and permission decisions never renew it.
 */
export function cacheLeftMs(ttlMs: number | null, startedAtMs: number, cacheT: number | null, now: number): number | null {
  if (ttlMs == null || cacheT == null || !Number.isFinite(startedAtMs)) return null;
  return startedAtMs + cacheT + ttlMs - now;
}
