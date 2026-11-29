import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import type { MusterEvent } from "../api/types";
import { contextTape, ganttOf, initSession, needsYou, permissionVerb, reduceAll, reduceEvent, tapeKey } from "./events";
import { diffTexts, parseUnified } from "./diff";

const golden = (name: string): MusterEvent[] =>
  readFileSync(resolve(__dirname, "../../../crates/muster-drivers/tests/golden", name), "utf8")
    .split("\n").filter(Boolean).map((l) => JSON.parse(l) as MusterEvent);

const rows = (s: ReturnType<typeof reduceAll>) => s.items.flatMap((i) => (i.k === "trace" ? i.rows : []));
const at = (evs: MusterEvent[]): MusterEvent[] => evs.map((e, i) => ({ ...e, t: i * 100 }) as MusterEvent);

describe("golden claude turn", () => {
  const evs = at(golden("claude_turn.jsonl"));
  const s = reduceAll("sess-1", evs.map((event, i) => ({ seq: i + 1, event })));

  it("opens one turn and closes it on turn_end", () => {
    expect(s.turns).toHaveLength(1);
    expect(s.open).toBeNull();
    expect(s.turns[0].durationMs).toBe(1234);
    expect(s.turns[0].stopReason).toBe("end_turn");
    expect(s.exitCode).toBe(0);
    expect(s.lastSeq).toBe(evs.length);
  });

  it("builds the transcript: agent text is joined, thoughts and tools go to the trace", () => {
    const agent = s.items.filter((i) => i.k === "agent");
    expect(agent.map((a) => (a.k === "agent" ? a.text : ""))).toEqual(["Checking now\nok", "pong"]);
    expect(rows(s).map((r) => [r.n, r.kind])).toEqual([[1, "thought"], [2, "run"]]);
  });

  it("times trace rows from event t and closes them", () => {
    const [thought, run] = rows(s);
    expect(thought.startMs).toBe(100);
    expect(thought.endMs).toBe(200);
    expect(run.status).toBe("ok");
    expect(run.endMs).toBe(evs.findIndex((e) => e.type === "tool_update") * 100);
    expect(run.output).toBe("total 0");
  });

  it("takes the turn's latest usage snapshot (replace, not add) and tracks context", () => {
    const u = s.turns[0].usage;
    expect(u).toMatchObject({ input: 7, output: 49, thought: 12, cacheRead: 2500, cacheWrite: 500 });
    expect(s.context).toEqual({ used: 1504, size: 1000000 });
    expect(s.turns[0].costUsd).toBe(0.01);
    expect(s.rateLimits.seven_day.usedPct).toBe(73);
  });

  it("counts every event type, including the ones with no screen yet", () => {
    expect(s.counts.chunk).toBe(4);
    expect(s.counts.usage).toBe(3);
    expect(s.counts.rate_limit).toBe(1);
  });
});

describe("golden codex turn", () => {
  const s = reduceAll("sess-1", at(golden("codex_turn.jsonl")).map((event) => ({ event })));
  it("takes the plan and a unified diff", () => {
    expect(s.plan.map((p) => p.status)).toEqual(["done", "running", "pending"]);
    const d = s.items.find((i) => i.k === "diff");
    expect(d && d.k === "diff" && [d.diff.path, d.diff.added, d.diff.removed]).toEqual(["/work/a.txt", 1, 1]);
    expect(s.turns[0].files["/work/a.txt"]).toEqual({ added: 1, removed: 1 });
  });
});

describe("golden acp turn", () => {
  const s = reduceAll("sess-1", at(golden("acp_turn.jsonl")).map((event) => ({ event })));
  it("diffs old/new texts when no unified diff is given", () => {
    const d = s.items.find((i) => i.k === "diff");
    expect(d && d.k === "diff" && d.diff.lines.map((l) => l.kind + ":" + l.text)).toEqual(["del:one", "add:two"]);
  });
  it("keeps context from the usage event that has one", () => {
    expect(s.context).toEqual({ used: 1234, size: 200000 });
  });
});

