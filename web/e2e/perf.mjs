// Rendering smoothness, headless: the REAL `muster web` with a fake ACP agent (e2e/perf-agent.py), a seeded
// session of PERF_TURNS (default 300) short turns, then these measurements in headless Chromium (playwright-core), each
// in a fresh context (cold cache) with the CPU throttled (PERF_CPU, default 6x) so the numbers have room to move.
//   load       first contentful paint, the Sessions screen interactive (composer + transcript), JS bytes, layout shift
//   stream     a CHUNKS-chunk reply with tool cards: long tasks, slow frames, React commits, time until the last chunk shows
//   scroll     the expanded transcript scrolled top to bottom: slow frames; expand time (to the first unfolded turns on
//              screen, and to every turn drawn)
//   switch     click each nav item: time until its main content has painted (first visit and second visit)
//   palette    Cmd-K to the dialog painted
//   context    the session's Context window (#/context/<id>): time to its first paint, the header jumps between its three
//              sections (Trajectory, Context history, Latest inventory; click to the section painted, first and repeat
//              jumps), keystrokes into the inventory search (keydown to the next painted frame, and the main-thread work
//              each key costs, as in type), and the React commits while it is open (jumping, typing, and 5 s of nothing)
//   idle       the open session with nothing happening for PERF_IDLE_MS (default 60 s): React commits, and per commit how
//              many components rendered and which (the fiber tree is walked only in this section)
//   open       click a session's row and back, six times each way: until its stage has painted
//   type       PERF_KEYS keystrokes into the composer, one every 70 ms (held 30 ms): keydown to the next painted frame, and
//              the main-thread work each key costs
//   typestream the same while a CHUNKS-chunk reply streams in (the reader types the next message as the model writes)
// PERF_ONLY=a,b runs only those sections. PERF_HOME=<a COPY of an muster home> measures real history instead of the
// seeded session: the longest session there (or PERF_SESSION) is the one opened, and a small live fake session
// (PERF_LIVE_TURNS turns) is started beside it for the typing sections; stream and typestream are skipped.
// Usage: cargo build -p muster && (cd web && npm ci && npm run build) && cargo build -p muster &&
//        PERF_OUT=/abs/out.json node web/e2e/perf.mjs      (MUSTER_BIN=<binary> picks another build)
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { chromium } from "playwright-core";
import { startMuster, stopMuster, chromePath, git, root, here, PY } from "./lib.mjs";

const OUT = process.env.PERF_OUT;
const CPU = Number(process.env.PERF_CPU || 6);
const TURNS = Number(process.env.PERF_TURNS || 300);
const CHUNKS = Number(process.env.PERF_CHUNKS || 4000);
// load | stream | scroll | switch | context | open | idle | type | typestream, comma separated (load is the one worth repeating with PERF_RUNS)
const ONLY = (process.env.PERF_ONLY || "").split(",").map((x) => x.trim()).filter(Boolean);
const REAL = process.env.PERF_HOME || "";
const want = (n) => (!ONLY.length || ONLY.includes(n)) && !(REAL && (n === "stream" || n === "typestream"));
const IDLE_MS = Number(process.env.PERF_IDLE_MS || 60000);
const KEYS = Number(process.env.PERF_KEYS || 60);
const LIVE_TURNS = Number(process.env.PERF_LIVE_TURNS || 30);
const RUNS = Number(process.env.PERF_RUNS || 1);

const repo = fs.mkdtempSync(path.join(os.tmpdir(), "muster-perf-repo-"));
const home = REAL || fs.mkdtempSync(path.join(os.tmpdir(), "muster-perf-home-"));
git(repo, "init", "-q", "-b", "main");
fs.writeFileSync(path.join(repo, "a.txt"), "one\n");
git(repo, "add", "-A");
git(repo, "commit", "-q", "-m", "init");

