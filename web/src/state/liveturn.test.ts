// "when i prompt the models, of all the tokens being generated there is none": while a reply streams, the turn's
// Out, Think and speed must count what is being written, then take the agent's real numbers the moment they come.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import type { MusterEvent } from "../api/types";
import * as E from "./events";
import { reduceAll } from "./events";
import { textTokens, tokens, utf8Bytes } from "./tokest";

const S = "s";
const started = (agent: string, model: string | null, caps: unknown = {}): MusterEvent =>
  ({ session: S, t: 0, type: "session_started", agent, build: "default", route: null, model_reported: model, agent_session_id: null, capabilities: caps }) as MusterEvent;
const prompt = (t: number): MusterEvent => ({ session: S, t, type: "user_prompt", text: "count from 1 to 40" }) as MusterEvent;
const chunk = (t: number, role: "agent" | "thought", text: string): MusterEvent => ({ session: S, t, type: "chunk", role, text }) as MusterEvent;
const toolInput = (t: number, bytes: number): MusterEvent => ({ session: S, t, type: "tool_input", bytes }) as unknown as MusterEvent;
const usage = (t: number, o: { output?: number | null; thought?: number | null; cost_usd?: number | null; context_size?: number | null }): MusterEvent =>
  ({ session: S, t, type: "usage", input: null, output: null, thought: null, cache_read: null, cache_write: null, context_used: null, context_size: null, cost_usd: null, source: "stream", ...o }) as MusterEvent;
const end = (t: number): MusterEvent => ({ session: S, t, type: "turn_end", stop_reason: "end_turn", duration_ms: t }) as MusterEvent;
const run = (evs: MusterEvent[]) => reduceAll(S, evs.map((event, i) => ({ seq: i + 1, event })));

// the selector the screens read; absent on the old code, where the screens read `turn.usage.output`
type Live = { out: number; think: number; estimated: boolean };
const liveOf = (s: E.SessionState): Live => {
  const t = s.turns[s.turns.length - 1];
  const f = (E as unknown as { liveOf?: (s: E.SessionState, t: E.Turn) => Live }).liveOf;
  if (!f) return { out: t.usage.output, think: t.usage.thought, estimated: false };
  const v = f(s, t);
  return { out: v.out, think: v.think, estimated: v.estimated };
};
const rate = (s: E.SessionState) => {
  const t = s.turns[s.turns.length - 1];
  return (E.turnTokensPerSec as (t: E.Turn, lastT: number, s?: E.SessionState) => number | null)(t, s.lastT, s);
};

const reply = "1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20";

