// Secondary screens against the mock server (web/mock/server.mjs, serving its own web/dist), headless, CPU throttled:
//   routesStream  the Routes board open while a session streams: React commits and the main-thread time in script, style
//                 and layout meanwhile (the board has nothing to show for a streamed chunk)
//   routesLiveStream  the same with the default view (the live sessions' wires) open
//   routesPick    click a model on the board, ten times: click to the next painted frame (main-thread work and frame)
//   routesExpand  "Expand all" and back: click to the next painted frame
//   startType     keys typed into Start's working folder: keydown to next frame, and the commits each key costs
//   menubarStream the /menubar popover while a session streams: React commits and main-thread time
// Every pick also asserts the screen shows the pick (a memo that left the side panel or the column stale fails the run).
// Usage: MOCK_SERVER=<path to a web/mock/server.mjs> node web/e2e/screens-perf.mjs      (default: this worktree's)
//        SCREENS_OUT=/abs/out.json   PERF_CPU=4   SCREENS_RUNS=3 (medians)   SCREENS_ONLY=routesPick,startType
import { spawn } from "node:child_process";
import fs from "node:fs";
import net from "node:net";
import path from "node:path";
import { chromium } from "playwright-core";
import { chromePath, here } from "./lib.mjs";

const CPU = Number(process.env.PERF_CPU || 4);
const RUNS = Number(process.env.SCREENS_RUNS || 1);
const ONLY = (process.env.SCREENS_ONLY || "").split(",").map((x) => x.trim()).filter(Boolean);
const want = (n) => !ONLY.length || ONLY.includes(n);
const MOCK = process.env.MOCK_SERVER || path.resolve(here, "../mock/server.mjs");

const freePort = () => new Promise((res, rej) => { const s = net.createServer(); s.listen(0, "127.0.0.1", () => { const p = s.address().port; s.close(() => res(p)); }); s.on("error", rej); });

const PROBE = `(() => {
  const P = window.__s = { commits: 0, names: {}, walk: false, keyOn: false, kd: null, work: [], lat: [] };
  const nameOf = (f) => { const t = f.type && (f.type.type || f.type.render || f.type); return (t && (t.displayName || t.name)) || "anon"; };
  const visit = (f) => {
    if ((f.tag === 0 || f.tag === 1 || f.tag === 11 || f.tag === 15) && (f.alternate === null || (f.flags & 1) === 1)) { const n = nameOf(f); P.names[n] = (P.names[n] || 0) + 1; }
    if (f.alternate && f.child === f.alternate.child) return;
    for (let c = f.child; c; c = c.sibling) visit(c);
  };
  window.__REACT_DEVTOOLS_GLOBAL_HOOK__ = { supportsFiber: true, renderers: new Map(), inject() { return 1; }, onCommitFiberRoot(id, root) { P.commits++; if (P.walk) visit(root.current); }, onCommitFiberUnmount() {}, onPostCommitFiberRoot() {}, checkDCE() {}, isDisabled: false };
  document.addEventListener("keydown", (e) => { if (P.keyOn) P.kd = e.timeStamp; }, true);
  window.addEventListener("input", () => {
    if (!P.keyOn || P.kd == null) return;
    const t0 = P.kd; P.kd = null; const proc = performance.now() - t0;
    requestAnimationFrame(() => { const tr = performance.now(); const ch = new MessageChannel(); ch.port1.onmessage = () => { const tn = performance.now(); P.lat.push(tn - t0); P.work.push(proc + (tn - tr)); }; ch.port2.postMessage(0); });
  });
  P.raf2 = () => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
  // the cost of one click: handlers, React, style, layout and paint, up to the frame that shows the answer
  P.click = async (el) => {
    const t0 = performance.now(); el.click();
    const tr = await new Promise((r) => requestAnimationFrame(() => r(performance.now())));
    await new Promise((r) => { const ch = new MessageChannel(); ch.port1.onmessage = r; ch.port2.postMessage(0); });
    return { work: (tr - t0) + (performance.now() - tr), frame: performance.now() - t0 };
  };
})();`;

const q = (a, p) => { const d = a.slice().sort((x, y) => x - y); return d.length ? +d[Math.min(d.length - 1, Math.floor(p * d.length))].toFixed(1) : null; };

