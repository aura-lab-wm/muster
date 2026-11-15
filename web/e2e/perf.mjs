// Rendering smoothness, headless: the REAL `aura web` with a fake ACP agent (e2e/perf-agent.py), a seeded
// session of 200 short turns, then five measurements in headless Chromium (playwright-core), each in a
// fresh context (cold cache) with the CPU throttled (PERF_CPU, default 4x) so the numbers have room to move.
//   load       first contentful paint, the Sessions screen interactive (composer + transcript), JS bytes, layout shift
//   stream     a CHUNKS-chunk reply with tool cards: long tasks, slow frames, React commits, time until the last chunk shows
//   scroll     the expanded 200-turn transcript scrolled top to bottom: slow frames, expand time
//   switch     click each nav item: time until its main content has painted (first visit and second visit)
//   palette    Cmd-K to the dialog painted
// Usage: cargo build -p aura && (cd web && npm ci && npm run build) && cargo build -p aura &&
//        PERF_OUT=/abs/out.json node web/e2e/perf.mjs      (AURA_BIN=<binary> picks another build)
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { chromium } from "playwright-core";
import { startAura, stopAura, chromePath, git, root, here, PY } from "./lib.mjs";

const OUT = process.env.PERF_OUT;
const CPU = Number(process.env.PERF_CPU || 6);
const TURNS = Number(process.env.PERF_TURNS || 300);
const CHUNKS = Number(process.env.PERF_CHUNKS || 4000);
const ONLY = process.env.PERF_ONLY || ""; // load | stream | scroll | switch: run one section (load is the one worth repeating with PERF_RUNS)
const want = (n) => !ONLY || ONLY === n;
const RUNS = Number(process.env.PERF_RUNS || 1);

const repo = fs.mkdtempSync(path.join(os.tmpdir(), "aura-perf-repo-"));
const home = fs.mkdtempSync(path.join(os.tmpdir(), "aura-perf-home-"));
git(repo, "init", "-q", "-b", "main");
fs.writeFileSync(path.join(repo, "a.txt"), "one\n");
git(repo, "add", "-A");
git(repo, "commit", "-q", "-m", "init");

const agent = path.join(here, "perf-agent.py");
const aura = await startAura({
  cwd: repo, stub: ["grok"], env: { AURA_HOME: home },
  args: ["--test-argv", `grok=${JSON.stringify([PY, agent, "perf"])}`],
});

// Injected into every page before its scripts: frame probe, long tasks, layout shift, React commit counter.
const PROBE = `(() => {
  const P = window.__perf = { on: false, deltas: [], last: 0, commits: 0, lt: [], cls: 0, fcp: null };
  const hook = { supportsFiber: true, renderers: new Map(), inject() { return 1; }, onCommitFiberRoot() { P.commits++; }, onCommitFiberUnmount() {}, onPostCommitFiberRoot() {}, checkDCE() {}, isDisabled: false };
  window.__REACT_DEVTOOLS_GLOBAL_HOOK__ = hook;
  const loop = (t) => { if (P.on) { if (P.last) P.deltas.push(t - P.last); P.last = t; } requestAnimationFrame(loop); };
  requestAnimationFrame(loop);
  try { new PerformanceObserver((l) => { for (const e of l.getEntries()) P.lt.push([e.startTime, e.duration]); }).observe({ type: "longtask", buffered: true }); } catch {}
  try { new PerformanceObserver((l) => { for (const e of l.getEntries()) if (!e.hadRecentInput) P.cls += e.value; }).observe({ type: "layout-shift", buffered: true }); } catch {}
  try { new PerformanceObserver((l) => { for (const e of l.getEntries()) if (e.name === "first-contentful-paint") P.fcp = e.startTime; }).observe({ type: "paint", buffered: true }); } catch {}
  P.start = () => { P.on = true; P.deltas = []; P.last = 0; P.commits = 0; P.t0 = performance.now(); P.lt = P.lt.filter((x) => false); };
  P.stop = () => { P.on = false; const t1 = performance.now(); return { t0: P.t0, t1 }; };
  P.raf2 = () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  P.until = (sel, ms = 20000) => new Promise((res) => {
    const t0 = performance.now();
    const tick = () => { if (document.querySelector(sel)) res(true); else if (performance.now() - t0 > ms) res(false); else requestAnimationFrame(tick); };
    tick();
  });
})();`;

