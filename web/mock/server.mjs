#!/usr/bin/env node
// Mock of the muster-server API (docs/plans/2026-11-14-step-3-web-desktop.md): REST under /api/v1,
// WS at /ws, `X-Muster: 1` on writes, exact-Origin check. Dev and screenshots only.
//
// Data sources:
//   - agents / routes / doctor / probe sheets: real `muster ... --json` output captured into ./fixtures
//     (home dir rewritten to /Users/me). Routes are reshaped into the contract shape.
//   - session events: the engine's golden event files crates/muster-drivers/tests/golden/*.jsonl,
//     replayed verbatim. Only `t` (golden files are all 0) and, for the demo sessions, the usage
//     token counts and context_used are rewritten so the context tape and counters have something
//     to show. The demo claude session plays claude_turn twice and codex_turn once so every
//     renderer (thought, run, edit with diff, plan) is exercised.
//   - money / fleet: invented numbers, there is no ledger here.
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { WebSocketServer } from "ws";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");
const PORT = Number(process.env.MOCK_PORT ?? 3180);
const DIST = path.resolve(here, "../dist");
const fx = (n) => JSON.parse(fs.readFileSync(path.join(here, "fixtures", n), "utf8"));
const golden = (n) =>
  fs.readFileSync(path.join(root, "crates/muster-drivers/tests/golden", n), "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l));

const agentsDoc = fx("agents.json");
const routesDoc = fx("routes.json");
const doctorDoc = fx("doctor.json");
const probes = fx("probes.json");
const G = { claude: golden("claude_turn.jsonl"), codex: golden("codex_turn.jsonl"), acp: golden("acp_turn.jsonl") };

// ---- routes: raw `muster routes --json` -> contract shape ---------------------------------------
function contractRoute(r, agent) {
  let billing = "unpriced";
  if (r.billing === "subscription") billing = "plan";
  else if (r.billing === "metered") billing = "metered";
  else if (r.billing === "cloud") billing = "free"; // Ollama cloud routes are labelled Free
  else if (r.billing === "local") billing = "local";
  else if (r.group === "rocco") billing = "gpu";
  const mac = /^Mac/.test(r.group ?? "");
  let health = "ok";
  let note = r.where ?? "";
  if (mac) { health = "down"; note = `Not answering on ${/Ollama/.test(r.group) ? ":11434" : ":4105"}`; }
  else if (r.group === "rocco") { health = "cold"; note = "Cold, loads on first message"; }
  let disabled = null;
  if (/fable/i.test(r.id)) { health = "down"; note = "Weekly limit reached, resets Nov 19, 9:00"; disabled = note; }
  if (mac) disabled = note;
  return {
    id: r.id,
    label: r.label,
    model: r.model,
    where: r.where ?? "",
    group: r.kind === "plan" ? (agent === "claude" ? "Anthropic" : r.where) : r.group,
    billing,
    price: r.cost_per_token && r.cost_per_token.in != null ? { in_per_m: r.cost_per_token.in * 1e6, out_per_m: r.cost_per_token.out * 1e6 } : null,
    plan_use: billing === "plan" ? "5h 5% · week 6%" : null,
    context: r.ctx ?? (r.kind === "plan" ? (/\[1m\]/i.test(r.id) ? 1000000 : 200000) : null),
    health,
    note,
    disabled,
    kind: r.kind,
    vision: r.vision ?? null,
    reasoning: r.reasoning ?? null,
  };
}
const routesFor = (agent) => {
  const a = routesDoc.agents.find((x) => x.agent === agent);
  const ag = agentsDoc.agents.find((x) => x.name === agent);
  return { agent, account: launchFor(agent, ag?.builds?.[0]?.name ?? ""), display: ag?.display ?? agent, installed: !!ag?.installed, gateway: { models: routesDoc.gateway?.models ?? 53, error: null }, routes: (a?.routes ?? []).map((r) => contractRoute(r, agent)) };
};

// ---- sessions ---------------------------------------------------------------------------------
const DELAY = { thought: 150, chunk: 60, tool_call: 450, tool_update: 350, plan: 200, usage: 120, turn_end: 400, message_end: 80, rate_limit: 100 };
const NOW0 = Date.now();

/** Rewrite golden events into a session log: stamps `t`, drops session_started/exited framing. */
function turnEvents(golden, { clock, ctx, scale, slow = 1 }) {
  let t = clock;
  let usageIdx = 0;
  const out = [];
  for (const g of golden) {
    if (g.type === "session_started" || g.type === "exited") continue;
    const e = { ...g, session: "" };
    t += slow * (g.type === "chunk" && g.role === "thought" ? DELAY.thought : g.type === "tool_update" && g.status === "ok" ? 1100 : (DELAY[g.type] ?? 100));
    e.t = t;
    if (e.type === "usage") {
      if (scale) {
        if (e.input != null) e.input = Math.round(e.input * scale.input);
        if (e.output != null) e.output = Math.round(e.output * scale.output);
        if (e.thought != null) e.thought = Math.round(e.thought * scale.thought);
        if (e.cache_read != null) e.cache_read = Math.round(e.cache_read * scale.cache);
      }
      if (ctx) {
        e.context_used = ctx.used[Math.min(usageIdx, ctx.used.length - 1)];
        e.context_size = ctx.size;
      }
      usageIdx++;
    }
    out.push(e);
  }
  return { events: out, endT: t };
}

class Session {
  constructor(o) {
    Object.assign(this, { permission: "bypass", status: null, label: "", cost: null, ...o });
    this.log = []; // [{seq, event}]
    this.startedAt = o.startedAt ?? Date.now();
    this.cwd = o.cwd ?? "/Users/me/Projects/muster";
    this.timers = [];
    this.queue = [];
    this.waiting = null;
    this.turnOpen = false;
    this.undone = [];
  }
  emit(event) {
    const e = { ...event, session: this.id };
    const seq = this.log.length + 1;
    this.log.push({ seq, event: e });
    broadcast({ type: "event", session: this.id, seq, event: e });
    if (e.type === "turn_end") {
      this.turnOpen = false;
      const next = this.queue.shift();
      if (next !== undefined) this.timers.push(setTimeout(() => this.runTurn(next), 500));
    }
    if (e.type === "user_prompt" && !this.turnOpen) this.turnOpen = true;
    if (e.type === "permission_request") this.waiting = e.id;
    if (e.type === "permission_decided" && this.waiting === e.id) this.waiting = null;
    if (e.type === "exited") this.exited = true;
    summaryChanged();
  }
  get t() {
    return this.log.length ? this.log[this.log.length - 1].event.t : 0;
  }
  summary() {
    const usage = [...this.log].reverse().find((x) => x.event.type === "usage" && x.event.context_used != null)?.event;
    const turns = this.log.filter((x) => x.event.type === "user_prompt" && !x.event.steer).length;
    const status = this.status ?? (this.exited ? "exited" : this.waiting ? "waiting" : this.turnOpen ? "streaming" : turns ? "idle" : "starting");
    return {
      id: this.id,
      agent: this.agent,
      build: this.build,
      route: this.route,
      label: this.label,
      billing: this.billing,
      status: this.waiting ? "waiting" : this.turnOpen && !this.exited ? "streaming" : status,
      needs_you: !!this.waiting,
      // as the server: only Codex takes a message into its running turn
      native_steer: this.agent === "codex",
      context: usage ? { used: usage.context_used, size: usage.context_size } : null,
      cost: this.cost,
      started_at: new Date(this.startedAt).toISOString(),
      turns,
    };
  }
  detail() {
    const turns = [];
    let cur = null;
    for (const { event: e } of this.log) {
      if (e.type === "user_prompt" && !e.steer) {
        cur = { n: turns.length + 1, title: e.text.slice(0, 80), started_at: new Date(this.startedAt + e.t).toISOString(), ended_at: null, usage: null, cost: null };
        turns.push(cur);
      } else if (cur && e.type === "turn_end") cur.ended_at = new Date(this.startedAt + e.t).toISOString();
    }
    const { turns: _n, ...sum } = this.summary();
    return { ...sum, cwd: this.cwd, permission: this.permission, title: this.label, model_reported: null, queued: this.queue.length, pending_permissions: [], turns };
  }
  changes() {
    const turns = [];
    let n = 0;
    let cur = null;
    for (const { event: e } of this.log) {
      if (e.type === "user_prompt" && !e.steer) { n++; cur = { n, snapshot: `4f2a9${n}c`, files: [] }; turns.push(cur); }
      if (e.type === "tool_update" && e.diff && cur) {
        const u = e.diff.unified ?? `@@ -1 +1 @@\n-${e.diff.old ?? ""}\n+${e.diff.new}\n`;
        const lines = u.split("\n");
        cur.files.push({ path: e.diff.path, added: lines.filter((l) => l.startsWith("+") && !l.startsWith("+++")).length, removed: lines.filter((l) => l.startsWith("-") && !l.startsWith("---")).length });
      }
    }
    const all = turns.flatMap((t) => t.files);
    return { turns: turns.filter((t) => t.files.length), session: { files: new Set(all.map((f) => f.path)).size, added: all.reduce((a, f) => a + f.added, 0), removed: all.reduce((a, f) => a + f.removed, 0) } };
  }
  diffFor(turn, p) {
    let n = 0;
    for (const { event: e } of this.log) {
      if (e.type === "user_prompt" && !e.steer) n++;
      if (n === turn && e.type === "tool_update" && e.diff && e.diff.path === p)
        return { unified: e.diff.unified ?? `@@ -1 +1 @@\n-${e.diff.old ?? ""}\n+${e.diff.new}\n` };
    }
    return null;
  }
  /** Live turn: replays a golden turn paced, honouring `ask` permissions and cancel. */
  runTurn(text, steer = false) {
    this.emit({ type: "user_prompt", t: this.t + 300, text, steer });
    if (steer) return null;
    const src = this.agent === "claude" ? G.claude : this.agent === "codex" ? G.codex : G.acp;
    const { events } = turnEvents(src, { clock: this.t, ctx: null, scale: null });
    const q = events.slice();
    const step = () => {
      const e = q.shift();
      if (!e) return;
      if (this.permission === "ask" && e.type === "tool_call" && !this.askedThisTurn) {
        this.askedThisTurn = true;
        q.unshift(e);
        this.emit({ type: "permission_request", t: this.t + 50, id: `perm-${this.log.length}`, tool: e.kind, title: e.title, options: ["allow_once", "allow_always", "reject_once"] });
        this.resume = step;
        return;
      }
      if (e.type === "turn_end") this.askedThisTurn = false;
      this.emit({ ...e, t: Math.max(e.t, this.t + 20) });
      this.timers.push(setTimeout(step, 260));
    };
    this.timers.push(setTimeout(step, 400));
    return this.log.filter((x) => x.event.type === "user_prompt" && !x.event.steer).length;
  }
}

const sessions = new Map();
let nextId = 5;

function seedDemo() {
  const R = (n) => Date.now() - n * 60_000;
  // 1. claude: Opus 5.5 on the plan, turn 3 streaming (held before turn_end).
  const s1 = new Session({ id: "s1", agent: "claude", build: "standard", route: "claude-opus-5-5[1m]", label: "Claude Code · Opus 5.5 · Anthropic plan", billing: "plan", startedAt: R(41), cost: { charged_usd: 0, est_usd: 3.1 } });
  const scale = { input: 300, output: 15, thought: 9, cache: 85 };
  const ctxs = [[18000, 52000, 80000], [96000, 125000, 151000], [214000]];
  let clock = 0;
  s1.emit({ type: "session_started", t: 0, agent: "claude", build: "standard", route: "claude-opus-5-5[1m]", model_reported: "claude-fake-1", agent_session_id: "11111111-2222-3333-4444-555555555555", capabilities: {} });
  const prompts = ["Read the registry", "Wire the registry into main", "Add a --json flag to muster agents and cover it with a test."];
  for (let i = 0; i < 3; i++) {
    s1.emit({ type: "user_prompt", t: clock + 400, text: prompts[i] });
    const { events, endT } = turnEvents(i === 2 ? G.codex : G.claude, { clock: clock + 600, ctx: { used: ctxs[i], size: 1000000 }, scale: i === 2 ? { input: 4.2, output: 75, thought: 42, cache: 353 } : scale, slow: i === 2 ? 8 : 1 });
    const out = i === 2 ? events.filter((e) => e.type !== "turn_end" && e.type !== "rate_limit") : events;
    if (i === 2) { // the last usage of the held turn carries the cache figure
      for (const e of out) if (e.type === "usage" && e.cache_read != null) e.cache_read = 212000;
    }
    out.forEach((e) => s1.emit(e));
    clock = endT + 60_000;
  }
  s1.log.forEach(() => {});
  sessions.set("s1", s1);

  // 2. codex: waiting on a permission.
  const s2 = new Session({ id: "s2", agent: "codex", build: "default", route: "gpt-6-astra", label: "Codex · gpt-6-astra · ChatGPT plan", billing: "plan", startedAt: R(18), cost: { charged_usd: 0, est_usd: 1.2 } });
  s2.emit({ type: "session_started", t: 0, agent: "codex", build: "default", route: "gpt-6-astra", model_reported: "gpt-fake", agent_session_id: "thread-1", capabilities: {} });
  s2.emit({ type: "user_prompt", t: 300, text: "Run the muster tests and fix whatever fails." });
  const c2 = turnEvents(G.codex, { clock: 500, ctx: { used: [193800], size: 258400 }, scale: { input: 40, output: 40, thought: 40, cache: 40 } });
  c2.events.forEach((e) => s2.emit(e));
  s2.emit({ type: "user_prompt", t: c2.endT + 20_000, text: "Now run the full suite." });
  s2.emit({ type: "permission_request", t: c2.endT + 21_000, id: "perm-1", tool: "run", title: "cargo test -p muster", options: ["allow_once", "allow_always", "reject_once"] });
  sessions.set("s2", s2);

  // 3. grok: done.
  const s3 = new Session({ id: "s3", agent: "grok", build: "default", route: "grok-4.7", label: "Grok · grok-4.7 · your plan", billing: "plan", startedAt: R(34), status: "done", cost: { charged_usd: 0, est_usd: 0.6 } });
  s3.emit({ type: "session_started", t: 0, agent: "grok", build: "default", route: "grok-4.7", model_reported: "fake-model-1", agent_session_id: "fake-session-1", capabilities: {} });
  s3.emit({ type: "user_prompt", t: 300, text: "Summarise the registry module." });
  turnEvents(G.acp, { clock: 500, ctx: { used: [30000, 88000], size: 200000 }, scale: null }).events.forEach((e) => s3.emit(e));
  sessions.set("s3", s3);

  // 4. qwen: metered, idle.
  const s4 = new Session({ id: "s4", agent: "qwen", build: "default", route: "claude-nearai-qwen3.8-27b-abliterated", label: "Qwen Code · Qwen3.8-27B · NEAR AI", billing: "metered", startedAt: R(9), status: "idle", cost: { charged_usd: 0.004, est_usd: 0.004 } });
  s4.emit({ type: "session_started", t: 0, agent: "qwen", build: "default", route: "claude-nearai-qwen3.8-27b-abliterated", model_reported: "Qwen3.8-27B", agent_session_id: "q-1", capabilities: {} });
  s4.emit({ type: "user_prompt", t: 300, text: "What does the meter front door do?" });
  turnEvents(G.acp, { clock: 500, ctx: { used: [9000, 23600], size: 262144 }, scale: null }).events.forEach((e) => s4.emit(e));
  sessions.set("s4", s4);
}

// ---- accounts (invented, fake addresses) ---------------------------------------------------------
// The API's shape: the email masked, the key a digest that never holds the address.
const acct = (key, email, name, org, plan) => ({ key, label: `${org ?? name} (${plan})`, email, name, org, plan });
const ACCT = {
  claude: acct("email-sha256:0000000000000d01", "d***@example.test", "Demo", "Demo Lab", "Team"),
  codex: acct("openai:fake-workspace-1", "c***@example.test", "Codex Demo", null, "Pro"),
};
const launchFor = (agent, build) => {
  const a = ACCT[agent] ?? null;
  const prov = { claude: "Anthropic", codex: "OpenAI" }[agent] ?? agent;
  const bad = agent === "kimi" ? "not_signed_in" : "signed_in";
  const fix = bad === "not_signed_in" ? "Kimi Code is not signed in: run `kimi login`" : null;
  return { agent, build, provider: prov.toLowerCase(), provider_label: prov, kind: a ? "account" : "signed_in", label: a?.label ?? "signed in (identity not stored)", account: a, source: "mock", note: "", state: bad, state_reason: fix ?? "", fix };
};
const accountsDoc = () => ({
  agents: agentsDoc.agents.map((a) => ({ agent: a.name, display: a.display ?? a.name, provider: a.name, provider_label: launchFor(a.name, "").provider_label, default_build: a.builds[0]?.name ?? null, builds: a.builds.map((b) => launchFor(a.name, b.name)) })),
  hub: { reachable: true, error: null, active: ACCT.claude, accounts: [], accounts_error: null },
});

// ---- money / fleet (invented) -----------------------------------------------------------------
const money = (since) => ({
  charged: since === "today"
    ? { total_usd: 0.8, by_agent: { qwen: 0.31, kimi: 0.49 }, by_provider: { "NEAR AI": 0.31, "abliteration.ai": 0.49 }, by_billing: { plan: 0, metered: 0.8, gpu: 0, local: 0 } }
    : { total_usd: 4.12, by_agent: { qwen: 1.84, kimi: 1.62, claude: 0.66 }, by_provider: { "NEAR AI": 1.84, "abliteration.ai": 1.62, "Ollama cloud": 0.66 }, by_billing: { plan: 0, metered: 4.12, gpu: 0, local: 0 } },
  since,
  est: { api_value_usd: since === "today" ? 4.9 : 38.4, estimate: true, note: "API value from the price table; not what was charged" },
  plan_windows: [
    { provider: "Anthropic", account: { key: ACCT.claude.key, label: ACCT.claude.label }, window: "5 hours", used_pct: 5, resets_at: new Date(Date.now() + 3 * 3600e3).toISOString(), age_s: 40 },
    { provider: "Anthropic", account: { key: ACCT.claude.key, label: ACCT.claude.label }, window: "week", used_pct: 6, resets_at: new Date(Date.now() + 4 * 86400e3).toISOString(), age_s: 40 },
    { provider: "OpenAI", account: { key: ACCT.codex.key, label: ACCT.codex.label }, window: "week", used_pct: 41, resets_at: new Date(Date.now() + 2 * 86400e3).toISOString(), age_s: 310 },
    { provider: "xAI", window: "week", used_pct: 12, resets_at: new Date(Date.now() + 5 * 86400e3).toISOString(), age_s: 4300 },
  ],
  balances: [
    { provider: "NEAR AI", usd: 18.42, cap_usd: 50, age_s: 95 },
    { provider: "abliteration.ai", usd: 12.07, cap_usd: null, age_s: 95 },
    { provider: "Ollama cloud", usd: 31.93, cap_usd: 40, age_s: 7200 },
  ],
  sources: ["rocco meter ledger (spend.jsonl)", "plan windows from agent statusline caches"],
});

const fleet = () =>
  agentsDoc.agents.map((a) => {
    const used = [...sessions.values()].filter((s) => s.agent === a.name);
    const last = used[used.length - 1];
    const g = doctorDoc.agents.find((d) => d.name === a.name);
    return {
      agent: a.name,
      account: launchFor(a.name, a.builds[0]?.name ?? ""),
      version: a.version,
      driver: a.driver,
      builds: a.builds.map((b) => b.name),
      patch_state: a.patch?.state ?? null,
      sessions_7d: used.length + (a.name === "claude" ? 14 : a.name === "codex" ? 9 : 2),
      last_route: last?.route ?? null,
      health: g && !g.start_allowed ? "down" : a.installed ? "ok" : "down",
      display: a.display ?? a.name,
      patch_drift: null,
      last_started_at: last ? new Date(last.startedAt).toISOString() : null,
      health_reason: g && !g.start_allowed ? "no headless command" : null,
    };
  });

// ---- http ---------------------------------------------------------------------------------------
const clients = new Set();
function broadcast(m) {
  const s = JSON.stringify(m);
  for (const c of clients) if (c.readyState === 1) c.send(s);
}
let summaryTimer = null;
function summaryChanged() {
  if (summaryTimer) return;
  summaryTimer = setTimeout(() => {
    summaryTimer = null;
    broadcast({ type: "sessions", sessions: [...sessions.values()].map((s) => s.summary()) });
  }, 30);
}

const okOrigin = (req) => {
  const o = req.headers.origin;
  return !o || o === `http://127.0.0.1:${PORT}` || o === `http://localhost:${PORT}` || /^http:\/\/(127\.0\.0\.1|localhost):3181$/.test(o);
};
const json = (res, code, body) => {
  res.writeHead(code, { "content-type": "application/json", "cache-control": "no-store" });
  res.end(JSON.stringify(body));
};
const readBody = (req) =>
  new Promise((resolve) => {
    let b = "";
    req.on("data", (c) => (b += c));
    req.on("end", () => { try { resolve(b ? JSON.parse(b) : {}); } catch { resolve({}); } });
  });

const MIME = { ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".woff": "font/woff", ".txt": "text/plain", ".png": "image/png", ".json": "application/json" };

async function api(req, res, url) {
  const p = url.pathname.replace(/^\/api\/v1/, "");
  const m = req.method;
  if (m !== "GET" && req.headers["x-muster"] !== "1") return json(res, 403, { error: "missing X-Muster header" });
  const parts = p.split("/").filter(Boolean);
  if (m === "GET") {
    if (p === "/bootstrap") return json(res, 200, { version: "0.1.0-mock", platform: "macos", port: PORT, home: "/Users/me", cwd_default: "/Users/me/Projects/muster", theme: "system", branch: "main" });
    if (p === "/agents") return json(res, 200, agentsDoc.agents);
    if (p === "/routes") return json(res, 200, routesFor(url.searchParams.get("agent") ?? "claude"));
    if (p === "/doctor") return json(res, 200, { ...doctorDoc, probes: probes.map((sheet) => ({ agent: sheet.agent, sheet })) });
    if (p === "/accounts") return json(res, 200, accountsDoc());
    if (p === "/fleet") return json(res, 200, fleet());
    if (p === "/money") return json(res, 200, money(url.searchParams.get("since") === "7d" ? "7d" : "today"));
    if (p === "/sessions") return json(res, 200, [...sessions.values()].map((s) => s.summary()));
    const s = sessions.get(parts[1]);
    if (parts[0] === "sessions" && s) {
      if (parts.length === 2) return json(res, 200, s.detail());
      if (parts[2] === "events") {
        const since = Number(url.searchParams.get("since") ?? 0);
        const events = s.log.filter((x) => x.seq > since);
        return json(res, 200, { events, next: s.log.length, live: !s.exited });
      }
      if (parts[2] === "statusline") {
        const reason = s.exited ? "the session has ended" : s.agent === "claude" ? "no statusLine command in your Claude settings" : "only Claude Code has a status line";
        return json(res, 200, { supported: false, reason, command: null, refresh_ms: 0, ansi: "", error: null, t: Date.now() });
      }
      if (parts[2] === "changes") return json(res, 200, s.changes());
      if (parts[2] === "diff") {
        const d = s.diffFor(Number(url.searchParams.get("turn")), url.searchParams.get("path"));
        return d ? json(res, 200, d) : json(res, 404, { error: "no such diff" });
      }
    }
    return json(res, 404, { error: "not found" });
  }
  // writes
  const body = await readBody(req);
  if (p === "/sessions" && m === "POST") {
    const a = agentsDoc.agents.find((x) => x.name === body.agent);
    const g = doctorDoc.agents.find((x) => x.name === body.agent);
    if (!a || (g && !g.start_allowed)) return json(res, 400, { error: `${body.agent}: no headless command found` });
    if (/dsh|banned/i.test(body.route ?? "")) return json(res, 400, { error: "banned route" });
    const id = `s${nextId++}`;
    const route = routesFor(body.agent).routes.find((r) => r.id === body.route);
    const s = new Session({ id, agent: body.agent, build: body.build, route: body.route, label: route?.label ?? body.route, billing: route?.billing ?? "unpriced", permission: body.permission, cwd: body.cwd, cost: { charged_usd: 0, est_usd: 0 } });
    sessions.set(id, s);
    s.emit({ type: "session_started", t: 0, agent: body.agent, build: body.build, route: body.route, model_reported: route?.model ?? null, agent_session_id: null, capabilities: {} });
    return json(res, 200, { id });
  }
  const s = sessions.get(parts[1]);
  if (parts[0] !== "sessions" || !s) return json(res, 404, { error: "not found" });
  switch (parts[2]) {
    case "prompt": {
      if (s.turnOpen) { s.queue.push(String(body.text ?? "")); return json(res, 200, { turn: null }); }
      return json(res, 200, { turn: s.runTurn(String(body.text ?? "")) });
    }
    case "steer": s.runTurn(String(body.text ?? ""), true); return json(res, 200, { ok: true });
    case "cancel": {
      s.timers.forEach(clearTimeout);
      s.queue = [];
      s.waiting = null;
      if (s.turnOpen) s.emit({ type: "turn_end", t: s.t + 50, stop_reason: "cancelled", duration_ms: 0 });
      return json(res, 200, { ok: true });
    }
    case "permission": {
      if (s.waiting !== body.request_id) return json(res, 404, { error: "no such pending request" });
      s.emit({ type: "permission_decided", t: s.t + 20, id: body.request_id, option: body.option, by: "user" });
      if (s.resume && body.option.startsWith("allow")) { const r = s.resume; s.resume = null; setTimeout(r, 200); }
      else if (s.resume) { s.resume = null; s.emit({ type: "turn_end", t: s.t + 50, stop_reason: "refused", duration_ms: 0 }); s.askedThisTurn = false; }
      return json(res, 200, { ok: true });
    }
    case "model": return json(res, 200, { ok: true });
    case "close": s.emit({ type: "exited", t: s.t + 10, code: 0, signal: null }); s.status = "done"; return json(res, 200, { ok: true });
    case "undo":
      if (s.turnOpen) return json(res, 409, { error: "a turn is running: stop it first" });
      return json(res, 200, { ok: true, redo_ref: "refs/muster/redo/" + Date.now().toString(36), restored: 2, removed: 0 });
    default: return json(res, 404, { error: "not found" });
  }
}

const server = http.createServer(async (req, res) => {
  const url = new URL(req.url, `http://127.0.0.1:${PORT}`);
  if (!okOrigin(req)) return json(res, 403, { error: "bad origin" });
  try {
    if (url.pathname.startsWith("/api/v1/")) return await api(req, res, url);
    let file = url.pathname === "/" || url.pathname === "/menubar" ? "/index.html" : url.pathname; // the menu bar popover is the same page
    const full = path.join(DIST, path.normalize(file).replace(/^(\.\.[/\\])+/, ""));
    if (!full.startsWith(DIST) || !fs.existsSync(full) || fs.statSync(full).isDirectory()) {
      if (!fs.existsSync(DIST)) return json(res, 404, { error: "web/dist missing: run `npm run build`, or use the Vite dev server" });
      res.writeHead(404); return res.end("not found");
    }
    res.writeHead(200, { "content-type": MIME[path.extname(full)] ?? "application/octet-stream", "content-security-policy": "default-src 'self'; connect-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'" });
    fs.createReadStream(full).pipe(res);
  } catch (e) {
    json(res, 500, { error: String(e) });
  }
});

const wss = new WebSocketServer({ noServer: true });
server.on("upgrade", (req, socket, head) => {
  if (new URL(req.url, "http://x").pathname !== "/ws" || !okOrigin(req)) { socket.destroy(); return; }
  wss.handleUpgrade(req, socket, head, (ws) => {
    clients.add(ws);
    ws.on("close", () => clients.delete(ws));
    ws.send(JSON.stringify({ type: "sessions", sessions: [...sessions.values()].map((s) => s.summary()) }));
    if (process.env.MOCK_RESYNC) setTimeout(() => { ws.send(JSON.stringify({ type: "resync" })); ws.send(JSON.stringify({ type: "sessions", sessions: [...sessions.values()].map((s) => s.summary()) })); }, 1500);
  });
});

seedDemo();
server.listen(PORT, "127.0.0.1", () => console.log(`muster mock on http://127.0.0.1:${PORT}`));