describe("live tokens while the model writes", () => {
  it("a streamed reply with no usage yet shows an estimate of Out and a speed (today: 0 and –)", () => {
    const s = run([started("claude", "claude-haiku-5-5"), prompt(0), chunk(400, "thought", "The user wants a count."), chunk(600, "agent", reply.slice(0, 30)), chunk(900, "agent", reply.slice(30))]);
    // digits count by threes, every other byte at Claude's 2.45 bytes per token (./tokest, contract C4)
    const want = textTokens("The user wants a count." + reply, "claude");
    expect(want).toBeGreaterThan(20);
    expect(liveOf(s)).toEqual({ out: want, think: tokens(utf8Bytes("The user wants a count."), "claude"), estimated: true });
    expect(rate(s)).toBeCloseTo(want / 0.9, 5);
  });

  it("tool input that streams (a file being written) is counted too", () => {
    const s = run([started("claude", "claude-haiku-5-5"), prompt(0), toolInput(1000, 2450), toolInput(2000, 2450)]);
    expect(liveOf(s)).toEqual({ out: 2000, think: 0, estimated: true });
    expect(E.workingOf(s)?.state).toBe("tool_input");
  });

  it("Claude: each call's real report replaces the estimate, a second call adds to the first, the result is the total", () => {
    const evs = [started("claude", "claude-haiku-5-5"), prompt(0), chunk(100, "agent", "Checking now."), usage(200, { output: 40, thought: 12 })];
    expect(liveOf(run(evs))).toEqual({ out: 40, think: 12, estimated: false });
    evs.push(chunk(300, "agent", "pong"));
    expect(liveOf(run(evs))).toEqual({ out: 40 + tokens(4, "claude"), think: 12, estimated: true });
    // the second call streamed no thinking: its Think is the real 12, not marked as an estimate
    expect((E as unknown as { liveOf: (s: E.SessionState, t: E.Turn) => { thinkEstimated: boolean } }).liveOf(run(evs), run(evs).turns[0]).thinkEstimated).toBe(false);
    evs.push(usage(400, { output: 9 }));
    // the old screens showed 9 here: the second call's own count replaced the turn's
    expect(liveOf(run(evs))).toEqual({ out: 49, think: 12, estimated: false });
    evs.push(usage(500, { output: 49, thought: 12, cost_usd: 0.01, context_size: 1_000_000 }), end(600));
    const s = run(evs);
    expect(liveOf(s)).toEqual({ out: 49, think: 12, estimated: false });
    // the recorded usage is the agent's own, untouched (recorder, money and the web replace, never add)
    expect(s.turns[0].usage.output).toBe(49);
  });

  it("the golden Claude turn ends at the real numbers, not estimated", () => {
    const evs = readFileSync(resolve(__dirname, "../../../crates/muster-drivers/tests/golden/claude_turn.jsonl"), "utf8").split("\n").filter(Boolean).map((l, i) => ({ ...JSON.parse(l), t: i * 100 }) as MusterEvent);
    expect(liveOf(run(evs))).toEqual({ out: 49, think: 12, estimated: false });
  });

  it("Codex: cumulative snapshots replace, text after a snapshot is estimated on top", () => {
    const evs = [started("codex", "gpt-6-astra"), prompt(0), chunk(100, "agent", "I’m Codex, an AI assistant from OpenAI."), usage(200, { output: 20, thought: 0 }), chunk(300, "agent", " I can help.")];
    expect(liveOf(run(evs))).toEqual({ out: 20 + tokens(utf8Bytes(" I can help."), "openai"), think: 0, estimated: true });
    evs.push(usage(400, { output: 35, thought: 0 }), end(500));
    expect(liveOf(run(evs))).toEqual({ out: 35, think: 0, estimated: false });
  });

  it("an ACP agent that never reports output keeps its estimate after the turn, still marked", () => {
    const s = run([started("grok", "grok-4.7-build-fast"), prompt(0), chunk(100, "agent", "Hi. What do you want to work on?"), usage(150, { context_size: 200000 }), end(200)]);
    expect(liveOf(s)).toEqual({ out: tokens(32, "default"), think: 0, estimated: true });
  });

  it("the speed spark gets samples while the reply streams, before any usage", () => {
    const evs: MusterEvent[] = [started("claude", "claude-haiku-5-5"), prompt(0)];
    for (let i = 1; i <= 10; i++) evs.push(chunk(i * 300, "agent", "word ".repeat(20)));
    const t = run(evs).turns[0];
    expect(t.samples.length).toBeGreaterThanOrEqual(5);
    expect(t.samples[t.samples.length - 1].out).toBeGreaterThan(t.samples[0].out);
  });
});

describe("after the reply (the agent's own wrap-up, e.g. its hooks)", () => {
  // a real Haiku turn, 2026-11-17: text done at 3.2 s, its usage at once, the turn's end 10 s later
  const evs = (): MusterEvent[] => [started("claude", "claude-haiku-5-5"), prompt(0), chunk(2_900, "agent", reply.slice(0, 40)), chunk(3_100, "agent", reply.slice(40)),
    { session: S, t: 3_150, type: "message_end", role: "agent" } as MusterEvent, usage(3_206, { output: 169, thought: 48 })];
  it("the line says the agent is still working, not writing, once its message ended", () => {
    expect(E.workingOf(run(evs()))).toMatchObject({ open: true, state: "working" });
  });
  it("the speed is the writing speed: the idle wait before the turn's end does not count", () => {
    const done = [...evs(), usage(13_126, { output: 169, thought: 48, cost_usd: 0.0135 }), end(13_126)];
    const r = rate(run(done))!;
    expect(r).toBeGreaterThan(169 / 3.3);
  });
});