function summarize(deltas, lt, commits, ms) {
  const d = deltas.slice().sort((a, b) => a - b);
  const q = (p) => (d.length ? +d[Math.min(d.length - 1, Math.floor(p * d.length))].toFixed(1) : null);
  const jank = deltas.reduce((a, x) => a + Math.max(0, x - 16.7), 0);
  return {
    frames: deltas.length,
    slow32: deltas.filter((x) => x > 32).length,
    slow50: deltas.filter((x) => x > 50).length,
    maxFrameMs: d.length ? +d[d.length - 1].toFixed(1) : null,
    p95FrameMs: q(0.95),
    jankMs: Math.round(jank),
    longTasks: lt.length,
    longTaskTotalMs: Math.round(lt.reduce((a, x) => a + x[1], 0)),
    longTaskMaxMs: lt.length ? Math.round(Math.max(...lt.map((x) => x[1]))) : 0,
    reactCommits: commits,
    commitsPerSec: ms > 0 ? +(commits / (ms / 1000)).toFixed(1) : null,
    windowMs: Math.round(ms),
  };
}

async function fresh(browser, url, { throttle = true, profile = false } = {}) {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
  await ctx.addInitScript(PROBE);
  const page = await ctx.newPage();
  const cdp = await ctx.newCDPSession(page);
  if (throttle && CPU > 1) await cdp.send("Emulation.setCPUThrottlingRate", { rate: CPU });
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  if (profile) { await cdp.send("Profiler.enable"); await cdp.send("Profiler.setSamplingInterval", { interval: 400 }); await cdp.send("Profiler.start"); }
  if (url) await page.goto(url, { waitUntil: "commit" });
  return { ctx, page, cdp, errors };
}

const post = (page, p, body) => page.evaluate(([p, body]) => fetch(`/api/v1${p}`, { method: "POST", headers: { "X-Aura": "1", "Content-Type": "application/json" }, body: JSON.stringify(body ?? {}) }).then((r) => r.json()), [p, body]);
const get = (page, p) => page.evaluate((p) => fetch(`/api/v1${p}`).then((r) => r.json()), p);
async function idle(page, sid, turns) {
  for (let i = 0; i < 20000; i++) {
    const s = await get(page, `/sessions/${sid}`);
    if (s.status === "idle" && s.turns.length >= turns) return;
    await new Promise((r) => setTimeout(r, 10));
  }
  throw new Error("session never went idle");
}