describe("turns and the context tape", () => {
  const usage = (t: number, used: number): MusterEvent => ({ session: "s", t, type: "usage", input: 1, output: 1, thought: null, cache_read: null, cache_write: null, context_used: used, context_size: 1000, cost_usd: null, source: "stream" });
  const end = (t: number): MusterEvent => ({ session: "s", t, type: "turn_end", stop_reason: "end_turn", duration_ms: 1 });
  const prompt = (t: number, text: string): MusterEvent => ({ session: "s", t, type: "user_prompt", text });
  const s = reduceAll("s", [prompt(0, "a"), usage(1, 20), usage(2, 80), end(3), prompt(4, "b"), usage(5, 150), end(6), prompt(7, "c"), usage(8, 190)].map((event) => ({ event })));

  it("segments are the base plus the growth of each turn, the open turn is live", () => {
    expect(contextTape(s)).toEqual([
      { kind: "base", turn: null, tokens: 20, live: false },
      { kind: "turn", turn: 1, tokens: 60, live: false },
      { kind: "turn", turn: 2, tokens: 70, live: false },
      { kind: "turn", turn: 3, tokens: 40, live: true },
    ]);
  });

  it("a prompt during a turn is a steer inside the same turn, not a new turn", () => {
    const x = reduceAll("s", [prompt(0, "a"), { session: "s", t: 1, type: "user_prompt", text: "b", steer: true } as MusterEvent].map((event) => ({ event })));
    expect(x.turns).toHaveLength(1);
    expect(x.items.filter((i) => i.k === "user")).toHaveLength(2);
  });

  it("reduceEvent does not mutate its input", () => {
    const before = initSession("s");
    const after = reduceEvent(before, prompt(0, "x"));
    expect(before.turns).toHaveLength(0);
    expect(after.turns).toHaveLength(1);
  });

  it("gantt positions are fractions of the turn span", () => {
    const x = reduceAll("s", [
      prompt(0, "go"),
      { session: "s", t: 100, type: "tool_call", id: "a", kind: "read", title: "r", status: "running", locations: ["f"] },
      { session: "s", t: 300, type: "tool_update", id: "a", status: "ok", output_delta: null, diff: null },
      end(1000),
    ].map((event) => ({ event }) as { event: MusterEvent }));
    const trace = x.items.find((i) => i.k === "trace");
    if (!trace || trace.k !== "trace") throw new Error();
    const g = ganttOf(trace.rows[0], x.turns[0], x.lastT);
    expect(g.left).toBeCloseTo(0.1);
    expect(g.width).toBeCloseTo(0.2);
  });
});

describe("pending permissions (the needs-you inbox)", () => {
  const req: MusterEvent = { session: "s", t: 5, type: "permission_request", id: "p1", tool: "run", title: "cargo test -p muster", options: ["allow_once", "allow_always", "reject_once"] };
  it("a request is pending until decided", () => {
    const a = reduceAll("s", [{ event: req }]);
    expect(needsYou({ s: a })).toEqual([{ session: "s", perm: { id: "p1", tool: "run", title: "cargo test -p muster", options: ["allow_once", "allow_always", "reject_once"], t: 5 } }]);
    const b = reduceEvent(a, { session: "s", t: 6, type: "permission_decided", id: "p1", option: "allow_once", by: "user" });
    expect(needsYou({ s: b })).toEqual([]);
    expect(b.decided).toEqual([{ id: "p1", option: "allow_once", by: "user" }]);
  });
  it("a replayed duplicate request is not doubled", () => {
    const a = reduceAll("s", [{ event: req }, { event: req }]);
    expect(a.pending).toHaveLength(1);
  });
  it("verbs", () => {
    expect(permissionVerb("run")).toBe("Wants to run a command");
    expect(permissionVerb("mcp__x")).toBe("Wants to use mcp__x");
  });
});

describe("diff", () => {
  it("parses a unified diff with line numbers", () => {
    const r = parseUnified("@@ -39,2 +39,3 @@ enum Cmd\n enum Cmd {\n-    Agents,\n+    A,\n+    B,\n");
    expect(r.lines.map((l) => [l.kind, l.a, l.b])).toEqual([["ctx", 39, 39], ["del", 40, null], ["add", null, 40], ["add", null, 41]]);
  });
  it("diffs two texts and trims context", () => {
    const r = diffTexts("1\n2\n3\n4\n5\n6\n7\n8\n9", "1\n2\n3\n4\nX\n6\n7\n8\n9");
    expect(r.lines.filter((l) => l.kind !== "ctx").map((l) => l.text)).toEqual(["5", "X"]);
    expect(r.lines.length).toBe(6);
  });
});

