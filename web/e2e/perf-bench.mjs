#!/usr/bin/env node
// Headless Playwright over-time benchmark runner for Muster itself.
//
// Measures end-to-end startup, screen transitions, Cache & Patcher tab load, and cold vs warm API
// latency against the REAL `muster web --port 0` binary in headless Chromium (never opens a window).
// Appends a timestamped JSONL record to `~/.muster/benchmarks/ui_perf.jsonl` (0o700 dir) and prints
// a crisp comparison table against the previous and baseline runs with speedup/regression flags.
//
// Usage:
//   node web/e2e/perf-bench.mjs [--runs 3] [--label <name>] [--baseline <label>] [--json] [--no-save]
//                               [--out <jsonl-path>] [--home <muster-home-copy>]
//
// Env:
//   MUSTER_BIN=<path/to/muster>         Override binary (default: <repo>/target/debug/muster)
//   MUSTER_BENCH_FILE=<jsonl-path>    Override default ~/.muster/benchmarks/ui_perf.jsonl
//   NO_COLOR=1                      Disable ANSI colors in table output

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import process from "node:process";
import { startMuster, stopMuster, launch, api, root, PY, here, git, until } from "./lib.mjs";

const DEFAULT_BENCH_PATH = process.env.MUSTER_BENCH_FILE
  || path.join(os.homedir(), ".muster", "benchmarks", "ui_perf.jsonl");

const METRIC_SPECS = [
  { key: "server_start_ms", label: "Server start (spawn->link)", unit: "ms" },
  { key: "app_boot_ms", label: "App boot (goto->topbar)", unit: "ms" },
  { key: "nav_fleet_ms", label: "Nav Start -> Fleet", unit: "ms" },
  { key: "nav_routes_ms", label: "Nav Fleet -> Routes", unit: "ms" },
  { key: "nav_doctor_ms", label: "Nav Routes -> Doctor", unit: "ms" },
  { key: "cache_patcher_tab_ms", label: "Tab Cache & Patcher", unit: "ms" },
  { key: "api_patcher_overview_cold_ms", label: "API /patcher/overview cold", unit: "ms" },
  { key: "api_patcher_overview_warm_ms", label: "API /patcher/overview warm", unit: "ms" },
  { key: "api_doctor_ms", label: "API /doctor", unit: "ms" },
];

// ---- CLI parsing --------------------------------------------------------------------------------

function usage() {
  return [
    "Usage: node web/e2e/perf-bench.mjs [options]",
    "",
    "Options:",
    "  --runs <N>          Number of fresh benchmark runs to aggregate (default: 3)",
    "  --label <name>      Optional label recorded with this run (e.g. baseline, after-cache)",
    "  --baseline <label>  Compare against a specific labeled run in history",
    "  --json              Emit machine-readable JSON to stdout (progress logs go to stderr)",
    "  --no-save           Do not append to ~/.muster/benchmarks/ui_perf.jsonl (CI mode)",
    "  --out <path>        Override JSONL history file path",
    "  --home <path>       Copy an existing MUSTER_HOME snapshot into each run's isolated temp home",
    "  -h, --help          Show this help message",
  ].join("\n");
}