const log = (m) => console.error(`[perf ${new Date().toISOString().slice(11, 19)}] ${m}`);
const browser = await chromium.launch({ headless: true, executablePath: chromePath() });
const result = { cpuThrottle: CPU, turns: TURNS, chunks: CHUNKS, runs: RUNS, when: new Date().toISOString(), commit: git(root, "rev-parse", "--short", "HEAD").trim() };
try {
  // ---- seed (not measured, no throttle): one session, TURNS short turns, then a second small one -------------------------------
  const seed = await fresh(browser, aura.url, { throttle: false });
  await seed.page.waitForLoadState("networkidle");
  const origin = new URL(aura.url).origin;
  const mk = async () => (await post(seed.page, "/sessions", { agent: "grok", build: "default", route: "grok-4.7", cwd: repo, permission: "bypass" })).id;
  const sid = await mk();
  for (let n = 1; n <= TURNS; n++) {
    await post(seed.page, `/sessions/${sid}/prompt`, { text: `SHORT ${n}: read the file and report` });
    await idle(seed.page, sid, n);
    if (n % 50 === 0) log(`seeded ${n} turns`);
  }
  const extra = [];
  for (let i = 0; i < 4; i++) extra.push(await mk());
  await seed.ctx.close();
  console.log("seeded session", sid, "with", TURNS, "turns");
  const sessionUrl = `${aura.url}#/sessions/${sid}`;
  // Fleet's content is painted when a DATA row exists. ".rk-row" alone also matches the always-present header and the loading skeleton.
  const FLEET_DATA = '.rk-row[role="row"]:not(.rk-hdr) .rk-nm';
  const COMPOSER = '[aria-label="Message to the agent"]';

  log("load");
  // ---- load ------------------------------------------------------------------------------------------------------------------
  const loads = [];
  for (let r = 0; r < (want("load") ? RUNS : 0); r++) {
    const { ctx, page, cdp, errors } = await fresh(browser, sessionUrl, { profile: !!process.env.PERF_PROFILE_LOAD });
    await page.evaluate(([c]) => new Promise((res) => {
      const t = () => { if (document.querySelector(c) && document.querySelector(".sx-msg")) requestAnimationFrame(() => { window.__perf.interactive = performance.now(); res(); }); else requestAnimationFrame(t); };
      t();
    }), [COMPOSER]);
    if (process.env.PERF_PROFILE_LOAD) result.loadProfile = await topFunctions((await cdp.send("Profiler.stop")).profile);
    const early = await page.evaluate(() => performance.getEntriesByType("resource").filter((e) => /\.js(\?|$)/.test(e.name)).reduce((a, e) => a + (e.transferSize || e.encodedBodySize || 0), 0));
    await page.waitForTimeout(2500); // idle prefetches, late shifts
    const m = await page.evaluate(() => ({
      fcp: window.__perf.fcp, interactive: window.__perf.interactive, cls: window.__perf.cls,
      jsAll: performance.getEntriesByType("resource").filter((e) => /\.js(\?|$)/.test(e.name)).reduce((a, e) => a + (e.transferSize || e.encodedBodySize || 0), 0),
      jsFiles: performance.getEntriesByType("resource").filter((e) => /\.js(\?|$)/.test(e.name)).length,
      cssBytes: performance.getEntriesByType("resource").filter((e) => /\.css(\?|$)/.test(e.name)).reduce((a, e) => a + (e.transferSize || e.encodedBodySize || 0), 0),
    }));
    loads.push({ fcpMs: Math.round(m.fcp), interactiveMs: Math.round(m.interactive), jsBytesAtInteractive: early, jsBytesAfterIdle: m.jsAll, jsFiles: m.jsFiles, cssBytes: m.cssBytes, cls: +m.cls.toFixed(4), pageErrors: errors.length });
    await ctx.close();
  }
  if (loads.length) result.load = med(loads);

  log("stream");
  // ---- stream -------------------------------------------------------------------------------------------------------------------
  if (want("stream")) {
    const { ctx, page, cdp, errors } = await fresh(browser, sessionUrl);
    await page.waitForSelector(COMPOSER);
    await page.waitForTimeout(800);
    const trace = process.env.PERF_TRACE ? await startTrace(browser) : null;
    if (process.env.PERF_PROFILE) { await cdp.send("Profiler.enable"); await cdp.send("Profiler.setSamplingInterval", { interval: 400 }); await cdp.send("Profiler.start"); }
    await page.evaluate(() => window.__perf.start());
    const t0 = Date.now();
    await post(page, `/sessions/${sid}/prompt`, { text: `STREAM ${CHUNKS} a long reply` });
    await page.waitForFunction(() => document.body.innerText.includes("END-OF-STREAM"), null, { timeout: 180000, polling: 100 });
    const shownMs = Date.now() - t0;
    const w = await page.evaluate(() => { const w = window.__perf.stop(); const P = window.__perf; return { ...w, deltas: P.deltas, lt: P.lt.filter((x) => x[0] >= w.t0), commits: P.commits, dom: document.getElementsByTagName("*").length }; });
    if (trace) result.streamTrace = await trace.stop();
    if (process.env.PERF_PROFILE) result.streamProfile = await topFunctions((await cdp.send("Profiler.stop")).profile);
    await page.waitForTimeout(500);
    w.gap = await page.evaluate(() => { const el = document.querySelector(".sx-scroll"); return el ? Math.round(el.scrollHeight - el.scrollTop - el.clientHeight) : null; });
    w.atBottom = w.gap !== null && w.gap < 60;
    w.jump = await page.evaluate(() => !!document.querySelector(".sx-jump"));
    result.stream = { ...summarize(w.deltas, w.lt, w.commits, w.t1 - w.t0), lastChunkShownMs: shownMs, atBottomAtEnd: w.atBottom, bottomGapPx: w.gap, jumpButtonShown: w.jump, domNodes: w.dom, pageErrors: errors.length };
    await idle(page, sid, TURNS + 1);
    // ---- follow: a reader who scrolls up during a stream is left alone; "Jump to latest" brings the following back ----
    await post(page, `/sessions/${sid}/prompt`, { text: "STREAM 1500 follow check" });
    await page.waitForFunction(() => document.body.innerText.includes("follow check") && document.querySelector(".sx-cur"), null, { timeout: 60000 });
    await page.waitForTimeout(700);
    await page.mouse.move(600, 450);
    await page.mouse.wheel(0, -900);
    await page.waitForTimeout(300);
    const top1 = await page.evaluate(() => document.querySelector(".sx-scroll").scrollTop);
    await page.waitForTimeout(900); // the stream keeps growing the page meanwhile
    const away = await page.evaluate(() => { const el = document.querySelector(".sx-scroll"); return { top: el.scrollTop, gap: el.scrollHeight - el.scrollTop - el.clientHeight, jump: !!document.querySelector(".sx-jump") }; });
    if (process.env.PERF_SHOTS) await page.screenshot({ path: path.join(process.env.PERF_SHOTS, "scrolled-up-during-stream.png") });
    await page.waitForFunction(() => document.body.innerText.includes("END-OF-STREAM"), null, { timeout: 60000 });
    let resumed = null;
    const btn = page.getByRole("button", { name: "Jump to latest" });
    if (await btn.count()) {
      await btn.click();
      await page.waitForTimeout(300);
      resumed = await page.evaluate(() => { const el = document.querySelector(".sx-scroll"); return { gap: Math.round(el.scrollHeight - el.scrollTop - el.clientHeight), jump: !!document.querySelector(".sx-jump") }; });
    }
    result.follow = { heldWhileScrolledUp: Math.abs(away.top - top1) <= 2, driftPx: Math.round(away.top - top1), gapWhileAwayPx: Math.round(away.gap), jumpButtonShown: away.jump, afterJump: resumed };
    await idle(page, sid, TURNS + 2);
    await ctx.close();
  }

  log("scroll");
  // ---- scroll: the whole transcript expanded, scrolled top to bottom ----------------------------------------------------
  if (want("scroll")) {
    const { ctx, page } = await fresh(browser, sessionUrl);
    await page.waitForSelector(".sx-collapsed");
    await page.waitForTimeout(500);
    const exp = await page.evaluate(async (want) => {
      const b = document.querySelector(".sx-collapsed");
      const t0 = performance.now();
      b.click();
      await new Promise((r) => { const t = () => (document.querySelectorAll(".sx-thead").length >= want ? requestAnimationFrame(() => requestAnimationFrame(r)) : requestAnimationFrame(t)); t(); });
      return { ms: performance.now() - t0, heads: document.querySelectorAll(".sx-thead").length, dom: document.getElementsByTagName("*").length };
    }, TURNS);
    await page.waitForTimeout(500);
    const sc = await page.evaluate(async () => {
      const el = document.querySelector(".sx-scroll");
      const P = window.__perf;
      el.scrollTop = 0;
      await P.raf2();
      const h0 = el.scrollHeight;
      P.start();
      // a fast wheel: 300 px a frame until the end (the height is read every frame; it may move as rows are laid out)
      await new Promise((r) => { const t = () => { el.scrollTop += 300; if (el.scrollTop + el.clientHeight >= el.scrollHeight - 1 || P.deltas.length > 1500) r(); else requestAnimationFrame(t); }; requestAnimationFrame(t); });
      const w = P.stop();
      return { ...w, deltas: P.deltas, lt: P.lt.filter((x) => x[0] >= w.t0), commits: P.commits, scrollHeight: el.scrollHeight, h0 };
    });
    result.scroll = { expandMs: Math.round(exp.ms), turnsRendered: exp.heads, domNodes: exp.dom, scrollHeightPx: sc.h0, scrollHeightEndPx: sc.scrollHeight, ...summarize(sc.deltas, sc.lt, sc.commits, sc.t1 - sc.t0) };
    await ctx.close();
  }

  log("switch");
  // ---- screen switches ---------------------------------------------------------------------------------------------------------
  if (want("switch")) {
    const { ctx, page } = await fresh(browser, sessionUrl);
    await page.waitForSelector(COMPOSER);
    await page.waitForTimeout(1500);
    const screens = [["Routes", ".rtx-pane"], ["Fleet", FLEET_DATA], ["Money", ".mn-sec"], ["Doctor", ".dr-rw"], ["Sessions", ".sx-scroll"]];
    const go = (name, sel) => page.evaluate(async ([name, sel]) => {
      const a = [...document.querySelectorAll('nav[aria-label="Screens"] a')].find((x) => x.textContent === name);
      const t0 = performance.now();
      a.click();
      // the screen frame (page head, or the session pane) and then its data-backed content
      const head = name === "Sessions" || name === "Routes" ? sel : "main h1";
      const okH = await window.__perf.until(head);
      await window.__perf.raf2();
      const h = performance.now() - t0;
      const ok = await window.__perf.until(sel);
      await window.__perf.raf2();
      return { frame: okH ? Math.round(h) : null, content: ok ? Math.round(performance.now() - t0) : null };
    }, [name, sel]);
    const first = {}, second = {};
    for (const [n, s] of screens) { first[n] = await go(n, s); await page.waitForTimeout(400); }
    for (const [n, s] of screens) { second[n] = await go(n, s); await page.waitForTimeout(400); }
    result.switch = { firstVisit: first, secondVisit: second };
    // Proof that a held /fleet response cannot satisfy the Fleet timing: with the response never delivered, the loading
    // skeleton and header are on screen (the old ".rk-row" selector matches them) but no data row ever is.
    {
      const held = await fresh(browser, null);
      await held.page.route("**/api/v1/fleet", () => new Promise(() => undefined));
      await held.page.goto(sessionUrl, { waitUntil: "commit" });
      await held.page.waitForSelector(COMPOSER);
      await held.page.evaluate(() => [...document.querySelectorAll('nav[aria-label="Screens"] a')].find((x) => x.textContent === "Fleet").click());
      await held.page.waitForSelector(".rk-row", { timeout: 20000 });
      await held.page.waitForTimeout(3000);
      const m = await held.page.evaluate((sel) => ({ oldSelector: document.querySelectorAll(".rk-row").length, dataSelector: document.querySelectorAll(sel).length }), FLEET_DATA);
      result.switch.heldFleet = m;
      if (m.oldSelector === 0 || m.dataSelector !== 0) throw new Error(`a held /fleet must show rk-row markup but no data row: ${JSON.stringify(m)}`);
      await held.ctx.close();
    }
    // ---- palette ---------------------------------------------------------------------------------------------------------------
    const pal = [];
    for (let i = 0; i < 5; i++) {
      pal.push(round(await page.evaluate(async () => {
        const t0 = performance.now();
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true }));
        const ok = await window.__perf.until('[role="dialog"]');
        await window.__perf.raf2();
        const ms = performance.now() - t0;
        window.dispatchEvent(new KeyboardEvent("keydown", { key: "k", ctrlKey: true, bubbles: true }));
        await window.__perf.raf2();
        return ok ? ms : null;
      })));
      await page.waitForTimeout(150);
    }
    result.palette = { openMs: pal, medianMs: pal.slice().sort((a, b) => a - b)[2] };
    await ctx.close();
  }
} finally {
  await browser.close();
  stopAura(aura.child);
}