describe("usage semantics", () => {
  const base = { session: "s", t: 0 } as const;
  const usage = (t: number, o: Partial<Extract<MusterEvent, { type: "usage" }>>): MusterEvent =>
    ({ ...base, t, type: "usage", input: null, output: null, thought: null, cache_read: null, cache_write: null, context_used: null, context_size: null, cost_usd: null, source: "stream", ...o }) as MusterEvent;
  const user = (t: number): MusterEvent => ({ ...base, t, type: "user_prompt", text: "go" }) as MusterEvent;
  const end = (t: number): MusterEvent => ({ ...base, t, type: "turn_end", stop_reason: "end_turn", duration_ms: 5 }) as MusterEvent;

  it("replaces populated fields (cumulative snapshots) and never adds them", () => {
    const s = reduceAll("s", [user(0), usage(1, { input: 3, output: 5, cache_read: 100 }), usage(2, { output: 10 }), usage(3, { input: 4, output: 10 })].map((event, i) => ({ seq: i + 1, event })));
    expect(s.turns).toHaveLength(1);
    expect(s.turns[0].usage).toMatchObject({ input: 4, output: 10, cacheRead: 100 });
    expect(s.turns[0].samples.map((x) => x.out)).toEqual([5, 10, 10]);
  });

  it("attaches usage that trails turn_end to that turn, not to a new one", () => {
    const evs = [user(0), usage(1, { output: 5 }), end(2), usage(3, { output: 9, cost_usd: 0.5 }), user(4)];
    const s = reduceAll("s", evs.map((event, i) => ({ seq: i + 1, event })));
    expect(s.turns).toHaveLength(2); // the second prompt is turn 2, and only it
    expect(s.turns[0].usage.output).toBe(9);
    expect(s.turns[0].costUsd).toBe(0.5);
    expect(s.turns[1].prompt).toBe("go");
    expect(s.turns[1].usage.output).toBe(0);
  });

  it("opens a turn for usage only when there is none at all", () => {
    const s = reduceAll("s", [{ seq: 1, event: usage(1, { output: 2 }) }]);
    expect(s.turns).toHaveLength(1);
  });

  it("'From cache' is the last call's own cache read, never a turn's running sum", () => {
    // two calls each read 40k of a 93k context from the cache; the turn's sum (80k) follows with no per-call figure
    const call = (t: number) => usage(t, { context_used: 93_000, cache_read: 40_000, context_cache_read: 40_000 } as never);
    const sum = usage(3, { cache_read: 80_000, context_cache_read: null } as never);
    const s = reduceAll("s", [{ seq: 1, event: user(0) }, { seq: 2, event: call(1) }, { seq: 3, event: call(2) }, { seq: 4, event: sum }]);
    expect(s.cacheRead).toBe(40_000);
    // a row recorded before the per-call field existed keeps the old rule
    const old = reduceAll("s", [{ seq: 1, event: user(0) }, { seq: 2, event: usage(1, { cache_read: 7 }) }]);
    expect(old.cacheRead).toBe(7);
  });

  it("the compaction point is the agent's own report, not a fixed 80%", () => {
    const snap = (at: number | null, max: number): MusterEvent => ({ ...base, t: 9, type: "context_usage", snapshot: { autocompact_threshold: at, max } } as never);
    expect(reduceAll("s", [{ seq: 1, event: user(0) }]).compactAt).toBeNull();
    expect(reduceAll("s", [{ seq: 1, event: snap(967_000, 1_000_000) }]).compactAt).toBeCloseTo(0.967);
    expect(reduceAll("s", [{ seq: 1, event: snap(null, 1_000_000) }]).compactAt).toBeNull();
    // a later report replaces it: compaction switched off clears the marker
    const off = { ...base, t: 10, type: "context_usage", snapshot: { autocompact_threshold: 800_000, autocompact_enabled: false, max: 1_000_000 } } as never;
    expect(reduceAll("s", [{ seq: 1, event: snap(800_000, 1_000_000) }, { seq: 2, event: off }]).compactAt).toBeNull();
  });

  it("a call of the next turn with no per-call figure does not keep the last turn's, even at the same size", () => {
    const a = usage(1, { context_used: 5_000, cache_read: 1_000, context_cache_read: 1_000 } as never);
    const b = usage(5, { context_used: 5_000, cache_read: 9_000, context_cache_read: null } as never);
    const s = reduceAll("s", [{ seq: 1, event: user(0) }, { seq: 2, event: a }, { seq: 3, event: end(2) }, { seq: 4, event: user(3) }, { seq: 5, event: b }]);
    expect(s.cacheRead).toBeNull();
  });

  it("never keeps a cache read larger than the context it belongs to (seen: 169k from cache next to 88k of 1M)", () => {
    // an older row: no per-call field, cache_read is the turn's running sum, larger than the context
    const old = usage(1, { context_used: 88_000, context_size: 1_000_000, cache_read: 169_000 } as never);
    const s = reduceAll("s", [{ seq: 1, event: user(0) }, { seq: 2, event: old }]);
    expect(s.cacheRead).toBeNull();
    // a per-call figure above its own row's context is not the context's either
    const bad = usage(1, { context_used: 5_000, cache_read: 9_000, context_cache_read: 9_000 } as never);
    expect(reduceAll("s", [{ seq: 1, event: user(0) }, { seq: 2, event: bad }]).cacheRead).toBeNull();
    // a row with no context_used is checked against the context held
    const a = usage(1, { context_used: 5_000, cache_read: 1_000, context_cache_read: 1_000 } as never);
    const b = usage(2, { cache_read: 7_000 } as never);
    expect(reduceAll("s", [{ seq: 1, event: user(0) }, { seq: 2, event: a }, { seq: 3, event: b }]).cacheRead).toBeNull();
    // equal is fine
    const eq = usage(1, { context_used: 5_000, cache_read: 5_000, context_cache_read: 5_000 } as never);
    expect(reduceAll("s", [{ seq: 1, event: user(0) }, { seq: 2, event: eq }]).cacheRead).toBe(5_000);
  });

  it("a new call with no per-call cache figure does not keep the previous call's", () => {
    const a = usage(1, { context_used: 93_000, cache_read: 40_000, context_cache_read: 40_000 } as never);
    const b = usage(2, { context_used: 1_000, cache_read: 41_000, context_cache_read: null } as never);
    expect(reduceAll("s", [{ seq: 1, event: user(0) }, { seq: 2, event: a }, { seq: 3, event: b }]).cacheRead).toBeNull();
  });
});