const agent = path.join(here, "perf-agent.py");
const muster = await startMuster({
  cwd: repo, stub: ["grok"], env: { MUSTER_HOME: home },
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
  // idle: per commit, the components that rendered. A fiber ran in this commit when it is new or did work (PerformedWork,
  // flag 1); below a fiber whose child list is the one it already had (a bailed-out subtree) nothing ran at all.
  P.walk = false; P.commitLog = [];
  const nameOf = (f) => { const t = f.type && (f.type.type || f.type.render || f.type); return (t && (t.displayName || t.name)) || "anon"; };
  const rendered = (root) => {
    const names = [];
    const visit = (f) => {
      if ((f.tag === 0 || f.tag === 1 || f.tag === 11 || f.tag === 15) && (f.alternate === null || (f.flags & 1) === 1)) names.push(nameOf(f));
      if (f.alternate && f.child === f.alternate.child) return;
      for (let c = f.child; c; c = c.sibling) visit(c);
    };
    visit(root.current);
    return names;
  };
  hook.onCommitFiberRoot = (id, root) => { P.commits++; if (P.walk) P.commitLog.push({ t: performance.now(), names: rendered(root) }); };
  // type, per key while P.keyOn:
  //   lat   keydown to the end of the frame that shows the character (includes the wait for that frame's vsync: a key that
  //         lands just after a frame waits up to 16.7 ms however little work it causes)
  //   work  the main-thread time the key costs: input delay, the handlers and React's render and commit (React flushes a
  //         discrete update in the microtask after its own listener, so it is done before a window bubble listener runs),
  //         plus that frame's style, layout and paint (rAF callback to the task after the frame)
  P.keyOn = false; P.kd = null; P.keyLat = []; P.keyWork = []; P.evt = [];
  document.addEventListener("keydown", (e) => { if (P.keyOn) P.kd = e.timeStamp; }, true);
  window.addEventListener("input", () => {
    if (!P.keyOn || P.kd == null) return;
    const t0 = P.kd; P.kd = null;
    const proc = performance.now() - t0;
    requestAnimationFrame(() => { const tr = performance.now(); const ch = new MessageChannel(); ch.port1.onmessage = () => { const tn = performance.now(); P.keyLat.push(tn - t0); P.keyWork.push(proc + (tn - tr)); }; ch.port2.postMessage(0); });
  });
  try { new PerformanceObserver((l) => { for (const e of l.getEntries()) if (P.keyOn) P.evt.push([e.name, e.duration, e.interactionId || 0]); }).observe({ type: "event", durationThreshold: 16, buffered: false }); } catch {}
  P.start = () => { P.on = true; P.deltas = []; P.last = 0; P.commits = 0; P.commitLog = []; P.t0 = performance.now(); P.lt = P.lt.filter((x) => false); };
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

const post = (page, p, body) => page.evaluate(([p, body]) => fetch(`/api/v1${p}`, { method: "POST", headers: { "X-Muster": "1", "Content-Type": "application/json" }, body: JSON.stringify(body ?? {}) }).then((r) => r.json()), [p, body]);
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
  // With PERF_HOME (real history) the longest stored session is the one measured, and a small live fake session is added.
  const seed = await fresh(browser, muster.url, { throttle: false });
  await seed.page.waitForLoadState("networkidle");
  const mk = async () => (await post(seed.page, "/sessions", { agent: "grok", build: "default", route: "grok-4.7", cwd: repo, permission: "bypass" })).id;
  const fill = async (id, turns) => {
    for (let n = 1; n <= turns; n++) {
      await post(seed.page, `/sessions/${id}/prompt`, { text: `SHORT ${n}: read the file and report` });
      await idle(seed.page, id, n);
      if (n % 50 === 0) log(`seeded ${n} turns`);
    }
  };
  let sid, liveSid, otherSid, turnsOf = TURNS;
  if (REAL) {
    const list = await get(seed.page, "/sessions");
    const sizes = [];
    for (const s of list) sizes.push([s.id, (await get(seed.page, `/sessions/${s.id}/events`)).events.length, s.turns]);
    sizes.sort((a, b) => b[1] - a[1]);
    const pick = sizes.find((x) => x[0] === process.env.PERF_SESSION) ?? sizes[0];
    sid = pick[0];
    turnsOf = (await get(seed.page, `/sessions/${sid}`)).turns.length;
    result.real = { sessions: list.length, session: sid, events: pick[1], turns: turnsOf, liveTurns: LIVE_TURNS };
    liveSid = await mk();
    await fill(liveSid, LIVE_TURNS);
    otherSid = liveSid;
    console.log("real history:", list.length, "sessions; measuring", sid, "with", pick[1], "events and", turnsOf, "turns; live", liveSid);
  } else {
    sid = await mk();
    await fill(sid, TURNS);
    for (let i = 0; i < 4; i++) otherSid = await mk();
    liveSid = sid;
    console.log("seeded session", sid, "with", TURNS, "turns");
  }
  await seed.ctx.close();
  let liveTurns = REAL ? LIVE_TURNS : TURNS; // turns the live session has run so far
  const sessionUrl = `${muster.url}#/sessions/${sid}`;
  const liveUrl = `${muster.url}#/sessions/${liveSid}`;
  // Fleet's content is painted when a DATA row exists. ".rk-row" alone also matches the always-present header and the loading skeleton.
  const FLEET_DATA = '.rk-row[role="row"]:not(.rk-hdr) .rk-nm';
  const COMPOSER = '[aria-label="Message to the agent"]';
  // the session pane is ready: a live one has the composer, an ended one the "Start again" bar in its place
  const READY = `${COMPOSER}, .sx-endbar`;

  log("load");
  // ---- load ------------------------------------------------------------------------------------------------------------------
  const loads = [];
  for (let r = 0; r < (want("load") ? RUNS : 0); r++) {
    const { ctx, page, cdp, errors } = await fresh(browser, sessionUrl, { profile: !!process.env.PERF_PROFILE_LOAD });
    await page.evaluate(([c]) => new Promise((res) => {
      const t = () => { if (document.querySelector(c) && document.querySelector(".sx-msg")) requestAnimationFrame(() => { window.__perf.interactive = performance.now(); res(); }); else requestAnimationFrame(t); };
      t();
    }), [READY]);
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
    // PERF_WALK=1 (diagnosis only: the walk costs time): which components rendered in the stream's commits
    await page.evaluate((walk) => { window.__perf.walk = walk; window.__perf.start(); }, !!process.env.PERF_WALK);
    const t0 = Date.now();
    await post(page, `/sessions/${sid}/prompt`, { text: `STREAM ${CHUNKS} a long reply` });
    await page.waitForFunction(() => document.body.innerText.includes("END-OF-STREAM"), null, { timeout: 180000, polling: 100 });
    const shownMs = Date.now() - t0;
    const w = await page.evaluate(() => { const w = window.__perf.stop(); const P = window.__perf; P.walk = false; return { ...w, deltas: P.deltas, lt: P.lt.filter((x) => x[0] >= w.t0), commits: P.commits, dom: document.getElementsByTagName("*").length, log: P.commitLog }; });
    if (process.env.PERF_WALK) {
      const by = {};
      for (const c of w.log) for (const n of c.names) by[n] = (by[n] || 0) + 1;
      const sizes = w.log.map((c) => c.names.length).sort((a, b) => a - b);
      result.streamWalk = { commits: w.log.length, perCommitMedian: sizes[Math.floor(sizes.length / 2)] ?? 0, perCommitMax: sizes[sizes.length - 1] ?? 0, top: Object.fromEntries(Object.entries(by).sort((a, b) => b[1] - a[1]).slice(0, 30)) };
    }
    delete w.log;
    if (trace) result.streamTrace = await trace.stop();
    if (process.env.PERF_PROFILE) result.streamProfile = await topFunctions((await cdp.send("Profiler.stop")).profile);
    await page.waitForTimeout(500);
    w.gap = await page.evaluate(() => { const el = document.querySelector(".sx-scroll"); return el ? Math.round(el.scrollHeight - el.scrollTop - el.clientHeight) : null; });
    w.atBottom = w.gap !== null && w.gap < 60;
    w.jump = await page.evaluate(() => !!document.querySelector(".sx-jump"));
    result.stream = { ...summarize(w.deltas, w.lt, w.commits, w.t1 - w.t0), lastChunkShownMs: shownMs, atBottomAtEnd: w.atBottom, bottomGapPx: w.gap, jumpButtonShown: w.jump, domNodes: w.dom, pageErrors: errors.length };
    await idle(page, sid, ++liveTurns);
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
    await idle(page, sid, ++liveTurns);
    await ctx.close();
  }

  log("scroll");
  // ---- scroll: the whole transcript expanded, scrolled top to bottom ----------------------------------------------------
  if (want("scroll")) {
    const { ctx, page } = await fresh(browser, sessionUrl);
    // a one-turn session (real history) has nothing folded: its transcript is scrolled as it is
    await page.waitForSelector(turnsOf > 1 ? ".sx-collapsed" : ".sx-msg");
    await page.waitForTimeout(500);
    const exp = await page.evaluate(async (want) => {
      const b = document.querySelector(".sx-collapsed");
      const t0 = performance.now();
      const before = document.querySelectorAll(".sx-thead").length;
      b?.click();
      // first: the click's answer on screen (more turns than before painted); all: every turn drawn
      let first = null;
      await new Promise((r) => {
        const t = () => {
          const n = document.querySelectorAll(".sx-thead").length;
          if (first === null && n > before) { const t1 = performance.now(); requestAnimationFrame(() => { first = performance.now() - t0; void t1; }); }
          if (n >= want) requestAnimationFrame(() => requestAnimationFrame(r)); else requestAnimationFrame(t);
        };
        t();
      });
      await new Promise((r) => setTimeout(r, 100)); // the long-task observer reports a moment late
      // every task that ran into the expansion (the click's own task began before t0)
      const lt = window.__perf.lt.filter((x) => x[0] + x[1] >= t0).map((x) => x[1]);
      return { ms: performance.now() - t0, first, lt: lt.length ? Math.round(Math.max(...lt)) : 0, heads: document.querySelectorAll(".sx-thead").length, dom: document.getElementsByTagName("*").length };
    }, turnsOf);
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
    result.scroll = { expandMs: Math.round(exp.ms), expandFirstPaintMs: exp.first == null ? null : Math.round(exp.first), expandLongTaskMaxMs: exp.lt, turnsRendered: exp.heads, domNodes: exp.dom, scrollHeightPx: sc.h0, scrollHeightEndPx: sc.scrollHeight, ...summarize(sc.deltas, sc.lt, sc.commits, sc.t1 - sc.t0) };
    await ctx.close();
  }

  log("switch");
  // ---- screen switches ---------------------------------------------------------------------------------------------------------
  if (want("switch")) {
    const { ctx, page } = await fresh(browser, sessionUrl);
    await page.waitForSelector(READY);
    await page.waitForTimeout(1500);
    // every nav item has a row: the known ones wait for their data-backed content, a new one is measured by its page head
    const known = { Routes: ".rtx-pane", Fleet: FLEET_DATA, Money: ".mn-sec", Doctor: ".dr-rw", Sessions: ".sx-scroll" };
    const navItems = await page.evaluate(() => [...document.querySelectorAll('nav[aria-label="Screens"] a')].map((a) => a.textContent));
    const order = ["Routes", "Fleet", "Money", "Doctor", "Sessions"];
    const screens = [...order.filter((n) => navItems.includes(n)), ...navItems.filter((n) => !order.includes(n))].map((n) => [n, known[n] ?? "main h1"]);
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
    result.switch = { navItems, firstVisit: first, secondVisit: second };
    const uncovered = navItems.filter((n) => !(n in first));
    if (uncovered.length) throw new Error(`switch skipped nav items: ${uncovered.join(", ")}`);
    // Proof that a held /fleet response cannot satisfy the Fleet timing: with the response never delivered, the loading
    // skeleton and header are on screen (the old ".rk-row" selector matches them) but no data row ever is.
    {
      const held = await fresh(browser, null);
      await held.page.route("**/api/v1/fleet", () => new Promise(() => undefined));
      await held.page.goto(sessionUrl, { waitUntil: "commit" });
      await held.page.waitForSelector(READY);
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
  log("open");
  // ---- opening a session: click its row, until its stage has painted (the long one and another, back and forth) --------------
  if (want("open")) {
    const { ctx, page } = await fresh(browser, sessionUrl);
    await page.waitForSelector(READY);
    await page.waitForTimeout(1500);
    const times = { long: [], other: [] };
    for (let i = 0; i < 6; i++) {
      for (const [which, id] of [["other", otherSid], ["long", sid]]) {
        await page.getByRole("button", { name: "Switch session" }).click();
        const ms = await page.evaluate(async (id) => {
          const a = document.querySelector(`a.sx-ch[href$="${id}"]`);
          if (!a) return null;
          const t0 = performance.now();
          a.click();
          const ok = await window.__perf.until(`.sx-stage[data-session-id="${id}"]`);
          await window.__perf.until(".sx-stage .sx-comp, .sx-stage .sx-endbar");
          await window.__perf.raf2();
          return ok ? performance.now() - t0 : null;
        }, id);
        times[which].push(ms == null ? null : Math.round(ms));
        await page.waitForTimeout(250);
      }
    }
    const med = (a) => { const v = a.filter((x) => x != null).sort((x, y) => x - y); return v.length ? v[Math.floor(v.length / 2)] : null; };
    result.open = { longMs: times.long, otherMs: times.other, longMedianMs: med(times.long), otherMedianMs: med(times.other) };
    await ctx.close();
  }

  log("idle");
  // ---- idle: nothing happens; what does the page render anyway? -------------------------------------------------------------
  const idleRun = async (url) => {
    const { ctx, page, errors } = await fresh(browser, url);
    await page.waitForSelector(READY);
    await page.waitForTimeout(3000); // first reads, prefetches
    await page.evaluate(() => { window.__perf.walk = true; window.__perf.start(); });
    await page.waitForTimeout(IDLE_MS);
    const w = await page.evaluate(() => { const P = window.__perf; const w = P.stop(); P.walk = false; return { ...w, commits: P.commits, log: P.commitLog, lt: P.lt.filter((x) => x[0] >= w.t0) }; });
    await ctx.close();
    const sizes = w.log.map((c) => c.names.length).sort((a, b) => a - b);
    const by = {};
    for (const c of w.log) for (const n of c.names) by[n] = (by[n] || 0) + 1;
    const min = (w.t1 - w.t0) / 60000;
    return {
      windowMs: Math.round(w.t1 - w.t0),
      commits: w.commits,
      commitsPerSec: +(w.commits / ((w.t1 - w.t0) / 1000)).toFixed(2),
      componentsRendered: sizes.reduce((a, x) => a + x, 0),
      componentsPerMin: Math.round(sizes.reduce((a, x) => a + x, 0) / min),
      perCommitMedian: sizes.length ? sizes[Math.floor(sizes.length / 2)] : 0,
      perCommitMax: sizes.length ? sizes[sizes.length - 1] : 0,
      bigCommits: sizes.filter((x) => x > 25).length,
      longTasks: w.lt.length,
      top: Object.fromEntries(Object.entries(by).sort((a, b) => b[1] - a[1]).slice(0, 15)),
      pageErrors: errors.length,
    };
  };
  if (want("idle")) {
    result.idle = await idleRun(sessionUrl);
    if (REAL) result.idleLive = await idleRun(liveUrl);
  }

  // ---- typing: keydown to the painted frame, per key -------------------------------------------------------------------------
  const typeInto = async (page, n, target = COMPOSER) => {
    await page.click(target);
    await page.evaluate(() => { const P = window.__perf; P.keyLat = []; P.keyWork = []; P.evt = []; P.lt = []; P.t0k = performance.now(); P.c0 = P.commits; P.keyOn = true; });
    const text = "make the parser stream tokens as they arrive and keep the tests green ".repeat(4);
    // a key is held 30 ms, as a hand does (a press with no hold puts the keyup in the very frame being measured)
    for (let i = 0; i < n; i++) { await page.keyboard.press(text[i] === " " ? "Space" : text[i], { delay: 30 }); await page.waitForTimeout(40); }
    await page.waitForTimeout(300);
    const r = await page.evaluate(() => { const P = window.__perf; P.keyOn = false; return { lat: P.keyLat, work: P.keyWork, evt: P.evt, commits: P.commits - P.c0, lt: P.lt.filter((x) => x[0] >= P.t0k) }; });
    const d = r.lat.slice().sort((a, b) => a - b);
    const wk = r.work.slice().sort((a, b) => a - b);
    const q = (p, a = d) => (a.length ? +a[Math.min(a.length - 1, Math.floor(p * a.length))].toFixed(1) : null);
    const inter = {};
    for (const [, dur, id] of r.evt) inter[id] = Math.max(inter[id] || 0, dur);
    return {
      keys: d.length, p50Ms: q(0.5), p95Ms: q(0.95), maxMs: d.length ? +d[d.length - 1].toFixed(1) : null, over16: d.filter((x) => x > 16).length,
      workP50Ms: q(0.5, wk), workP95Ms: q(0.95, wk), workMaxMs: wk.length ? +wk[wk.length - 1].toFixed(1) : null, workOver16: wk.filter((x) => x > 16).length,
      eventTimingOver16: Object.keys(inter).length, eventTimingMaxMs: Math.max(0, ...Object.values(inter)),
      reactCommits: r.commits,
      longTasks: r.lt.length, longTaskMaxMs: r.lt.length ? Math.round(Math.max(...r.lt.map((x) => x[1]))) : 0,
    };
  };
  log("context");
  // ---- context: the session's Context window ----------------------------------------------------------------------------------
  if (want("context")) {
    const SECTIONS = [["trajectory", "Trajectory"], ["history", "Context history"], ["inventory", "Latest inventory"]];
    const { ctx, page, errors } = await fresh(browser, null);
    const t0 = Date.now();
    await page.goto(`${muster.url}#/context/${sid}`, { waitUntil: "commit" });
    await page.waitForSelector(".ci-tabs");
    await page.evaluate(() => window.__perf.raf2());
    const openMs = Date.now() - t0;
    await page.waitForTimeout(1500); // first reads, the inspector's chunks
    // a jump: click the header's button until the section is the current one and its content (not the loading line) is on
    // screen, then one more frame
    const jump = (key, label) => page.evaluate(async ([key, label]) => {
      const b = [...document.querySelectorAll(".ci-tabs button")].find((x) => x.textContent === label);
      const t0 = performance.now();
      b.click();
      const sec = `[data-section="${key}"]`;
      const ready = () => !!document.querySelector(`${sec} > *`) && [...document.querySelectorAll(".ci-tabs button")].find((x) => x.textContent === label)?.getAttribute("aria-current") === "location";
      const ok = await new Promise((res) => { const tick = () => { if (ready()) res(true); else if (performance.now() - t0 > 20000) res(false); else requestAnimationFrame(tick); }; tick(); });
      await window.__perf.raf2();
      return ok ? performance.now() - t0 : null;
    }, [key, label]);
    const firstJump = {}, repeat = {};
    await page.evaluate(() => { window.__perf.start(); });
    for (const [k, l] of SECTIONS) { firstJump[k] = round(await jump(k, l)); await page.waitForTimeout(300); }
    const order = [0, 2, 1, 0, 1, 2, 0, 2, 1, 2, 0, 1];
    const hops = [];
    for (const i of order) { const [k, l] = SECTIONS[i]; const ms = await jump(k, l); (repeat[k] ||= []).push(round(ms)); hops.push(ms); await page.waitForTimeout(250); }
    const jw = await page.evaluate(() => { const P = window.__perf; const w = P.stop(); return { ...w, commits: P.commits, deltas: P.deltas, lt: P.lt.filter((x) => x[0] >= w.t0) }; });
    const med1 = (a) => { const v = a.filter((x) => x != null).sort((x, y) => x - y); return v.length ? v[Math.floor(v.length / 2)] : null; };
    const sections = {};
    for (const [k] of SECTIONS) sections[k] = { firstMs: firstJump[k], repeatMs: repeat[k], repeatMedianMs: med1(repeat[k]) };
    // typing into the inventory search
    await jump("inventory", "Latest inventory");
    await page.waitForTimeout(500);
    const SEARCH = ".cinv-search input";
    let typing = null;
    if (await page.$(SEARCH)) typing = await typeInto(page, Math.min(KEYS, 40), SEARCH);
    // nothing happening: the commits of an open Context window
    await page.evaluate(() => { window.__perf.start(); });
    await page.waitForTimeout(5000);
    const iw = await page.evaluate(() => { const P = window.__perf; const w = P.stop(); return { ms: w.t1 - w.t0, commits: P.commits }; });
    result.context = {
      openMs, sections,
      jumpMedianMs: round(med1(hops)), jumpMaxMs: round(Math.max(0, ...hops.filter((x) => x != null))),
      jumpFrames: summarize(jw.deltas, jw.lt, jw.commits, jw.t1 - jw.t0),
      searchTyping: typing ?? "no inventory search on this session",
      idleCommitsPerSec: +(iw.commits / (iw.ms / 1000)).toFixed(2),
      pageErrors: errors.length,
    };
    await ctx.close();
  }
  log("type");
  if (want("type")) {
    const { ctx, page, cdp } = await fresh(browser, liveUrl);
    await page.waitForSelector(COMPOSER);
    await page.waitForTimeout(1500);
    // PERF_PROFILE_TYPE=1 (with SOURCEMAP_DIR): self time per source function while typing
    if (process.env.PERF_PROFILE_TYPE) { await cdp.send("Profiler.enable"); await cdp.send("Profiler.setSamplingInterval", { interval: 200 }); await cdp.send("Profiler.start"); }
    const trace = process.env.PERF_TRACE_TYPE ? await startTrace(browser) : null;
    result.type = await typeInto(page, KEYS);
    if (trace) result.typeTrace = await trace.stop();
    if (process.env.PERF_PROFILE_TYPE) result.typeProfile = await topFunctions((await cdp.send("Profiler.stop")).profile);
    await ctx.close();
  }
  log("typestream");
  if (want("typestream")) {
    const { ctx, page } = await fresh(browser, liveUrl);
    await page.waitForSelector(COMPOSER);
    await page.waitForTimeout(1500);
    await post(page, `/sessions/${liveSid}/prompt`, { text: `STREAM ${CHUNKS} typed over` });
    await page.waitForFunction(() => document.body.innerText.includes("typed over") && document.querySelector(".sx-cur"), null, { timeout: 60000 });
    await page.waitForTimeout(300);
    result.typeStream = await typeInto(page, Math.min(KEYS, 40));
    result.typeStream.streamStillRunning = await page.evaluate(() => !document.body.innerText.includes("END-OF-STREAM"));
    await page.waitForFunction(() => document.body.innerText.includes("END-OF-STREAM"), null, { timeout: 180000, polling: 250 });
    await idle(page, liveSid, ++liveTurns);
    await ctx.close();
  }
} finally {
  await browser.close();
  stopMuster(muster.child);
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
/**
 * PERF_BUDGET=1: the targets as a gate (exit 1 when one is missed). The idle page commits at most once a second, and
 * those commits are small (median ≤ 5 components, ≤ 300 component renders a minute); a key costs under a frame of
 * main-thread work; no long task over 50 ms while a reply streams; unfolding a long history answers within 100 ms
 * with no task over 50 ms;
 * every screen's frame paints within 100 ms.
 */
function budget(r) {
  const miss = [];
  const check = (ok, what) => { if (!ok) miss.push(what); };
  for (const [k, v] of [["idle", r.idle], ["idleLive", r.idleLive]]) {
    if (!v) continue;
    check(v.commitsPerSec <= 1, `${k}: ${v.commitsPerSec} commits/s (budget 1)`);
    check(v.perCommitMedian <= 5, `${k}: median commit renders ${v.perCommitMedian} components (budget 5)`);
    check(v.componentsPerMin <= 300, `${k}: ${v.componentsPerMin} component renders a minute (budget 300)`);
  }
  if (r.type) check(r.type.workP95Ms < 16, `type: p95 work per key ${r.type.workP95Ms} ms (budget 16)`);
  for (const [k, v] of [["stream", r.stream], ["typeStream", r.typeStream]]) if (v) check(v.longTaskMaxMs <= 50, `${k}: long task ${v.longTaskMaxMs} ms (budget 50)`);
  if (r.scroll && r.scroll.expandFirstPaintMs != null) check(r.scroll.expandFirstPaintMs < 100, `scroll: unfolding the history paints after ${r.scroll.expandFirstPaintMs} ms (budget 100)`);
  if (r.scroll) check(r.scroll.expandLongTaskMaxMs <= 50, `scroll: unfolding the history ran a ${r.scroll.expandLongTaskMaxMs} ms task (budget 50)`);
  if (r.open) for (const k of ["longMedianMs", "otherMedianMs"]) check(r.open[k] != null && r.open[k] < 100, `open: ${k} ${r.open[k]} ms (budget 100)`);
  if (r.switch) for (const [visit, m] of Object.entries({ first: r.switch.firstVisit, second: r.switch.secondVisit })) for (const [n, t] of Object.entries(m)) check(t.frame != null && t.frame < 100, `switch ${visit} ${n}: frame ${t.frame} ms (budget 100)`);
  return miss;
}
const text = JSON.stringify(result, null, 2);
console.log(text);
if (OUT) fs.writeFileSync(OUT, text + "\n");
if (process.env.PERF_BUDGET) {
  const miss = budget(result);
  console.error(miss.length ? `PERF BUDGET MISSED:\n  ${miss.join("\n  ")}` : "PERF BUDGET MET");
  if (miss.length) process.exitCode = 1;
}