describe("the speed's end is the live count's last change, not the chart's last sample", () => {
  it("a chunk inside the sampling gap still ends the writing time", () => {
    // 100 tokens at 1.0 s, more at 1.1 s (no chart sample: inside its 200 ms gap), the message ends, an unchanged report at 11 s
    const a = "x".repeat(400), b = "y".repeat(400);
    const s0 = run([started("grok", "grok-4.7"), prompt(0), chunk(1_000, "agent", a), chunk(1_100, "agent", b),
      { session: S, t: 1_150, type: "message_end", role: "agent" } as MusterEvent]);
    const out = liveOf(s0).out;
    const s1 = run([started("grok", "grok-4.7"), prompt(0), chunk(1_000, "agent", a), chunk(1_100, "agent", b),
      { session: S, t: 1_150, type: "message_end", role: "agent" } as MusterEvent, usage(11_000, { output: out }), end(11_000)]);
    expect(rate(s1)!).toBeCloseTo(out / 1.1, 0);
  });
});

describe("the working line's state", () => {
  it("thinking before any text, writing while text streams, running a tool, needs you, done", () => {
    const evs: MusterEvent[] = [started("claude", "claude-haiku-5-5"), prompt(0)];
    expect(E.workingOf(run(evs))).toMatchObject({ open: true, state: "thinking", out: 0 });
    evs.push(chunk(100, "agent", "Let me check."));
    expect(E.workingOf(run(evs))).toMatchObject({ state: "writing", estimated: true });
    evs.push({ session: S, t: 200, type: "tool_call", id: "t1", kind: "run", title: "Bash: ls -la", status: "pending", locations: [], tool: "Bash" } as MusterEvent);
    expect(E.workingOf(run(evs))).toMatchObject({ state: "tool", tool: "Bash: ls -la" });
    evs.push({ session: S, t: 250, type: "permission_request", id: "p1", tool: "run", title: "ls -la", options: ["allow_once"] } as MusterEvent);
    expect(E.workingOf(run(evs))).toMatchObject({ state: "needs_you" });
    evs.push({ session: S, t: 300, type: "permission_decided", id: "p1", option: "allow_once", by: "user" } as MusterEvent);
    evs.push({ session: S, t: 400, type: "tool_update", id: "t1", status: "ok", output_delta: "total 0", diff: null } as MusterEvent);
    evs.push(chunk(500, "thought", "Now the answer."));
    expect(E.workingOf(run(evs))).toMatchObject({ state: "thinking" });
    evs.push(usage(600, { output: 30, cost_usd: 0.001 }), end(700));
    expect(E.workingOf(run(evs))).toMatchObject({ open: false, state: "done", out: 30, estimated: false, startT: 0, endT: 700 });
  });
});

describe("the count through the store's structural sharing (live batches)", () => {
  it("every batch's chunks reach the turn the screens read, even when no spark sample is added", async () => {
    const { shareState } = await import("./share");
    let s = run([started("claude", "claude-haiku-5-5"), prompt(0)]);
    let seq = 2;
    // a fast model: one chunk per 10 ms, one store batch per chunk (as the coalescer hands them over per frame)
    for (let i = 1; i <= 50; i++) s = shareState(s, reduceAll(S, [{ seq: ++seq, event: chunk(1000 + i * 10, "agent", `${i}, `) }], s));
    const text = Array.from({ length: 50 }, (_, i) => `${i + 1}, `).join("");
    expect(liveOf(s)).toEqual({ out: textTokens(text, "claude"), think: 0, estimated: true });
  });
});