describe("the session's context bar (Astra review #8, #9)", () => {
  const base = { session: "s", t: 0 } as const;
  const user = (t: number): MusterEvent => ({ ...base, t, type: "user_prompt", text: "go" }) as MusterEvent;
  const usage = (t: number, used: number, cache: number | null = null): MusterEvent => ({ ...base, t, type: "usage", input: 1, output: 1, thought: null, cache_read: cache, cache_write: null, context_used: used, context_size: 1_000_000, context_cache_read: cache, cost_usd: null, source: "stream" }) as MusterEvent;
  const chunk = (t: number): MusterEvent => ({ ...base, t, type: "chunk", role: "agent", text: "more words " }) as MusterEvent;
  const compaction = (t: number, before: number, after: number): MusterEvent => ({ ...base, t, type: "compaction", before, after }) as MusterEvent;
  const end = (t: number): MusterEvent => ({ ...base, t, type: "turn_end", stop_reason: "end_turn", duration_ms: 5 }) as MusterEvent;

  it("#8: after a compaction the tape adds up to the new total and the cache is gone", () => {
    const s = reduceAll("s", [{ event: user(0) }, { event: usage(1, 80_000, 70_000) }, { event: compaction(2, 80_000, 10_000) }]);
    expect(s.context?.used).toBe(10_000);
    expect(s.cacheRead).toBeNull();
    expect(contextTape(s).reduce((a, x) => a + x.tokens, 0)).toBe(10_000);
    // and the next turn grows on top of what the compaction left
    const t = reduceAll("s", [{ event: end(3) }, { event: user(4) }, { event: usage(5, 14_000) }], s);
    const tape = contextTape(t);
    expect(tape.reduce((a, x) => a + x.tokens, 0)).toBe(14_000);
    expect(tape.at(-1)).toMatchObject({ kind: "turn", turn: 2, tokens: 4_000 });
  });

  it("#9: a streamed chunk does not change what the bar draws (its memo key), a usage report does", () => {
    const s1 = reduceAll("s", [{ event: user(0) }, { event: usage(1, 9_000, 4_000) }]);
    const s2 = reduceEvent(s1, chunk(2));
    const s3 = reduceEvent(s2, chunk(3));
    expect(s2.turns).not.toBe(s1.turns); // the turns array is new on every chunk (the old comparator re-rendered)
    expect(tapeKey(s2)).toBe(tapeKey(s1));
    expect(tapeKey(s3)).toBe(tapeKey(s1));
    expect(tapeKey(reduceEvent(s3, usage(4, 9_500, 4_000)))).not.toBe(tapeKey(s1));
  });
});

