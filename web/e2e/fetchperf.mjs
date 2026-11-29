// Headless network instrument for the web UI: what each screen asks the server for, in what order, and how long a click
// waits before the screen's content is painted. Runs the REAL `muster web --port 0` on a home you give it (use a COPY of
// a real ~/.muster for real-data numbers), drives the cached headless Chromium, never opens a window.
//
//   FETCH_HOME=<copy of ~/.muster>  MUSTER_BIN=<muster binary, default target/debug/muster>  FETCH_OUT=<json path>
//   FETCH_IDLE_S=<seconds idle on Start, visible and then hidden; default 65>  node web/e2e/fetchperf.mjs
//
// Measures, all on one page:
//   load       goto -> the Sessions screen painted (a transcript line), every request in the first seconds
//   screens    click a nav item -> the screen's DATA painted (not its skeleton), first and second visit, each visit's requests
//   session    click an earlier session in the rail -> its transcript painted
//   context    a new page on #/context/<id> -> the totals painted
//   idle       requests made while the window sits on Start, visible, then hidden (visibilityState overridden), and how
//              many of them returned the same bytes as the previous answer to the same URL
// Request times come from the browser (request.timing()); "chains" lists a request that started within 8 ms after
// another one in the same window ended (a candidate waterfall: B may have waited for A).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";
import { chromium } from "playwright-core";
import { chromePath, startMuster, stopMuster, root, git } from "./lib.mjs";

const HOME = process.env.FETCH_HOME;
if (!HOME) throw new Error("FETCH_HOME (a copy of ~/.muster) is required");
const IDLE_S = Number(process.env.FETCH_IDLE_S ?? 65);
const OUT = process.env.FETCH_OUT || path.join(os.tmpdir(), "muster-fetchperf.json");
const work = fs.mkdtempSync(path.join(os.tmpdir(), "muster-fetch-cwd-"));

const log = (m) => console.error(`[fetch ${new Date().toISOString().slice(11, 19)}] ${m}`);
const muster = await startMuster({ cwd: work, env: { MUSTER_HOME: HOME } });
log(`muster web pid ${muster.pid}`);
const base = muster.url.replace(/\/\?t=.*/, "/");
const browser = await chromium.launch({ headless: true, executablePath: chromePath() });
const result = { when: new Date().toISOString(), commit: git(root, "rev-parse", "--short", "HEAD").trim(), bin: process.env.MUSTER_BIN ?? "target/debug/muster" };

// ---- the network log ------------------------------------------------------------------------------------------------------
const reqs = []; // { url, method, start, end, status, hash, ws }
const short = (u) => { const x = new URL(u); return x.pathname.replace(/^\/api\/v1/, "") + x.search; };
const isApi = (u) => /\/api\/v1\//.test(u);
function track(page) {
  const open = new Map();
  page.on("request", (r) => {
    if (!isApi(r.url())) return;
    const e = { url: short(r.url()), method: r.method(), start: Date.now(), end: null, status: null, hash: null };
    open.set(r, e);
    reqs.push(e);
  });
  page.on("requestfinished", async (r) => {
    const e = open.get(r);
    if (!e) return;
    const t = r.timing();
    if (t.startTime > 0) { e.start = t.startTime; e.end = t.startTime + Math.max(0, t.responseEnd); } else e.end = Date.now();
    try {
      const res = await r.response();
      e.status = res?.status() ?? null;
      const body = res ? await res.body() : Buffer.alloc(0);
      e.hash = crypto.createHash("sha1").update(body).digest("hex").slice(0, 12);
      e.bytes = body.length;
    } catch { /* gone */ }
  });
  page.on("requestfailed", (r) => { const e = open.get(r); if (e) { e.end = Date.now(); e.status = "failed"; } });
  page.on("websocket", (w) => reqs.push({ url: "/ws", method: "WS", start: Date.now(), end: Date.now(), status: 101, hash: null }));
}
const since = (i) => reqs.slice(i);
function table(rs, t0) {
  return rs.map((e) => ({ url: e.url, start: Math.round(e.start - t0), end: e.end == null ? null : Math.round(e.end - t0), ms: e.end == null ? null : Math.round(e.end - e.start), status: e.status }));
}
function chains(rs) {
  const out = [];
  for (const b of rs) {
    if (b.method === "WS") continue;
    const a = rs.find((a) => a !== b && a.end != null && a.end <= b.start + 1 && b.start - a.end < 8);
    if (a) out.push(`${a.url} -> ${b.url}`);
  }
  return out;
}
function dupes(rs) {
  const n = {};
  for (const e of rs) if (e.method === "GET") n[e.url] = (n[e.url] ?? 0) + 1;
  return Object.fromEntries(Object.entries(n).filter(([, c]) => c > 1));
}

