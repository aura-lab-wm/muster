/** Providers known to keep a prompt cache for a fixed time after its last use, in milliseconds. Anthropic: five minutes. */
const CACHE_TTL_MS: Record<string, number> = { claude: 5 * 60_000 };

/**
 * Milliseconds left on the prompt cache, from the last model call that reported cache read or write usage.
 * Null (unknown) when the provider's cache lifetime is not known, or no call has reported cache use.
 * Prompts, tool output, notices and permission decisions never renew it.
 */
export function cacheLeftMs(agent: string, startedAtMs: number, cacheT: number | null, now: number): number | null {
  const ttl = CACHE_TTL_MS[agent];
  if (ttl == null || cacheT == null || !Number.isFinite(startedAtMs)) return null;
  return startedAtMs + cacheT + ttl - now;
}
