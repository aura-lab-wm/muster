// Cold and warm timing of every read endpoint of the REAL `muster web --port 0`, on a COPY of an muster home.
// Nothing is opened on screen; the source home is only read (its sessions/, launches.jsonl, turns.jsonl,
// probe/ and account-state.json are copied into a fresh temporary folder per run).
//
//   isolated  one fresh server per endpoint: the endpoint is that server's FIRST request, sent the moment
//             the link is printed (cold), then asked three more times (warm = the median)
//   page      one fresh server, then everything the web client asks on its first screen at once
//             (bootstrap, agents, sessions, money, accounts, doctor and every agent's routes)
//   sequence  one fresh server, every endpoint asked once in turn (what each one adds to what the
//             ones before it already loaded)
// Every start also records link_ms: from spawning the process to the printed link (the server's start).
//
// COLD_LAUNCH=first   remove `<home>/cache` before every start (a first-ever launch; the default)
// COLD_LAUNCH=second  start once and let it settle, so every measured start finds what the last one saved
//
// Usage: MUSTER_BIN=<binary> COLD_SRC=~/.muster COLD_OUT=/abs/out.json [COLD_BODIES=/abs/dir] node web/e2e/coldapi.mjs
//   COLD_MODE=isolated|page|sequence|all (default all); COLD_RUNS (isolated: starts per endpoint, the
//   median is reported; default 1); COLD_SETTLE_MS (second launch: the settle wait, default 6000);
//   COLD_ONLY=/agents,/accounts (just these endpoints)
// The Codex account read (it starts `codex app-server`) is off unless COLD_CODEX=on, as in the e2e runs.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { startMuster, stopMuster } from "./lib.mjs";

const SRC = process.env.COLD_SRC || path.join(os.homedir(), ".muster");
const OUT = process.env.COLD_OUT;
const BODIES = process.env.COLD_BODIES;
const MODE = process.env.COLD_MODE || "all";
const RUNS = Number(process.env.COLD_RUNS || 1);
const want = (m) => MODE === "all" || MODE === m;
const links = [];
const LAUNCH = process.env.COLD_LAUNCH || "first";
const SETTLE = Number(process.env.COLD_SETTLE_MS || 6000);
const AGENTS = ["claude", "codex", "grok", "agy", "qwen", "kimi", "dsh", "copilot", "muse"];

/** A fresh copy of the parts of an muster home a read endpoint looks at. The source is never written. */
function copyHome() {
  const dst = fs.mkdtempSync(path.join(os.tmpdir(), "muster-coldapi-home-"));
  for (const e of ["sessions", "launches.jsonl", "turns.jsonl", "probe", "account-state.json"]) {
    const s = path.join(SRC, e);
    if (fs.existsSync(s)) fs.cpSync(s, path.join(dst, e), { recursive: true });
  }
  return dst;
}

function newestSession(home) {
  const p = path.join(home, "launches.jsonl");
  if (!fs.existsSync(p)) return null;
  const lines = fs.readFileSync(p, "utf8").trim().split("\n").reverse();
  for (const l of lines) {
    try {
      const s = JSON.parse(l).session;
      if (s && fs.existsSync(path.join(home, "sessions", s))) return s;
    } catch { /* a torn line */ }
  }
  return null;
}

async function get(base, cookie, p) {
  const t0 = performance.now();
  const r = await fetch(`${base}/api/v1${p}`, { headers: { cookie } });
  const body = await r.text();
  return { ms: performance.now() - t0, status: r.status, bytes: body.length, body };
}

const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "muster-coldapi-cwd-"));
const env = { MUSTER_HOME: "", ...(process.env.COLD_CODEX === "on" ? { MUSTER_CODEX_RATE_LIMITS: "" } : {}) };

async function server(home) {
  if (LAUNCH === "first") fs.rmSync(path.join(home, "cache"), { recursive: true, force: true });
  const t0 = performance.now();
  const a = await startMuster({ cwd: scratch, env: { ...env, MUSTER_HOME: home } });
  links.push(performance.now() - t0);
  const u = new URL(a.url);
  return { a, base: `${u.protocol}//${u.host}`, cookie: `muster_session_${u.port}=${u.searchParams.get("t")}` };
}

async function stop(a) {
  const exited = new Promise((r) => a.child.once("exit", r));
  stopMuster(a.child);
  await exited;
}

const median = (xs) => { const s = [...xs].sort((a, b) => a - b); return s[Math.floor(s.length / 2)]; };