/** Click (or run) and resolve with ms until `ready` matches, measured in the page from the click to the next frame after. */
const CLICK_TO_PAINT = ({ click, hash, ready }) => new Promise((res) => {
  const t0 = performance.now();
  if (click) document.querySelector(click).click();
  else if (hash) window.location.hash = hash;
  const done = () => requestAnimationFrame(() => res(+(performance.now() - t0).toFixed(1)));
  const ok = () => !!document.querySelector(ready);
  if (ok()) return done();
  const mo = new MutationObserver(() => { if (ok()) { mo.disconnect(); done(); } });
  mo.observe(document.body, { subtree: true, childList: true, attributes: true, characterData: true });
  setTimeout(() => { mo.disconnect(); res(null); }, 30000);
});

// Each screen's DATA, never its skeleton or headers.
const SCREENS = [
  { name: "routes", nav: '.nav a[href="#/routes"]', ready: ".rtx-centre .rb-col, .rtx-centre svg [data-node], .rtx-centre .rm-row" },
  { name: "fleet", nav: '.nav a[href="#/fleet"]', ready: '.rk-row[role="row"]:not(.rk-hdr) .rk-nm' },
  { name: "money", nav: '.nav a[href="#/money"]', ready: ".mn-sec" },
  { name: "doctor", nav: '.nav a[href="#/doctor"]', ready: ".dr-rw" },
  { name: "start", hash: "#/start", ready: '.launch-path .chip' },
  { name: "sessions", nav: '.nav a[href="#/sessions"]', ready: ".sx-msg" },
];