describe("folded bar and panel agree on the cache (seen on a real Claude-via-rocco session)", () => {
  it("a repeat of the last call's context (Claude's result row, a turn sum in cache_read) keeps that call's own cache read", () => {
    const base = { session: "s", t: 0 } as const;
    const u = (t: number, used: number, cache: number): MusterEvent => ({ ...base, t, type: "usage", input: 1, output: 1, thought: null, cache_read: cache, cache_write: null, context_used: used, context_size: 1_000_000, cost_usd: null, source: "stream" }) as MusterEvent;
    const s = reduceAll("s", [{ event: { ...base, t: 0, type: "user_prompt", text: "go" } as MusterEvent }, { event: u(1, 48_764, 48_617) }, { event: u(2, 48_805, 48_763) }, { event: u(3, 48_805, 192_921) }]);
    expect(s.cacheRead).toBe(48_763);
  });
});

describe("context version rows", () => {
  const ev = (o: Record<string, unknown>) => ({ session: "s", ...o }) as MusterEvent;
  const init = (t: number) => ev({ t, type: "session_started", agent: "claude", build: "standard", route: null, model_reported: "m", agent_session_id: "a", capabilities: null });
  const ver = (t: number, n: number, via: string) => ev({ t, type: "context_version", n, reason: "apply", summary: `v${n}`, applied_via: via, total_before: null, total_after: null });
  const turn = (t: number, text: string) => [ev({ t, type: "user_prompt", text }), ev({ t: t + 2, type: "chunk", role: "agent", text: `answer ${text}` }), ev({ t: t + 3, type: "message_end", role: "agent" }), ev({ t: t + 4, type: "turn_end", duration_ms: 4, stop_reason: "end_turn" })];
  const order = (s: ReturnType<typeof reduceAll>) => s.items.map((i) => (i.k === "version" ? `v${i.n}@${i.turn}` : i.k === "user" ? `user@${i.turn}` : i.k === "agent" ? `agent@${i.turn}` : i.k));

  it("puts a version applied through a restart at the init that confirmed it, even when its commit lands after the turn", () => {
    const [p2, c2, e2, end2] = turn(20, "two");
    const s = reduceAll("s", [init(0), ...turn(1, "one"), p2, init(21), c2, e2, end2, ver(30, 2, "resume")].map((event) => ({ event })));
    expect(order(s)).toEqual(["user@1", "agent@1", "user@2", "v2@2", "agent@2"]);
  });

  it("keeps a live version where it was announced, and a commit inside the turn does not split the answer", () => {
    const [p2, c2, e2, end2] = turn(20, "two");
    const more = ev({ t: 22, type: "chunk", role: "agent", text: " more" });
    const s = reduceAll("s", [init(0), ...turn(1, "one"), p2, init(21), c2, ver(21, 2, "live+resume"), more, e2, end2, ver(40, 3, "live")].map((event) => ({ event })));
    expect(order(s)).toEqual(["user@1", "agent@1", "user@2", "v2@2", "agent@2", "v3@2"]);
    const answer = s.items.find((i) => i.k === "agent" && i.turn === 2);
    expect(answer && answer.k === "agent" ? answer.text : "").toBe("answer two more");
  });
});