const home = copyHome();
const sid = newestSession(home);
const endpoints = [
  "/bootstrap", "/agents", "/sessions", "/accounts", "/fleet", "/money?since=today", "/money?since=7d", "/doctor",
  ...AGENTS.map((a) => `/routes?agent=${a}`),
  ...(sid ? [`/sessions/${sid}`, `/sessions/${sid}/events`, `/sessions/${sid}/context`] : []),
];
const label = (p) => p.replace(sid || "\u0000", "<id>");
// COLD_ONLY=/agents,/accounts,...: measure just these (isolated and sequence)
if (process.env.COLD_ONLY) {
  const only = process.env.COLD_ONLY.split(",");
  endpoints.splice(0, endpoints.length, ...endpoints.filter((p) => only.includes(label(p))));
}

if (LAUNCH === "second") {
  // the start whose saved state the measured starts find
  const s = await server(home);
  await new Promise((r) => setTimeout(r, SETTLE));
  for (const p of endpoints) await get(s.base, s.cookie, p);
  await stop(s.a);
}

const result = { bin: process.env.MUSTER_BIN || "target/debug/muster", launch: LAUNCH, codex: process.env.COLD_CODEX === "on", runs: RUNS, isolated: [], page: null, sequence: null, link_ms: null };
if (BODIES) fs.mkdirSync(BODIES, { recursive: true });

if (want("isolated")) {
  for (const p of endpoints) {
    const colds = [];
    const warm = [];
    let first;
    for (let r = 0; r < RUNS; r++) {
      const s = await server(home);
      const cold = await get(s.base, s.cookie, p);
      colds.push(cold.ms);
      first ??= cold;
      for (let i = 0; i < 3; i++) warm.push((await get(s.base, s.cookie, p)).ms);
      await stop(s.a);
    }
    if (BODIES) fs.writeFileSync(path.join(BODIES, `${label(p).replace(/[^a-z0-9<>=?]+/gi, "_")}.json`), first.body);
    result.isolated.push({ endpoint: label(p), cold_ms: +median(colds).toFixed(1), cold_max_ms: +Math.max(...colds).toFixed(1), warm_ms: +median(warm).toFixed(1), status: first.status, bytes: first.bytes });
  }
}

if (want("sequence")) {
  const s = await server(home);
  result.sequence = [];
  for (const p of endpoints) {
    const r = await get(s.base, s.cookie, p);
    result.sequence.push({ endpoint: label(p), ms: +r.ms.toFixed(1), status: r.status });
  }
  await stop(s.a);
}

if (want("page")) {
  const s = await server(home);
  const first = ["/bootstrap", "/agents", "/sessions", "/money?since=today", "/accounts", "/doctor", ...AGENTS.map((a) => `/routes?agent=${a}`)];
  const t0 = performance.now();
  const rs = await Promise.all(first.map((p) => get(s.base, s.cookie, p)));
  const all = performance.now() - t0;
  await stop(s.a);
  result.page = { all_ms: +all.toFixed(1), each: first.map((p, i) => ({ endpoint: p, ms: +rs[i].ms.toFixed(1), status: rs[i].status })) };
}

result.link_ms = { median: +median(links).toFixed(1), max: +Math.max(...links).toFixed(1), starts: links.length };
fs.rmSync(home, { recursive: true, force: true });
fs.rmSync(scratch, { recursive: true, force: true });

const pad = (s, n) => String(s).padEnd(n);
console.log(`bin ${result.bin}  launch=${LAUNCH}  codex=${result.codex}  runs=${RUNS}`);
console.log(`server start (spawn -> link): median ${result.link_ms.median} ms, max ${result.link_ms.max} ms over ${result.link_ms.starts} starts`);
if (result.isolated.length) {
  console.log(pad("endpoint", 34), pad("cold ms", 10), pad("cold max", 10), pad("warm ms", 10), "status bytes");
  for (const r of result.isolated) console.log(pad(r.endpoint, 34), pad(r.cold_ms, 10), pad(r.cold_max_ms, 10), pad(r.warm_ms, 10), r.status, r.bytes);
}
if (result.sequence) {
  console.log("sequence (one server, in turn):");
  for (const r of result.sequence) console.log("  ", pad(r.endpoint, 30), r.ms, r.status);
}
if (result.page) {
  console.log(`page: all ${result.page.all_ms} ms`);
  for (const r of result.page.each) console.log("  ", pad(r.endpoint, 30), r.ms, r.status);
}
if (OUT) fs.writeFileSync(OUT, JSON.stringify(result, null, 2));