try {
  const ctx = await browser.newContext({ viewport: { width: 1512, height: 945 }, deviceScaleFactor: 1 });
  const page = await ctx.newPage();
  track(page);
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));

  // ---- load ---------------------------------------------------------------------------------------------------------------
  const l0 = Date.now();
  await page.goto(muster.url, { waitUntil: "commit" });
  const loadMs = await page.evaluate(() => new Promise((res) => {
    const t = () => (document.querySelector(".sx-msg") ? requestAnimationFrame(() => res(+performance.now().toFixed(1))) : requestAnimationFrame(t));
    t();
  }));
  await page.waitForTimeout(4000);
  const loadReqs = since(0);
  result.load = { contentPaintedMs: loadMs, requests: table(loadReqs, l0), chains: chains(loadReqs), dupes: dupes(loadReqs) };
  log(`load: sessions painted at ${loadMs} ms, ${loadReqs.length} requests`);

  // ---- every screen, twice ------------------------------------------------------------------------------------------------
  result.screens = {};
  for (const visit of [1, 2]) {
    for (const s of SCREENS) {
      const i = reqs.length;
      const t0 = Date.now();
      const ms = await page.evaluate(CLICK_TO_PAINT, { click: s.nav, hash: s.hash, ready: s.ready });
      await page.waitForTimeout(2500); // trailing requests
      const rs = since(i);
      (result.screens[s.name] ??= {})[`visit${visit}`] = { clickToContentMs: ms, requests: table(rs, t0), chains: chains(rs), dupes: dupes(rs) };
      log(`${s.name} visit ${visit}: ${ms} ms, ${rs.length} requests`);
    }
  }

  // ---- what a revisit shows while the server is slow (FETCH_SHOTS=<dir>): every API answer held back FETCH_SHOT_DELAY_MS
  // (default 800, about a cold server's), a screenshot 300 ms after the click (after the screen's fade-in) ---------------
  if (process.env.FETCH_SHOTS) {
    fs.mkdirSync(process.env.FETCH_SHOTS, { recursive: true });
    const delay = Number(process.env.FETCH_SHOT_DELAY_MS ?? 800);
    const hold = (r) => (r.request().method() === "GET" ? new Promise((ok) => setTimeout(ok, delay)).then(() => r.continue()) : r.continue());
    await page.route("**/api/v1/**", hold);
    for (const s of SCREENS.filter((x) => ["routes", "fleet", "money", "doctor"].includes(x.name))) {
      await page.evaluate(() => { window.location.hash = "#/sessions"; });
      await page.waitForSelector(".sx-msg");
      await page.waitForTimeout(400);
      await page.evaluate((sel) => document.querySelector(sel).click(), s.nav);
      await page.waitForTimeout(300);
      await page.screenshot({ path: path.join(process.env.FETCH_SHOTS, `revisit-${s.name}.png`) });
      result.shots = [...(result.shots ?? []), `revisit-${s.name}.png`];
      await page.waitForTimeout(delay + 1500);
    }
    await page.unroute("**/api/v1/**", hold);
    await page.evaluate(() => { window.location.hash = "#/sessions"; });
    await page.waitForSelector(".sx-msg");
    await page.waitForTimeout(1500);
  }

  // ---- open an earlier session from the rail (a different one from the one shown) ----------------------------------------
  {
    await page.getByRole("button", { name: "Switch session" }).click();
    const target = await page.evaluate(() => { const a = [...document.querySelectorAll("a.sx-ch:not(.sel)")][0]; return a ? a.getAttribute("href") : null; });
    await page.keyboard.press("Escape");
    if (target) {
      for (const visit of [1, 2]) {
        if (visit === 2) { await page.evaluate(() => { window.location.hash = "#/routes"; }); await page.waitForTimeout(1500); }
        const i = reqs.length;
        const t0 = Date.now();
        const ms = await page.evaluate(({ href }) => new Promise((res) => {
          const t = performance.now();
          window.location.hash = href;
          const id = href.split("/").pop();
          const ok = () => !!document.querySelector(`.sx-stage[data-session-id="${id}"]`) && !!document.querySelector(".sx-msg");
          const step = () => (ok() ? requestAnimationFrame(() => res(+(performance.now() - t).toFixed(1))) : requestAnimationFrame(step));
          step();
        }), { href: target });
        await page.waitForTimeout(2500);
        const rs = since(i);
        (result.session ??= {})[`visit${visit}`] = { clickToContentMs: ms, requests: table(rs, t0), chains: chains(rs), dupes: dupes(rs) };
        log(`session visit ${visit}: ${ms} ms, ${rs.length} requests`);
      }
    }
  }

  // ---- Context window (its own page, same cookie) --------------------------------------------------------------------------
  {
    const sid = await page.evaluate(() => fetch("api/v1/sessions").then((r) => r.json()).then((l) => l[0]?.id ?? null));
    if (sid) {
      const cx = await ctx.newPage();
      track(cx);
      const i = reqs.length;
      const t0 = Date.now();
      await cx.goto(`${base}#/context/${sid}`, { waitUntil: "commit" });
      const ms = await cx.evaluate(() => new Promise((res) => {
        const t = () => (document.querySelector(".cx-kpis, .cx-empty") ? requestAnimationFrame(() => res(+performance.now().toFixed(1))) : requestAnimationFrame(t));
        t();
      }));
      await cx.waitForTimeout(2500);
      const rs = since(i);
      result.context = { loadToContentMs: ms, requests: table(rs, t0), chains: chains(rs), dupes: dupes(rs) };
      log(`context: ${ms} ms, ${rs.length} requests`);
      await cx.close();
    }
  }

  // ---- early: a fresh page, a click the moment the first screen is painted (nothing fetched ahead yet), then the pointer
  // resting on a link for 150 ms before its click, on a nav item and on an earlier session's row --------------------------
  {
    const ectx = await browser.newContext({ viewport: { width: 1512, height: 945 }, deviceScaleFactor: 1 });
    const ep = await ectx.newPage();
    track(ep);
    await ep.goto(muster.url, { waitUntil: "commit" });
    await ep.waitForSelector(".sx-msg");
    const early = {};
    const run = async (label, s, hover) => {
      if (hover) { await ep.hover(hover); await ep.waitForTimeout(150); }
      const i = reqs.length;
      const t0 = Date.now();
      const ms = await ep.evaluate(CLICK_TO_PAINT, { click: s.nav, hash: s.hash, ready: s.ready });
      await ep.waitForTimeout(1200);
      const rs = since(i);
      early[label] = { clickToContentMs: ms, requests: table(rs, t0) };
      log(`early ${label}: ${ms} ms, ${rs.length} requests after the click`);
    };
    await run("routes_click_at_once", SCREENS[0]);
    await run("fleet_hover_then_click", SCREENS[1], SCREENS[1].nav);
    await run("doctor_hover_then_click", SCREENS[3], SCREENS[3].nav);
    await run("sessions_click", SCREENS[5]);
    await ep.getByRole("button", { name: "Switch session" }).click();
    const row = await ep.evaluate(() => { const a = [...document.querySelectorAll("a.sx-ch:not(.sel)")].at(-1); return a ? a.getAttribute("href") : null; });
    if (row) {
      await run("session_row_hover_then_click", { nav: `a.sx-ch[href="${row}"]`, ready: `.sx-stage[data-session-id="${row.split("/").pop()}"] .sx-msg` }, `a.sx-ch[href="${row}"]`);
    }
    result.early = early;
    await ectx.close();
  }

  // ---- polls: sit on Start, visible then hidden --------------------------------------------------------------------------------
  async function idle(label) {
    const i = reqs.length;
    await page.waitForTimeout(IDLE_S * 1000);
    const rs = since(i).filter((e) => e.method === "GET");
    const by = {};
    for (const e of rs) {
      const k = e.url;
      const prev = [...reqs.slice(0, reqs.indexOf(e))].reverse().find((p) => p.url === k && p.hash);
      (by[k] ??= { n: 0, unchanged: 0 }).n++;
      if (prev && prev.hash === e.hash) by[k].unchanged++;
    }
    result[`idle_${label}`] = { seconds: IDLE_S, requests: rs.length, unchanged: Object.values(by).reduce((a, x) => a + x.unchanged, 0), byUrl: by };
    log(`idle ${label}: ${rs.length} requests in ${IDLE_S} s`);
  }
  await page.evaluate(() => { window.location.hash = "#/start"; });
  await page.waitForTimeout(3000);
  await idle("visible");
  await page.evaluate(() => {
    Object.defineProperty(Document.prototype, "visibilityState", { configurable: true, get: () => "hidden" });
    Object.defineProperty(Document.prototype, "hidden", { configurable: true, get: () => true });
    document.dispatchEvent(new Event("visibilitychange"));
    window.dispatchEvent(new Event("blur"));
  });
  await idle("hidden");
  // back in view: what it asks for when the window shows again
  {
    const i = reqs.length;
    const t0 = Date.now();
    await page.evaluate(() => {
      Object.defineProperty(Document.prototype, "visibilityState", { configurable: true, get: () => "visible" });
      Object.defineProperty(Document.prototype, "hidden", { configurable: true, get: () => false });
      document.dispatchEvent(new Event("visibilitychange"));
      window.dispatchEvent(new Event("focus"));
    });
    await page.waitForTimeout(3000);
    result.shown_again = { requests: table(since(i), t0) };
  }
  result.errors = errors;
} finally {
  await browser.close();
  const exited = new Promise((r) => muster.child.once("exit", r));
  stopMuster(muster.child);
  await Promise.race([exited, new Promise((r) => setTimeout(r, 5000))]);
  fs.rmSync(work, { recursive: true, force: true });
}
fs.writeFileSync(OUT, JSON.stringify(result, null, 1));
console.log("wrote", OUT);
