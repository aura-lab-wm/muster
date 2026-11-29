import type { AccountId, AccountsDoc, LaunchAccount } from "../api/types";

/**
 * `a***@domain`: the first letter and the domain. The API already sends every email masked this way (it never sends
 * a full address); this keeps any value shown in the same form, and is idempotent on a masked one.
 */
export function maskEmail(e: string): string {
  const at = e.indexOf("@");
  return at > 0 && at < e.length - 1 ? `${e[0]}***${e.slice(at)}` : "***";
}

/** The launch account of an agent's build (its default build when none is named). Null when the document has none. */
export function launchOf(doc: AccountsDoc | null | undefined, agent: string | null | undefined, build?: string | null): LaunchAccount | null {
  const a = doc?.agents.find((x) => x.agent === agent);
  if (!a) return null;
  return a.builds.find((b) => b.build === build) ?? a.builds.find((b) => b.build === a.default_build) ?? a.builds[0] ?? null;
}

/**
 * The account an EXISTING session's plan use is read for: the one it launched with (the summary's captured
 * `account`), never what a launch of its agent would use now. `undefined` when there is no session; `null` when the
 * session carries none, which shows no percentage.
 */
export function sessionAccount<T extends { account?: LaunchAccount | null }>(s: T | null | undefined): LaunchAccount | null | undefined {
  return s ? s.account ?? null : undefined;
}

/** `Anthropic · AuraLAB (Team)`: where it runs and the account that launch would use. */
export function accountText(l: Pick<LaunchAccount, "provider_label" | "label">): string {
  return `${l.provider_label} · ${l.label}`;
}

/**
 * The neutral words for a sign-in the server cannot read (state `unknown`: Antigravity keeps its sign-in outside the
 * files it reads). It is no failure and no sign-in either; a start says which. Null for every other state.
 */
export function uncheckedWord(l: { state?: string } | null | undefined): string | null {
  return l?.state === "unknown" ? "Sign-in not checked" : null;
}

/** The id a plan window is matched with: the account's key, none for an API key or an unknown login. */
export function launchKey(l: LaunchAccount | null | undefined): string | null {
  return l?.account?.key ?? null;
}

/** The distinct accounts (by key, else label) that `agents` would launch with on `providerLabel`, in order. */
export function accountsFor(doc: AccountsDoc | null | undefined, providerLabel: string, agents: string[]): LaunchAccount[] {
  const out = new Map<string, LaunchAccount>();
  for (const name of agents) {
    const l = launchOf(doc, name);
    if (l && l.provider_label.toLowerCase() === providerLabel.toLowerCase()) out.set(l.account?.key ?? l.label, l);
  }
  return [...out.values()];
}

export type { AccountId };