/** PERF_PROFILE=1 (build with --sourcemap, SOURCEMAP_DIR=web/dist): self time per source function during the stream. */
async function topFunctions(profile) {
  const self = new Map();
  const byId = new Map(profile.nodes.map((n) => [n.id, n]));
  profile.samples.forEach((id, i) => self.set(id, (self.get(id) || 0) + (profile.timeDeltas[i] || 0)));
  const dir = process.env.SOURCEMAP_DIR;
  const maps = new Map();
  let SMC = null;
  if (dir) SMC = (await import("source-map-js")).SourceMapConsumer;
  const agg = {};
  for (const [id, us] of self) {
    const cf = byId.get(id).callFrame;
    let key = `${cf.functionName || "(anon)"} ${cf.url.split("/").pop()}:${cf.lineNumber}`;
    if (SMC && cf.url.endsWith(".js") && cf.url.includes("/assets/")) {
      const f = path.join(dir, "assets", cf.url.split("/").pop() + ".map");
      if (!maps.has(f)) maps.set(f, fs.existsSync(f) ? new SMC(JSON.parse(fs.readFileSync(f, "utf8"))) : null);
      const o = maps.get(f)?.originalPositionFor({ line: cf.lineNumber + 1, column: cf.columnNumber });
      if (o?.source) key = `${cf.functionName || "(anon)"} ${o.source.replace(/^.*\/(src|node_modules)\//, "$1/")}:${o.line}`;
    }
    agg[key] = (agg[key] || 0) + us / 1000;
  }
  return Object.fromEntries(Object.entries(agg).sort((a, b) => b[1] - a[1]).slice(0, 22).map(([k, v]) => [k, Math.round(v)]));
}