function parseArgs(argv) {
  const opts = {
    runs: 3,
    label: null,
    baseline: null,
    json: false,
    save: true,
    out: DEFAULT_BENCH_PATH,
    home: null,
    help: false,
  };

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === "-h" || arg === "--help") {
      opts.help = true;
      continue;
    }
    if (arg === "--json") {
      opts.json = true;
      continue;
    }
    if (arg === "--no-save") {
      opts.save = false;
      continue;
    }

    const eq = arg.indexOf("=");
    const flag = eq >= 0 ? arg.slice(0, eq) : arg;
    const takeValue = () => {
      if (eq >= 0) return arg.slice(eq + 1);
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${flag}`);
      return argv[++i];
    };

    if (flag === "--runs") {
      const raw = takeValue();
      const n = Number(raw);
      if (!Number.isInteger(n) || n < 1 || n > 100) {
        throw new Error(`--runs must be an integer between 1 and 100 (got ${JSON.stringify(raw)})`);
      }
      opts.runs = n;
    } else if (flag === "--label") {
      const val = takeValue().trim();
      if (!val) throw new Error("--label must not be empty");
      opts.label = val;
    } else if (flag === "--baseline") {
      const val = takeValue().trim();
      if (!val) throw new Error("--baseline must not be empty");
      opts.baseline = val;
    } else if (flag === "--out") {
      const val = takeValue().trim();
      if (!val) throw new Error("--out must not be empty");
      opts.out = path.resolve(val);
    } else if (flag === "--home") {
      const val = takeValue().trim();
      if (!val) throw new Error("--home must not be empty");
      opts.home = path.resolve(val);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return opts;
}

// ---- Math & formatting helpers ------------------------------------------------------------------

const round1 = (n) => (n == null || !Number.isFinite(n) ? null : +n.toFixed(1));

function summarizeNumbers(values) {
  const clean = values.filter((v) => typeof v === "number" && Number.isFinite(v)).sort((a, b) => a - b);
  if (!clean.length) return { count: 0, min: null, median: null, p95: null, max: null, mean: null };
  const mid = Math.floor(clean.length / 2);
  const median = clean.length % 2 === 1 ? clean[mid] : (clean[mid - 1] + clean[mid]) / 2;
  const p95Idx = Math.min(clean.length - 1, Math.ceil(clean.length * 0.95) - 1);
  const mean = clean.reduce((a, b) => a + b, 0) / clean.length;
  return {
    count: clean.length,
    min: round1(clean[0]),
    median: round1(median),
    p95: round1(clean[p95Idx]),
    max: round1(clean[clean.length - 1]),
    mean: round1(mean),
  };
}

/**
 * Parse an HTTP `Server-Timing` header per W3C Server Timing spec.
 * Example: `inventory;dur=12.4;desc="cache hit", patcher;dur=48.1`
 */
function parseServerTiming(header) {
  if (!header || typeof header !== "string") return null;
  const trimmed = header.trim();
  if (!trimmed) return null;

  // Split on commas outside double-quoted strings
  const parts = [];
  let buf = "";
  let inQuotes = false;
  let escaped = false;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (escaped) {
      buf += ch;
      escaped = false;
    } else if (ch === "\\" && inQuotes) {
      buf += ch;
      escaped = true;
    } else if (ch === '"') {
      inQuotes = !inQuotes;
      buf += ch;
    } else if (ch === "," && !inQuotes) {
      if (buf.trim()) parts.push(buf.trim());
      buf = "";
    } else {
      buf += ch;
    }
  }
  if (buf.trim()) parts.push(buf.trim());

  const entries = [];
  const byName = {};
  for (const part of parts) {
    // Split params on semicolons outside quotes
    const segs = [];
    let pbuf = "";
    let pq = false;
    let pe = false;
    for (let i = 0; i < part.length; i++) {
      const ch = part[i];
      if (pe) { pbuf += ch; pe = false; }
      else if (ch === "\\" && pq) { pbuf += ch; pe = true; }
      else if (ch === '"') { pq = !pq; pbuf += ch; }
      else if (ch === ";" && !pq) { segs.push(pbuf.trim()); pbuf = ""; }
      else { pbuf += ch; }
    }
    if (pbuf.trim()) segs.push(pbuf.trim());

    const name = segs[0];
    if (!name) continue;
    const entry = { name, dur: null, desc: null };
    for (let j = 1; j < segs.length; j++) {
      const eq = segs[j].indexOf("=");
      if (eq < 0) continue;
      const k = segs[j].slice(0, eq).trim().toLowerCase();
      let v = segs[j].slice(eq + 1).trim();
      if (v.startsWith('"') && v.endsWith('"') && v.length >= 2) {
        v = v.slice(1, -1).replace(/\\(.)/g, "$1");
      }
      if (k === "dur") {
        const num = Number(v);
        if (Number.isFinite(num)) entry.dur = +num.toFixed(2);
      } else if (k === "desc") {
        entry.desc = v;
      }
    }
    entries.push(entry);
    byName[name] = { dur: entry.dur, desc: entry.desc };
  }

  return entries.length ? { raw: trimmed, entries, byName } : null;
}

function getGitInfo() {
  const safeGit = (...args) => {
    try { return git(root, ...args).trim(); } catch { return null; }
  };
  const commit = safeGit("rev-parse", "--short", "HEAD");
  const branch = safeGit("branch", "--show-current") || safeGit("rev-parse", "--abbrev-ref", "HEAD");
  const status = safeGit("status", "--porcelain");
  return { commit, branch, dirty: status ? status.length > 0 : false };
}

// ---- History persistence & comparison -----------------------------------------------------------

function loadHistory(filePath) {
  if (!fs.existsSync(filePath)) return [];
  const raw = fs.readFileSync(filePath, "utf8");
  const records = [];
  for (const line of raw.split("\n")) {
    const t = line.trim();
    if (!t) continue;
    try {
      const parsed = JSON.parse(t);
      if (parsed && typeof parsed === "object" && parsed.metrics) records.push(parsed);
    } catch {
      // ignore any torn JSONL line
    }
  }
  return records;
}

function appendHistory(filePath, record) {
  const dir = path.dirname(filePath);
  fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
  if (process.platform !== "win32") {
    try { fs.chmodSync(dir, 0o700); } catch { /* ignore if non-owner */ }
  }
  if (fs.existsSync(filePath)) {
    const st = fs.lstatSync(filePath);
    if (st.isSymbolicLink() || !st.isFile()) {
      throw new Error(`Refusing to append benchmark record to non-regular file or symlink: ${filePath}`);
    }
  }
  const flags = fs.constants.O_WRONLY | fs.constants.O_CREAT | fs.constants.O_APPEND
    | (fs.constants.O_NOFOLLOW || 0);
  const fd = fs.openSync(filePath, flags, 0o600);
  try {
    const st = fs.fstatSync(fd);
    if (!st.isFile()) {
      throw new Error(`Refusing to append benchmark record to non-regular file: ${filePath}`);
    }
    if (process.platform !== "win32") {
      try { fs.fchmodSync(fd, 0o600); } catch { /* ignore if non-owner */ }
    }
    fs.writeSync(fd, `${JSON.stringify(record)}\n`, null, "utf8");
  } finally {
    fs.closeSync(fd);
  }
}

function pickBaseline(history, baselineLabel) {
  if (!history.length) return { record: null, note: null };
  if (baselineLabel) {
    for (let i = history.length - 1; i >= 0; i--) {
      if (history[i].label === baselineLabel) return { record: history[i], note: null };
    }
    return {
      record: history[0],
      note: `No prior run labeled ${JSON.stringify(baselineLabel)}; falling back to earliest recorded run.`,
    };
  }
  const labeled = history.find((r) => r.label === "baseline");
  return { record: labeled || history[0], note: null };
}

/**
 * Compare current latency (lower is better) against a reference latency.
 * Flags FASTER or REGR when relative change >= 10% and absolute delta clears noise floor.
 */
function compareMetric(cur, ref) {
  if (cur == null || ref == null || !Number.isFinite(cur) || !Number.isFinite(ref)) {
    return { delta_ms: null, pct: null, speedup_x: null, status: "n/a" };
  }
  const delta = cur - ref;
  const pct = ref > 0 ? (delta / ref) * 100 : 0;
  const speedup = cur > 0 && ref > 0 ? ref / cur : null;
  const noiseFloorMs = ref < 10 ? 0.5 : 2.0;
  let status = "flat";
  if (Math.abs(delta) >= noiseFloorMs && Math.abs(pct) >= 10) {
    status = delta < 0 ? "faster" : "regression";
  }
  return {
    delta_ms: round1(delta),
    pct: round1(pct),
    speedup_x: speedup != null ? +speedup.toFixed(2) : null,
    status,
  };
}

// ---- Isolated test environment & browser measurement primitives ---------------------------------

function prepareRunHome(sourceHome) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "muster-bench-home-"));
  if (sourceHome && fs.existsSync(sourceHome)) {
    for (const entry of ["sessions", "launches.jsonl", "turns.jsonl", "probe", "account-state.json"]) {
      const src = path.join(sourceHome, entry);
      if (fs.existsSync(src)) {
        fs.cpSync(src, path.join(dir, entry), { recursive: true });
      }
    }
  }
  return dir;
}

function prepareScratchRepo() {
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), "muster-bench-repo-"));
  git(repo, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(repo, "README.md"), "# muster perf bench\n", "utf8");
  git(repo, "add", "-A");
  git(repo, "commit", "-q", "-m", "init");
  return repo;
}

async function stopMusterAndWait(child) {
  if (!child) return;
  if (child.exitCode !== null || child.signalCode !== null) return;
  const exited = new Promise((resolve) => {
    const timer = setTimeout(resolve, 4000);
    child.once("exit", () => { clearTimeout(timer); resolve(); });
  });
  stopMuster(child);
  await exited;
}

/** Measure a direct authenticated API GET from inside the browser context, returning ms + headers. */
async function measureApiGet(page, apiPath) {
  const res = await page.evaluate(async (p) => {
    const t0 = performance.now();
    const r = await fetch(`/api/v1${p}`, { cache: "no-store" });
    const body = await r.text();
    const ms = performance.now() - t0;
    return {
      ms,
      status: r.status,
      bytes: body.length,
      serverTiming: r.headers.get("server-timing"),
      cacheStatus: r.headers.get("x-muster-cache") || r.headers.get("x-cache") || null,
    };
  }, apiPath);

  return {
    ms: round1(res.ms),
    status: res.status,
    bytes: res.bytes,
    cache_header: res.cacheStatus,
    server_timing: parseServerTiming(res.serverTiming),
  };
}

/**
 * Click a selector (or set hash) inside the page and measure elapsed ms until `readySelector` is
 * present in the DOM (and optional `notSelector` is absent) plus one painted animation frame.
 */
async function measureTransition(page, { clickSelector, hash, readySelector, notSelector = null, timeoutMs = 30000 }) {
  return page.evaluate(async ({ clickSelector, hash, readySelector, notSelector, timeoutMs }) => {
    const t0 = performance.now();
    if (clickSelector) {
      const el = document.querySelector(clickSelector);
      if (!el) throw new Error(`Transition target not found: ${clickSelector}`);
      el.click();
    } else if (hash) {
      window.location.hash = hash;
    }

    const isReady = () => {
      if (!document.querySelector(readySelector)) return false;
      if (notSelector && document.querySelector(notSelector)) return false;
      return true;
    };

    const waitPaint = () => new Promise((resolve) => {
      requestAnimationFrame(() => requestAnimationFrame(() => resolve(performance.now() - t0)));
    });

    if (isReady()) return waitPaint();

    return new Promise((resolve, reject) => {
      let settled = false;
      const finish = (err) => {
        if (settled) return;
        settled = true;
        mo.disconnect();
        clearTimeout(timer);
        if (err) reject(err);
        else waitPaint().then(resolve, reject);
      };
      const mo = new MutationObserver(() => {
        if (isReady()) finish(null);
      });
      mo.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
      const timer = setTimeout(() => {
        finish(new Error(`Timed out after ${timeoutMs}ms waiting for ${readySelector}`));
      }, timeoutMs);
    });
  }, { clickSelector, hash, readySelector, notSelector, timeoutMs });
}

/** Seed a minimal 1-turn fake ACP session (using PY + perf-agent.py) for the Context inspector. */
async function seedContextSession(page, repo) {
  const routesDoc = await api(page, "/routes?agent=grok").catch(() => null);
  const routes = Array.isArray(routesDoc?.routes) ? routesDoc.routes : [];
  const chosenRoute =
    routes.find((r) => !r.disabled && r.health !== "down")?.id
    || routes[0]?.id
    || "grok-4.7";

  const created = await page.evaluate(async ({ cwd, route }) => {
    const r = await fetch("/api/v1/sessions", {
      method: "POST",
      headers: { "X-Muster": "1", "Content-Type": "application/json" },
      body: JSON.stringify({
        agent: "grok",
        build: "default",
        route,
        cwd,
        permission: "bypass",
      }),
    });
    if (!r.ok) {
      const txt = await r.text().catch(() => "");
      throw new Error(`POST /sessions failed (${r.status}): ${txt}`);
    }
    return r.json();
  }, { cwd: repo, route: chosenRoute });

  const sid = created?.id;
  if (!sid) throw new Error("POST /sessions returned no session id");

  await page.evaluate(async (id) => {
    const r = await fetch(`/api/v1/sessions/${id}/prompt`, {
      method: "POST",
      headers: { "X-Muster": "1", "Content-Type": "application/json" },
      body: JSON.stringify({ text: "SHORT 1: perf benchmark context seed" }),
    });
    if (!r.ok) {
      const txt = await r.text().catch(() => "");
      throw new Error(`POST /sessions/${id}/prompt failed (${r.status}): ${txt}`);
    }
  }, sid);

  await until(async () => {
    const s = await api(page, `/sessions/${sid}`);
    return s && s.status === "idle" && Array.isArray(s.turns) && s.turns.length >= 1;
  }, "seeded perf session to finish turn 1", 30000);

  return sid;
}

/** Measure loading the `Cache & patcher` tab inside `#/context/<sid>`. */
async function measureCachePatcherTab(page, baseUrl, sid) {
  await page.goto(`${baseUrl}#/context/${encodeURIComponent(sid)}`, { waitUntil: "domcontentloaded" });
  await page.waitForSelector(".ci-tabs", { state: "visible", timeout: 30000 });
  await page.waitForTimeout(250);

  const ms = await page.evaluate(async () => {
    const buttons = [...document.querySelectorAll(".ci-tabs button")];
    const tabBtn = buttons.find((b) => /cache\s*&\s*patcher/i.test(b.textContent || ""));
    if (!tabBtn) throw new Error("Cache & patcher tab button not found in .ci-tabs");

    const t0 = performance.now();
    tabBtn.click();

    const isReady = () => {
      const active = tabBtn.getAttribute("aria-current") === "location";
      const sec = document.querySelector('[data-section="cache"]');
      if (!active || !sec) return false;
      const cacheLab = sec.querySelector('[data-testid="cache-lab"], .cl-root');
      if (!cacheLab) return false;
      // Wait for PatcherBridge (or fallback card) to finish any initial aria-busy loading pass.
      const patcherSec = sec.querySelector('section[aria-label*="agent-patcher" i]');
      if (patcherSec && patcherSec.getAttribute("aria-busy") === "true") return false;
      return true;
    };

    const waitPaint = () => new Promise((resolve) => {
      requestAnimationFrame(() => requestAnimationFrame(() => resolve(performance.now() - t0)));
    });

    if (isReady()) return waitPaint();

    return new Promise((resolve, reject) => {
      let settled = false;
      const finish = (err) => {
        if (settled) return;
        settled = true;
        mo.disconnect();
        clearTimeout(timer);
        if (err) reject(err);
        else waitPaint().then(resolve, reject);
      };
      const mo = new MutationObserver(() => {
        if (isReady()) finish(null);
      });
      mo.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
      const timer = setTimeout(() => {
        finish(new Error("Timed out after 30000ms waiting for Cache & patcher tab to render"));
      }, 30000);
    });
  });

  return round1(ms);
}

// ---- Single benchmark iteration -----------------------------------------------------------------

async function executeRun(runIndex, totalRuns, { repo, sourceHome, log }) {
  const runHome = prepareRunHome(sourceHome);
  const perfAgent = path.join(here, "perf-agent.py");
  let muster = null;
  let browser = null;
  let seededSid = null;

  try {
    log(`run ${runIndex}/${totalRuns}: starting muster web...`);
    const tServer = performance.now();
    muster = await startMuster({
      cwd: repo,
      stub: ["grok"],
      env: { MUSTER_HOME: runHome },
      args: ["--test-argv", `grok=${JSON.stringify([PY, perfAgent, "perf"])}`],
    });
    const serverStartMs = round1(performance.now() - tServer);
    const baseUrl = muster.url.replace(/\/\?t=.*/, "/");

    const launched = await launch();
    browser = launched.browser;
    const { page, errors } = launched;

    // 1. app_boot_ms: page.goto(muster.url) -> interactive topbar visible & painted
    log(`run ${runIndex}/${totalRuns}: measuring app_boot_ms...`);
    const tBoot = performance.now();
    await page.goto(muster.url, { waitUntil: "domcontentloaded" });
    await page.waitForSelector('header.chrome nav.nav a[href="#/fleet"]', { state: "visible", timeout: 30000 });
    await page.waitForSelector('header.chrome button.search', { state: "visible", timeout: 30000 });
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
    const appBootMs = round1(performance.now() - tBoot);

    // 2. Cold vs warm /api/v1/patcher/overview BEFORE visiting Fleet (Fleet fetches it on mount)
    log(`run ${runIndex}/${totalRuns}: measuring /api/v1/patcher/overview cold vs warm...`);
    const patcherCold = await measureApiGet(page, "/patcher/overview");
    const patcherWarm = await measureApiGet(page, "/patcher/overview");

    // 3. /api/v1/doctor latency + parsed Server-Timing header
    log(`run ${runIndex}/${totalRuns}: measuring /api/v1/doctor...`);
    const doctorApi = await measureApiGet(page, "/doctor");

    // 4. Navigate to Start screen first, let it settle, then measure Start -> Fleet -> Routes -> Doctor
    log(`run ${runIndex}/${totalRuns}: measuring Start -> Fleet -> Routes -> Doctor transitions...`);
    await page.evaluate(() => { window.location.hash = "#/start"; });
    await page.waitForSelector("#start-prompt, .canvas-send, main", { state: "visible", timeout: 30000 });
    await page.waitForTimeout(200);

    const navFleetMs = round1(await measureTransition(page, {
      clickSelector: 'header.chrome nav.nav a[href="#/fleet"]',
      readySelector: '.fl-grid .fl-card, .fl-empty, .rackwrap .err',
      notSelector: '.fl-skel-grid',
    }));
    await page.waitForTimeout(150);

    const navRoutesMs = round1(await measureTransition(page, {
      clickSelector: 'header.chrome nav.nav a[href="#/routes"]',
      readySelector: '.rtx-centre .rb-col, .rtx-centre svg [data-node], .rtx-centre .rm-row, .rtx-empty-card, .rtx-centre .err',
      notSelector: '.rtx-skel',
    }));
    await page.waitForTimeout(150);

    const navDoctorMs = round1(await measureTransition(page, {
      clickSelector: 'header.chrome nav.nav a[href="#/doctor"]',
      readySelector: '.dr-page .dr-rw, .dr-page .dr-banner, .dr-page .err',
      notSelector: '.dr-page .skel',
    }));

    // 5. Cache & Patcher tab load inside Context inspector (#/context/<sid>)
    let cachePatcherTabMs = null;
    let cachePatcherError = null;
    try {
      log(`run ${runIndex}/${totalRuns}: seeding lightweight session for Cache & Patcher tab...`);
      seededSid = await seedContextSession(page, repo);
      log(`run ${runIndex}/${totalRuns}: measuring Cache & Patcher tab load...`);
      cachePatcherTabMs = await measureCachePatcherTab(page, baseUrl, seededSid);
    } catch (e) {
      cachePatcherError = String(e?.message || e);
      log(`run ${runIndex}/${totalRuns}: Cache & Patcher measurement skipped (${cachePatcherError})`);
    } finally {
      if (seededSid) {
        await page.evaluate((id) => fetch(`/api/v1/sessions/${id}/close`, {
          method: "POST",
          headers: { "X-Muster": "1" },
        }).catch(() => undefined), seededSid).catch(() => undefined);
      }
    }

    return {
      run: runIndex,
      metrics: {
        server_start_ms: serverStartMs,
        app_boot_ms: appBootMs,
        nav_fleet_ms: navFleetMs,
        nav_routes_ms: navRoutesMs,
        nav_doctor_ms: navDoctorMs,
        cache_patcher_tab_ms: cachePatcherTabMs,
        api_patcher_overview_cold_ms: patcherCold.ms,
        api_patcher_overview_warm_ms: patcherWarm.ms,
        api_doctor_ms: doctorApi.ms,
      },
      api: {
        patcher_overview_cold: patcherCold,
        patcher_overview_warm: patcherWarm,
        doctor: doctorApi,
      },
      cache_patcher_error: cachePatcherError,
      page_errors: errors,
    };
  } finally {
    if (browser) await browser.close().catch(() => undefined);
    if (muster) await stopMusterAndWait(muster.child);
    fs.rmSync(runHome, { recursive: true, force: true });
  }
}

// ---- Table rendering ----------------------------------------------------------------------------

function makeAnsi(enabled) {
  const wrap = (code) => (s) => (enabled ? `\x1b[${code}m${s}\x1b[0m` : String(s));
  return {
    bold: wrap("1"),
    dim: wrap("2"),
    green: wrap("32"),
    red: wrap("31"),
    yellow: wrap("33"),
    cyan: wrap("36"),
  };
}

function fmtMs(v) {
  return v == null ? "n/a" : `${v.toFixed(1)} ms`;
}

function fmtComparison(cmp, ansi) {
  if (!cmp || cmp.status === "n/a") return ansi.dim("—");
  const sign = cmp.delta_ms > 0 ? "+" : "";
  const pctStr = `${sign}${cmp.pct.toFixed(1)}%`;
  if (cmp.status === "faster") {
    const mult = cmp.speedup_x && cmp.speedup_x >= 1.1 ? ` ${cmp.speedup_x.toFixed(2)}x` : "";
    return ansi.green(`${pctStr}${mult} FAST`);
  }
  if (cmp.status === "regression") {
    return ansi.red(`${pctStr} REGR`);
  }
  return ansi.dim(`${pctStr} flat`);
}

function stripAnsi(s) {
  return String(s).replace(/\x1b\[[0-9;]*m/g, "");
}

function padVisual(s, width, align = "left") {
  const len = stripAnsi(s).length;
  const gap = Math.max(0, width - len);
  return align === "right" ? " ".repeat(gap) + s : s + " ".repeat(gap);
}

function printReport({ record, prev, baseline, baselineNote, comparisons, saved, historyPath }) {
  const useColor = Boolean(process.stdout.isTTY) && !process.env.NO_COLOR;
  const ansi = makeAnsi(useColor);

  const labelPart = record.label ? `  label=${ansi.cyan(record.label)}` : "";
  const gitPart = record.git.commit
    ? `  git=${record.git.commit}${record.git.dirty ? "*" : ""} (${record.git.branch || "detached"})`
    : "";
  console.log("");
  console.log(`${ansi.bold("Muster Headless UI & API Performance Benchmark")}  runs=${record.runs_count}${labelPart}${gitPart}`);
  console.log(ansi.dim(`timestamp=${record.timestamp}  bin=${record.env.muster_bin}  ${record.env.platform}/${record.env.arch}`));
  if (prev) {
    console.log(ansi.dim(`previous: ${prev.timestamp}${prev.label ? ` [${prev.label}]` : ""}${prev.git?.commit ? ` @${prev.git.commit}` : ""}`));
  }
  if (baseline) {
    console.log(ansi.dim(`baseline: ${baseline.timestamp}${baseline.label ? ` [${baseline.label}]` : ""}${baseline.git?.commit ? ` @${baseline.git.commit}` : ""}`));
  }
  if (baselineNote) {
    console.log(ansi.yellow(`note: ${baselineNote}`));
  }
  console.log("");

  const headers = ["Metric", "Median", "Min..Max", "vs Prev", "vs Baseline"];
  const rows = METRIC_SPECS.map((spec) => {
    const st = record.stats[spec.key];
    const med = fmtMs(record.metrics[spec.key]);
    const range = st && st.min != null && st.max != null ? `${st.min.toFixed(1)}..${st.max.toFixed(1)}` : "n/a";
    const vsPrev = fmtComparison(comparisons.vs_previous[spec.key], ansi);
    const vsBase = fmtComparison(comparisons.vs_baseline[spec.key], ansi);
    return [spec.label, med, range, vsPrev, vsBase];
  });

  const widths = headers.map((h, idx) => Math.max(
    h.length,
    ...rows.map((r) => stripAnsi(r[idx]).length),
  ));

  const formatRow = (cols) => [
    padVisual(cols[0], widths[0], "left"),
    padVisual(cols[1], widths[1], "right"),
    padVisual(cols[2], widths[2], "right"),
    padVisual(cols[3], widths[3], "right"),
    padVisual(cols[4], widths[4], "right"),
  ].join("  ");

  console.log(ansi.bold(formatRow(headers)));
  console.log(ansi.dim(widths.map((w) => "-".repeat(w)).join("  ")));
  for (const r of rows) console.log(formatRow(r));
  console.log("");

  // Patcher cache cold -> warm ratio
  const cold = record.metrics.api_patcher_overview_cold_ms;
  const warm = record.metrics.api_patcher_overview_warm_ms;
  if (cold != null && warm != null && warm > 0) {
    const ratio = (cold / warm).toFixed(2);
    const highlight = cold / warm >= 1.5 ? ansi.green(`${ratio}x faster warm`) : `${ratio}x`;
    console.log(`Patcher overview cache: ${fmtMs(cold)} cold -> ${fmtMs(warm)} warm (${highlight})`);
  }

  // Server-Timing breakdown for /api/v1/doctor
  const docTiming = record.server_timing?.doctor;
  if (docTiming && docTiming.entries?.length) {
    const summary = docTiming.entries
      .map((e) => `${e.name}${e.dur != null ? `=${e.dur}ms` : ""}${e.desc ? ` (${e.desc})` : ""}`)
      .join(", ");
    console.log(`Doctor Server-Timing:   ${summary}`);
  } else {
    console.log(ansi.dim("Doctor Server-Timing:   (header not present on /api/v1/doctor)"));
  }

  // Speedup / regression counts
  const countBy = (map, status) => Object.values(map).filter((c) => c.status === status).length;
  const prevFast = countBy(comparisons.vs_previous, "faster");
  const prevRegr = countBy(comparisons.vs_previous, "regression");
  const baseFast = countBy(comparisons.vs_baseline, "faster");
  const baseRegr = countBy(comparisons.vs_baseline, "regression");
  if (prev || baseline) {
    const parts = [];
    if (prev) parts.push(`vs prev: ${prevFast} faster, ${prevRegr} regression${prevRegr === 1 ? "" : "s"}`);
    if (baseline) parts.push(`vs baseline: ${baseFast} faster, ${baseRegr} regression${baseRegr === 1 ? "" : "s"}`);
    console.log(`Summary:                ${parts.join("  |  ")}`);
  }

  if (record.page_errors.length > 0) {
    console.log(ansi.yellow(`Page console/runtime errors (${record.page_errors.length}): ${record.page_errors[0]}`));
  }

  if (saved) {
    console.log(ansi.dim(`Saved JSONL record -> ${historyPath}`));
  } else {
    console.log(ansi.dim("History save skipped (--no-save)"));
  }
  console.log("");
}

// ---- Main ---------------------------------------------------------------------------------------

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    console.log(usage());
    return;
  }

  const log = (msg) => {
    const ts = new Date().toISOString().slice(11, 19);
    console.error(`[perf-bench ${ts}] ${msg}`);
  };

  const repo = prepareScratchRepo();
  const runResults = [];
  try {
    for (let i = 1; i <= opts.runs; i++) {
      runResults.push(await executeRun(i, opts.runs, { repo, sourceHome: opts.home, log }));
    }
  } finally {
    fs.rmSync(repo, { recursive: true, force: true });
  }

  const stats = {};
  const metrics = {};
  for (const spec of METRIC_SPECS) {
    const vals = runResults.map((r) => r.metrics[spec.key]);
    stats[spec.key] = summarizeNumbers(vals);
    metrics[spec.key] = stats[spec.key].median;
  }

  const coldMed = metrics.api_patcher_overview_cold_ms;
  const warmMed = metrics.api_patcher_overview_warm_ms;
  const patcherSpeedupX = coldMed != null && warmMed != null && warmMed > 0
    ? +(coldMed / warmMed).toFixed(2)
    : null;

  // Use the last run that returned a Server-Timing header (if any) for each API endpoint.
  const latestTiming = (field) => {
    for (let i = runResults.length - 1; i >= 0; i--) {
      const t = runResults[i].api?.[field]?.server_timing;
      if (t) return t;
    }
    return null;
  };

  const allErrors = [...new Set(runResults.flatMap((r) => r.page_errors || []))];
  const musterBin = process.env.MUSTER_BIN
    || path.join(root, process.platform === "win32" ? "target/debug/muster.exe" : "target/debug/muster");

  const record = {
    schema: 1,
    timestamp: new Date().toISOString(),
    label: opts.label,
    git: getGitInfo(),
    env: {
      platform: process.platform,
      arch: process.arch,
      node: process.version,
      cpus: os.cpus().length,
      muster_bin: musterBin,
    },
    runs_count: opts.runs,
    metrics,
    derived: {
      patcher_overview_cache_speedup_x: patcherSpeedupX,
    },
    stats,
    server_timing: {
      doctor: latestTiming("doctor"),
      patcher_overview_cold: latestTiming("patcher_overview_cold"),
      patcher_overview_warm: latestTiming("patcher_overview_warm"),
    },
    runs: runResults,
    page_errors: allErrors,
  };

  const history = loadHistory(opts.out);
  const prev = history.length ? history[history.length - 1] : null;
  const { record: baseline, note: baselineNote } = pickBaseline(history, opts.baseline);

  const comparisons = { vs_previous: {}, vs_baseline: {} };
  for (const spec of METRIC_SPECS) {
    comparisons.vs_previous[spec.key] = compareMetric(metrics[spec.key], prev?.metrics?.[spec.key] ?? null);
    comparisons.vs_baseline[spec.key] = compareMetric(metrics[spec.key], baseline?.metrics?.[spec.key] ?? null);
  }

  if (opts.save) {
    appendHistory(opts.out, record);
  }

  if (opts.json) {
    console.log(JSON.stringify({
      record,
      saved: opts.save,
      history_path: opts.save ? opts.out : null,
      previous: prev ? { timestamp: prev.timestamp, label: prev.label, commit: prev.git?.commit ?? null } : null,
      baseline: baseline ? { timestamp: baseline.timestamp, label: baseline.label, commit: baseline.git?.commit ?? null } : null,
      comparisons,
    }, null, 2));
  } else {
    printReport({
      record,
      prev,
      baseline,
      baselineNote,
      comparisons,
      saved: opts.save,
      historyPath: opts.out,
    });
  }
}

main().catch((err) => {
  console.error(`perf-bench failed: ${err?.stack || err}`);
  process.exitCode = 1;
});
