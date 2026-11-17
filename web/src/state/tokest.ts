// The live output-token estimate while a model writes (contract C4).
//
// Agents report real usage late: Claude once per API call (at its end), Codex after each model response, ACP
// agents once per prompt or never. Until a report arrives aura counts what it has seen stream (reply text,
// thinking, tool input) and turns the bytes into an estimate. A real report with output tokens replaces the
// estimate at once, so nothing is counted twice.
//
// ONE rule, two twins: this file and crates/aura-core/src/tokest.rs. Both test suites read the same vectors,
// tests/fixtures/tokest.json, and must give its exact numbers. Integer arithmetic only.

export type Family = "claude" | "openai" | "default";
export type Kind = "text" | "thought" | "tool";

/** UTF-8 bytes per token, times 100 (measured 2026-11-16 on the operator's own transcripts; see tokest.rs). */
export const BYTES_PER_TOKEN_X100: Record<Family, number> = { claude: 245, openai: 430, default: 400 };

const lowerAscii = (s: string) => s.replace(/[A-Z]/g, (c) => c.toLowerCase());

/** The family of a reported model id (any `vendor/` prefix dropped), or of the agent when the model is not known yet. */
export function familyOf(model: string | null | undefined, agent: string | null | undefined): Family {
  let m = lowerAscii((model ?? "").trim());
  const slash = m.lastIndexOf("/");
  if (slash >= 0) m = m.slice(slash + 1);
  if (!m) return agent === "claude" ? "claude" : agent === "codex" ? "openai" : "default";
  if (["claude-opus", "claude-sonnet", "claude-haiku", "claude-fable"].some((p) => m.startsWith(p))) return "claude";
  if (["opus", "sonnet", "haiku", "fable"].some((a) => m === a || m.startsWith(`${a}[`))) return "claude";
  if (m.startsWith("gpt-") || m.startsWith("codex") || (m.length > 1 && m[0] === "o" && m[1] >= "0" && m[1] <= "9")) return "openai";
  return "default";
}

/** UTF-8 length of a string, the way TextEncoder counts it (a lone surrogate is U+FFFD, 3 bytes). */
export function utf8Bytes(s: string): number {
  let n = 0;
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    if (c < 0x80) n += 1;
    else if (c < 0x800) n += 2;
    else if (c >= 0xd800 && c <= 0xdbff && i + 1 < s.length && (s.charCodeAt(i + 1) & 0xfc00) === 0xdc00) { n += 4; i++; }
    else n += 3;
  }
  return n;
}

/** The estimate for `bytes` of streamed UTF-8, rounded to the nearest token. */
export function tokens(bytes: number, fam: Family): number {
  const d = BYTES_PER_TOKEN_X100[fam];
  return Math.floor((bytes * 100 + Math.floor(d / 2)) / d);
}

/**
 * Whether a usage report covers one API call (added to the turn's finished calls) or is a snapshot of the whole
 * turn (it replaces). Only the Claude stream driver reports per call; its turn total (the `result`) carries a cost
 * or a context size, which a per-call report never has.
 */
export function reportIsPerCall(perCallDriver: boolean, costUsd: number | null | undefined, contextSize: number | null | undefined): boolean {
  return perCallDriver && costUsd == null && contextSize == null;
}

/** Whether a session runs the Claude stream driver (it reports usage per API call). */
export function perCallDriver(agent: string | null | undefined, capabilities: unknown): boolean {
  if (agent === "claude") return true;
  return !!capabilities && typeof capabilities === "object" && (capabilities as Record<string, unknown>).claude_code_version != null;
}

/** One turn's live count: the real output the agent reported, plus what streamed since. */
export interface LiveCount {
  /** Real output tokens covering everything that streamed up to the last report. */
  base: number;
  /** Real thinking tokens (part of `base`), as reported. */
  baseThought: number;
  /** The finished calls' output and thinking (per-call reporters). */
  calls: number;
  callsThought: number;
  /** UTF-8 bytes streamed since the last report. */
  text: number;
  thought: number;
  tool: number;
  /** A real report with output tokens arrived in this turn. */
  real: boolean;
}

/** Output (thinking included, as every agent counts it), thinking, and whether any part is still an estimate ("≈"). */
export interface LiveView {
  out: number;
  think: number;
  estimated: boolean;
  /** Thinking streamed since the last report (so `think` holds an estimate). */
  thinkEstimated: boolean;
}

export const newLive = (): LiveCount => ({ base: 0, baseThought: 0, calls: 0, callsThought: 0, text: 0, thought: 0, tool: 0, real: false });

export function stream(c: LiveCount, kind: Kind, bytes: number): void {
  c[kind] += bytes;
}

/** A real usage report. It replaces the estimate only when it carries output tokens; its thinking tokens are read only then. */
export function report(c: LiveCount, output: number | null | undefined, thought: number | null | undefined, perCall: boolean): void {
  if (output == null) return;
  if (perCall) {
    c.calls += output;
    c.base = c.calls;
    if (thought != null) { c.callsThought += thought; c.baseThought = c.callsThought; }
  } else {
    c.base = output;
    c.calls = output;
    if (thought != null) { c.baseThought = thought; c.callsThought = thought; }
  }
  c.text = 0;
  c.thought = 0;
  c.tool = 0;
  c.real = true;
}

export function view(c: LiveCount, fam: Family): LiveView {
  const est = c.text + c.thought + c.tool;
  return { out: c.base + tokens(est, fam), think: c.baseThought + tokens(c.thought, fam), estimated: est > 0, thinkEstimated: c.thought > 0 };
}