/** PERF_TRACE=1: where the main thread spent the stream, by trace event (ms), to find what to fix. */
async function startTrace(browser) {
  const cdp = await browser.newBrowserCDPSession();
  const events = [];
  cdp.on("Tracing.dataCollected", (d) => events.push(...d.value));
  await cdp.send("Tracing.start", { traceConfig: { includedCategories: ["devtools.timeline", "v8.execute", "disabled-by-default-devtools.timeline"] }, transferMode: "ReportEvents" });
  return {
    async stop() {
      const done = new Promise((r) => cdp.once("Tracing.tracingComplete", r));
      await cdp.send("Tracing.end");
      await done;
      const renderer = events.filter((e) => e.name === "thread_name" && e.args?.name === "CrRendererMain").map((e) => `${e.pid}:${e.tid}`);
      const by = {};
      for (const e of events) if (e.ph === "X" && renderer.includes(`${e.pid}:${e.tid}`)) by[e.name] = (by[e.name] || 0) + e.dur / 1000;
      return Object.fromEntries(Object.entries(by).sort((a, b) => b[1] - a[1]).slice(0, 14).map(([k, v]) => [k, Math.round(v)]));
    },
  };
}

function round(x) { return x == null ? null : Math.round(x); }
function med(rows) {
  if (rows.length === 1) return rows[0];
  const out = {};
  for (const k of Object.keys(rows[0])) { const v = rows.map((r) => r[k]).sort((a, b) => a - b); out[k] = v[Math.floor(v.length / 2)]; }
  return out;
}
const text = JSON.stringify(result, null, 2);
console.log(text);
if (OUT) fs.writeFileSync(OUT, text + "\n");