async function open(browser, url, wait) {
  const ctx = await browser.newContext({ viewport: { width: 1440, height: 900 }, deviceScaleFactor: 1 });
  await ctx.addInitScript(PROBE);
  const page = await ctx.newPage();
  const cdp = await ctx.newCDPSession(page);
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  await page.goto(url, { waitUntil: "commit" });
  await page.waitForSelector(wait, { timeout: 30000 });
  await page.waitForTimeout(1200);
  if (CPU > 1) await cdp.send("Emulation.setCPUThrottlingRate", { rate: CPU });
  return { ctx, page, errors, cdp };
}
const post = (page, p, body) => page.evaluate(([p, body]) => fetch(`/api/v1${p}`, { method: "POST", headers: { "X-Muster": "1", "Content-Type": "application/json" }, body: JSON.stringify(body ?? {}) }).then((r) => r.json()), [p, body]);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Stream one golden turn into the idle qwen session (s4); returns the React commits and renders meanwhile. */
async function whileStreaming(page, cdp) {
  await cdp.send("Performance.enable");
  const metric = async () => Object.fromEntries((await cdp.send("Performance.getMetrics")).metrics.map((m) => [m.name, m.value]));
  const m0 = await metric();
  await page.evaluate(() => { window.__s.commits = 0; window.__s.names = {}; window.__s.walk = true; });
  await post(page, "/sessions/s4/prompt", { text: "stream" });
  const t0 = Date.now();
  // (waitForFunction does not await an async predicate: poll from the page instead)
  const status = () => page.evaluate(() => fetch("/api/v1/sessions/s4").then((r) => r.json()).then((x) => x.status));
  for (let i = 0; i < 200 && (await status()) !== "streaming"; i++) await sleep(50);
  for (let i = 0; i < 300 && (await status()) !== "idle"; i++) await sleep(300);
  const ms = Date.now() - t0;
  const out = await page.evaluate(() => { const P = window.__s; P.walk = false; return { commits: P.commits, names: P.names }; });
  const m1 = await metric();
  // main-thread seconds spent in script (React included), style and layout while the reply streamed
  const busy = (k) => Math.round(((m1[k] ?? 0) - (m0[k] ?? 0)) * 1000);
  return { ...out, renders: Object.values(out.names).reduce((a, x) => a + x, 0), ms, scriptMs: busy("ScriptDuration"), layoutMs: busy("LayoutDuration") + busy("RecalcStyleDuration") };
}