describe("in-frame coding agent live phase transition view (liveActivityOf)", () => {
  it("transitions across starting -> thinking -> tool_input -> tool -> needs_you -> writing -> done with 4-stage pipeline", () => {
    const s0 = run([started("claude", "claude-opus-5-5")]);
    expect(E.liveActivityOf(s0, true)).toMatchObject({
      open: true,
      phase: "starting",
      stages: [
        { id: "think", status: "active" },
        { id: "tools", status: "idle" },
        { id: "edits", status: "idle" },
        { id: "write", status: "idle" },
      ],
    });

    const evs: MusterEvent[] = [started("claude", "claude-opus-5-5"), prompt(0)];
    // Right after prompt before first chunk: starting
    expect(E.liveActivityOf(run(evs), true)).toMatchObject({
      open: true,
      phase: "starting",
    });

    // Thought streams in: thinking with live thoughtPreview
    evs.push(chunk(120, "thought", "Inspecting session state and checking route health."));
    const aThink = E.liveActivityOf(run(evs), true)!;
    expect(aThink.phase).toBe("thinking");
    expect(aThink.thoughtPreview).toBe("Inspecting session state and checking route health.");
    expect(aThink.stages.find((st) => st.id === "think")?.status).toBe("active");

    // Tool input streams in: tool_input
    evs.push(toolInput(200, 1200));
    const aInput = E.liveActivityOf(run(evs), true)!;
    expect(aInput.phase).toBe("tool_input");
    expect(aInput.stages.find((st) => st.id === "think")?.status).toBe("done");
    expect(aInput.stages.find((st) => st.id === "tools")?.status).toBe("active");

    // Tool call starts: tool
    evs.push({
      session: S,
      t: 300,
      type: "tool_call",
      id: "t1",
      kind: "run",
      title: "cargo test --workspace",
      status: "running",
      locations: ["crates/muster-server/src/lib.rs"],
      tool: "Bash",
    } as MusterEvent);
    const aTool = E.liveActivityOf(run(evs), true)!;
    expect(aTool.phase).toBe("tool");
    expect(aTool.activeTool).toMatchObject({ verb: "Run", target: "crates/muster-server/src/lib.rs" });

    // Permission request: needs_you
    evs.push({
      session: S,
      t: 350,
      type: "permission_request",
      id: "p1",
      tool: "run",
      title: "cargo test --workspace",
      options: ["allow_once"],
    } as MusterEvent);
    expect(E.liveActivityOf(run(evs), true)?.phase).toBe("needs_you");

    // Permission resolved + tool finishes with a file diff
    evs.push({ session: S, t: 400, type: "permission_decided", id: "p1", option: "allow_once", by: "user" } as MusterEvent);
    evs.push({
      session: S,
      t: 500,
      type: "tool_update",
      id: "t1",
      status: "ok",
      output_delta: "test result: ok. 74 passed",
      diff: { path: "src/lib.rs", old: "a\n", new: "a\nb\nc\n" },
    } as unknown as MusterEvent);

    // Agent streams response text: writing
    evs.push(chunk(600, "agent", "All 74 tests pass."));
    const aWrite = E.liveActivityOf(run(evs), true)!;
    expect(aWrite.phase).toBe("writing");
    expect(aWrite.editFiles).toBe(1);
    expect(aWrite.stages.map((st) => [st.id, st.status])).toEqual([
      ["think", "done"],
      ["tools", "done"],
      ["edits", "done"],
      ["write", "active"],
    ]);

    // Turn ends: settled done receipt
    evs.push(usage(700, { output: 42, thought: 18 }), end(800));
    const aDone = E.liveActivityOf(run(evs), false)!;
    expect(aDone).toMatchObject({
      open: false,
      phase: "done",
      out: 42,
      think: 18,
    });
    expect(aDone.stages.every((st) => st.status === "done")).toBe(true);
  });

  it("resolves model reasoning effort tiers and driver-specific technical specs", () => {
    expect(E.detectEffortTier("claude-opus-5-5[1m]", "Opus 5.5 [1M]", null)).toBe("high");
    expect(E.detectEffortTier("gpt-6-astra", "gpt-6-astra (effort high)", null)).toBe("high");
    expect(E.detectEffortTier("gemini-4-carbon-medium", "Gemini 4 Carbon", null)).toBe("medium");
    expect(E.detectEffortTier("haiku", "Haiku 5.5", null)).toBe("low");
    expect(E.detectEffortTier("grok-4.7", "grok-4.7", "xhigh")).toBe("xhigh");

    const claudeHigh = E.effortSpecOf("claude", "high");
    expect(claudeHigh.budgetTokens).toBe(31999);
    expect(claudeHigh.wireProtocol).toContain("budget_tokens: 31999");

    const codexMed = E.effortSpecOf("codex", "medium");
    expect(codexMed.wireProtocol).toContain('reasoningEffort: "medium"');

    const acpXhigh = E.effortSpecOf("grok", "xhigh");
    expect(acpXhigh.wireProtocol).toContain("session/set_config_option");
    expect(acpXhigh.bars).toBe(4);
  });
});