async function once(browser, base) {
  const r = {};
  if (want("routesStream") || want("routesPick") || want("routesExpand")) {
    const { ctx, page, errors, cdp } = await open(browser, `${base}/#/routes`, ".rtx-pane");
    await page.getByRole("radio", { name: /Every route/ }).click();
    await page.waitForSelector(".rb-col", { timeout: 30000 });
    await page.waitForTimeout(500);
    if (want("routesStream")) {
      const s = await whileStreaming(page, cdp);
      r.routesStream = { commits: s.commits, componentRenders: s.renders, windowMs: s.ms, scriptMs: s.scriptMs, layoutMs: s.layoutMs };
    }
    if (want("routesPick")) {
      const n = await page.evaluate(() => document.querySelectorAll(".rb-m").length);
      const work = [], frame = [];
      for (let i = 0; i < 10; i++) {
        const idx = (i * 7) % Math.min(n, 40);
        const m = await page.evaluate(async (idx) => { const b = document.querySelectorAll(".rb-m")[idx]; return { ...(await window.__s.click(b)), name: b.querySelector(".rb-n").textContent, pressed: document.querySelectorAll('.rb-m[aria-pressed="true"]').length, side: document.querySelector(".rtx-picked h2")?.textContent ?? null }; }, idx);
        if (m.pressed !== 1 || m.side !== m.name) throw new Error(`pick ${m.name}: ${m.pressed} pressed, side panel says ${m.side}`);
        work.push(m.work); frame.push(m.frame);
        await sleep(150);
      }
      r.routesPick = { boardRows: n, picks: work.length, workP50Ms: q(work, 0.5), workMaxMs: q(work, 1), frameP50Ms: q(frame, 0.5) };
    }
    if (want("routesExpand")) {
      await page.evaluate(() => document.querySelector(".rtx-picked .btn")?.click());
      await sleep(300);
      const t = [];
      for (let i = 0; i < 4; i++) {
        const m = await page.evaluate(async () => { const b = [...document.querySelectorAll(".rtx-viewbar .btn")].find((x) => /all$/.test(x.textContent)); const x = await window.__s.click(b); return { ...x, rows: document.querySelectorAll(".rb-m").length }; });
        t.push(m.work);
        await sleep(300);
      }
      r.routesExpand = { toggles: t.length, workMedianMs: q(t, 0.5), workMaxMs: q(t, 1) };
    }
    r.routesErrors = errors.length;
    await ctx.close();
  }
  if (want("routesLiveStream")) {
    // the default view: the live sessions' wires, which do show the writing speed of a streaming session
    const { ctx, page, cdp } = await open(browser, `${base}/#/routes`, ".rtx-pane");
    await page.waitForSelector(".rtx-pane svg, .rtx-pane [class*=circ]", { timeout: 30000 }).catch(() => undefined);
    const s = await whileStreaming(page, cdp);
    r.routesLiveStream = { commits: s.commits, componentRenders: s.renders, windowMs: s.ms, scriptMs: s.scriptMs, layoutMs: s.layoutMs };
    await ctx.close();
  }
  if (want("startType")) {
    const { ctx, page, errors } = await open(browser, `${base}/#/start`, "#start-prompt");
    await page.click("#start-prompt");
    await page.evaluate(() => { const P = window.__s; P.lat = []; P.work = []; P.commits = 0; P.keyOn = true; });
    const text = "abcdefghijklmnopqrstuvwxyz";
    for (let i = 0; i < 40; i++) { await page.keyboard.press(text[i % text.length], { delay: 30 }); await sleep(40); }
    await sleep(400);
    const m = await page.evaluate(() => { const P = window.__s; P.keyOn = false; return { lat: P.lat, work: P.work, commits: P.commits }; });
    r.startType = { keys: m.lat.length, latP50Ms: q(m.lat, 0.5), latP95Ms: q(m.lat, 0.95), workP50Ms: q(m.work, 0.5), workP95Ms: q(m.work, 0.95), workMaxMs: q(m.work, 1), commitsPerKey: +(m.commits / Math.max(1, m.lat.length)).toFixed(2), pageErrors: errors.length };
    await ctx.close();
  }
  if (want("menubarStream")) {
    const { ctx, page, errors, cdp } = await open(browser, `${base}/menubar`, ".mb-body");
    const s = await whileStreaming(page, cdp);
    r.menubarStream = { commits: s.commits, componentRenders: s.renders, windowMs: s.ms, scriptMs: s.scriptMs, layoutMs: s.layoutMs, pageErrors: errors.length };
    await ctx.close();
  }
  return r;
}

function med(rows) {
  if (rows.length === 1) return rows[0];
  const out = {};
  for (const k of Object.keys(rows[0])) out[k] = typeof rows[0][k] === "object" ? med(rows.map((r) => r[k])) : rows.map((r) => r[k]).sort((a, b) => a - b)[Math.floor(rows.length / 2)];
  return out;
}

const browser = await chromium.launch({ headless: true, executablePath: chromePath() });
const runs = [];
try {
  for (let i = 0; i < RUNS; i++) {
    // a fresh mock per run: the streamed turns and their state start from the same place every time
    const port = await freePort();
    const child = spawn(process.execPath, [MOCK], { env: { ...process.env, MOCK_PORT: String(port) }, stdio: ["ignore", "pipe", "inherit"] });
    await new Promise((res, rej) => { child.stdout.on("data", (d) => /muster mock on/.test(String(d)) && res()); child.on("exit", (c) => rej(new Error(`mock exited ${c}`))); setTimeout(() => rej(new Error("mock did not start")), 15000); });
    try { runs.push(await once(browser, `http://127.0.0.1:${port}`)); } finally { try { process.kill(child.pid, "SIGTERM"); } catch { /* gone */ } }
  }
} finally {
  await browser.close();
}
const result = { cpuThrottle: CPU, runs: RUNS, mock: MOCK, ...med(runs) };
const text = JSON.stringify(result, null, 2);
console.log(text);
if (process.env.SCREENS_OUT) fs.writeFileSync(process.env.SCREENS_OUT, text + "\n");
