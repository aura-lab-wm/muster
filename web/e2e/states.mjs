// The transient states, headless: skeletons while the API is held, the palette, the diff dialog, stacked toasts,
// the needs-you bar with an Allow in flight and after a failed answer, the /menubar popover, and "Jump to latest".
// The REAL `aura web` with the fake ACP agents (tests/fixtures/agent_acp.py permedit, e2e/perf-agent.py); the API is
// delayed or failed with Playwright routes. Light and dark, 1440x900 (the popover 380x520).
// Usage: cargo build -p aura && (cd web && npm ci && npm run build) && cargo build -p aura &&
//        STATES_OUT=/abs/dir node web/e2e/states.mjs
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { chromium } from "playwright-core";
import { chooseLaunch, showSessionDetails, startAura, stopAura, chromePath, git, root, here, PY, until } from "./lib.mjs";

const OUT = process.env.STATES_OUT || fs.mkdtempSync(path.join(os.tmpdir(), "aura-states-"));
fs.mkdirSync(OUT, { recursive: true });
const mkRepo = () => {
  const r = fs.mkdtempSync(path.join(os.tmpdir(), "aura-states-repo-"));
  git(r, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(r, "a.txt"), "one\n");
  git(r, "add", "-A");
  git(r, "commit", "-q", "-m", "init");
  return r;
};
const start = async (argv) => {
  const cwd = mkRepo();
  const a = await startAura({ cwd, stub: ["grok"], env: { AURA_HOME: fs.mkdtempSync(path.join(os.tmpdir(), "aura-states-home-")) }, args: ["--test-argv", `grok=${JSON.stringify(argv)}`] });
  return { ...a, cwd };
};
const fixture = path.join(root, "tests/fixtures/agent_acp.py");
const perfAgent = path.join(here, "perf-agent.py");

const post = (page, p, body) => page.evaluate(([p, body]) => fetch(`/api/v1${p}`, { method: "POST", headers: { "X-Aura": "1", "Content-Type": "application/json" }, body: JSON.stringify(body ?? {}) }).then((r) => r.json()), [p, body]);
const get = (page, p) => page.evaluate((p) => fetch(`/api/v1${p}`).then((r) => r.json()), p);
const status = async (page, sid) => (await get(page, `/sessions/${sid}`)).status;
const idle = (page, sid, turns) => until(async () => { const s = await get(page, `/sessions/${sid}`); return s.status === "idle" && s.turns.length >= turns; }, "idle");

const made = [];
const shoot = async (page, name, theme) => {
  const file = path.join(OUT, `${theme}-${name}.png`);
  await page.screenshot({ path: file });
  made.push(file);
  console.log("shot", file);
};

/** Hold the matching requests of one method until `release()`; a held request is not answered meanwhile. */
async function gate(page, pattern, method = "GET") {
  let open;
  const opened = new Promise((r) => (open = r));
  const h = async (route) => {
    if (route.request().method() !== method) return route.fallback();
    await opened;
    await route.fallback();
  };
  await page.route(pattern, h);
  return { release: async () => { open(); await page.unroute(pattern, h).catch(() => undefined); } };
}

const browser = await chromium.launch({ headless: true, executablePath: chromePath() });
const errors = [];
const ctxFor = async (theme, viewport = { width: 1440, height: 900 }) => {
  const ctx = await browser.newContext({ viewport, deviceScaleFactor: 2 });
  await ctx.grantPermissions(["clipboard-read", "clipboard-write"], { origin: new URL(A_URL).origin }).catch(() => undefined);
  await ctx.addInitScript((t) => { try { localStorage.setItem("aura-theme", t); } catch { /* blocked */ } }, theme);
  return ctx;
};
const track = (page, label) => {
  page.on("pageerror", (e) => errors.push(`${label}: ${e}`));
  page.on("console", (m) => m.type() === "error" && !/favicon|Failed to load resource/.test(m.text()) && errors.push(`${label}: ${m.text()}`));
};

let A_URL = "http://127.0.0.1:1";
const servers = [];
try {
  const A = await start([PY, fixture, "permedit", "", "grok-4.7"]); // permission requests
  servers.push(A);
  A_URL = A.url;
  const B = await start([PY, perfAgent, "perf"]); // a long transcript to scroll
  servers.push(B);
  const origin = new URL(A.url).origin;

  const seedCtx = await browser.newContext();
  const seed = await seedCtx.newPage();
  await seed.goto(A.url, { waitUntil: "networkidle" });
  const newAsk = async (page, prompt) => {
    const id = (await post(page, "/sessions", { agent: "grok", build: "default", route: "grok-4.7", cwd: A.cwd, permission: "ask" })).id;
    await post(page, `/sessions/${id}/prompt`, { text: prompt });
    await until(async () => (await status(page, id)) === "waiting", "session waiting");
    return id;
  };
  const finish = async (page, sid) => { // answer what is left through the API so the next state starts clean
    for (let i = 0; i < 3 && (await status(page, sid)) === "waiting"; i++) {
      const ev = (await get(page, `/sessions/${sid}/events`)).events;
      const open = ev.filter((e) => e.type === "permission_request" && !ev.some((d) => d.type === "permission_decided" && d.id === e.id));
      if (!open.length) break;
      await post(page, `/sessions/${sid}/permission`, { request_id: open[0].id, option: "allow_once" });
      await new Promise((r) => setTimeout(r, 400));
    }
  };

  // one finished session on A, with a recorded change, for the skeleton / diff / toast shots
  const done = await newAsk(seed, "edit the file for the diff");
  await finish(seed, done);
  await idle(seed, done, 1);
  await until(async () => (await get(seed, `/sessions/${done}/changes`)).turns.length === 1, "the end-of-turn snapshot");
  await seedCtx.close();

  // a long transcript on B
  const bCtx = await browser.newContext();
  const bSeed = await bCtx.newPage();
  await bSeed.goto(B.url, { waitUntil: "networkidle" });
  const long = (await post(bSeed, "/sessions", { agent: "grok", build: "default", route: "grok-4.7", cwd: B.cwd, permission: "bypass" })).id;
  for (let n = 1; n <= 14; n++) { await post(bSeed, `/sessions/${long}/prompt`, { text: `SHORT ${n}: read the file and report` }); await idle(bSeed, long, n); }
  let bTurns = 14;

  for (const theme of ["light", "dark"]) {
    console.log(`\n=== ${theme} ===`);
    const ctx = await ctxFor(theme);
    const page = await ctx.newPage();
    track(page, `${theme}/main`);

    // ---- skeletons: hold the API reads, look at the screen, release -----------------------------------------------
    const held = async (name, pattern, go, ready) => {
      const p = await ctx.newPage();
      track(p, `${theme}/${name}`);
      const g = await gate(p, pattern);
      await p.goto(A.url, { waitUntil: "domcontentloaded" });
      await p.waitForLoadState("networkidle").catch(() => undefined);
      await go(p);
      await p.waitForTimeout(500);
      await shoot(p, `skeleton-${name}`, theme);
      await g.release();
      if (ready) await ready(p).catch((e) => console.log(`  (${name} did not settle: ${String(e).slice(0, 80)})`));
      await p.close();
    };
    const hash = (h) => (p) => p.evaluate((h) => { location.hash = h; }, h);
    await held("sessions", /\/api\/v1\/sessions\/[^/]+\/(events|changes)/, async (p) => { await hash(`#/sessions/${done}`)(p); await showSessionDetails(p, "Changes"); }, (p) => p.getByRole("button", { name: "Open diff" }).waitFor({ timeout: 8000 }));
    await held("start-routes", /\/api\/v1\/routes/, async (p) => {
      await p.evaluate(() => { location.hash = "#/start"; });
      await chooseLaunch(p, "Agent", /^Grok/);
      await p.getByRole("button", { name: "Choose route" }).click();
    });
    await held("fleet", /\/api\/v1\/fleet/, hash("#/fleet"));
    await held("money", /\/api\/v1\/money/, hash("#/money"));
    await held("doctor", /\/api\/v1\/doctor/, hash("#/doctor"));
    {
      // the diff dialog while its reads are held: open it from a loaded session, then hold the reads and reopen
      const p = await ctx.newPage();
      track(p, `${theme}/diff-skeleton`);
      await p.goto(`${A.url}#/sessions/${done}`, { waitUntil: "networkidle" });
      await showSessionDetails(p, "Changes");
      await p.getByRole("button", { name: "Open diff" }).waitFor();
      const g = await gate(p, /\/api\/v1\/sessions\/[^/]+\/(changes|diff)/);
      await p.getByRole("button", { name: "Open diff" }).click();
      await p.getByRole("dialog", { name: /Changes/ }).waitFor();
      await p.waitForTimeout(400);
      await shoot(p, "skeleton-diff-dialog", theme);
      await g.release();
      await p.close();
    }

    // ---- the palette (shortcut hints), the diff dialog, three toasts ----------------------------------------------
    await page.goto(`${A.url}#/sessions/${done}`, { waitUntil: "networkidle" });
    await showSessionDetails(page, "Changes");
    await page.getByRole("button", { name: "Open diff" }).waitFor();
    await page.keyboard.press("Control+k");
    const pal = page.getByRole("dialog", { name: "Command palette" });
    await pal.waitFor();
    await page.waitForTimeout(300);
    await shoot(page, "palette", theme);
    await page.keyboard.press("Escape");
    await pal.waitFor({ state: "detached" });

    await page.getByRole("button", { name: "Open diff" }).click();
    const dlg = page.getByRole("dialog", { name: /Changes/ });
    await dlg.getByText("a.txt").first().waitFor();
    await page.waitForTimeout(300);
    await shoot(page, "diff-dialog", theme);
    await page.keyboard.press("Escape");
    await dlg.waitFor({ state: "detached" });

    for (let i = 0; i < 3; i++) {
      await page.getByRole("button", { name: "More" }).click();
      await page.getByRole("menuitem", { name: "Copy session id" }).click();
      await page.waitForTimeout(250);
    }
    await shoot(page, "toasts-three", theme);
    await page.waitForTimeout(4600); // let them leave before the next state

    // ---- needs-you: Allow pending, then a failed answer -----------------------------------------------------------
    const s1 = await newAsk(page, "edit the pending file");
    await page.goto(`${A.url}#/sessions/${s1}`, { waitUntil: "networkidle" });
    const need = page.getByRole("region", { name: "Needs you" });
    await need.waitFor();
    await page.waitForTimeout(300);
    await shoot(page, "needs-you-idle", theme);
    const hold = await gate(page, /\/api\/v1\/sessions\/[^/]+\/permission/, "POST");
    await need.getByRole("button", { name: /Allow once/ }).click();
    await page.waitForTimeout(350);
    await shoot(page, "needs-you-allow-pending", theme);
    await hold.release();
    await until(async () => (await status(page, s1)) !== "waiting", "the held Allow resolves");
    await finish(page, s1);

    const s2 = await newAsk(page, "edit the failing file");
    await page.goto(`${A.url}#/sessions/${s2}`, { waitUntil: "networkidle" });
    await need.waitFor();
    let failed = false;
    const permUrl = /\/api\/v1\/sessions\/[^/]+\/permission/;
    const failOnce = async (route) => {
      if (route.request().method() !== "POST" || failed) return route.fallback();
      failed = true;
      await route.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "The agent did not take the answer. Try again." }) });
    };
    await page.route(permUrl, failOnce);
    await need.getByRole("button", { name: /Allow once/ }).click();
    await page.getByRole("status").filter({ hasText: /did not take the answer/ }).waitFor();
    await page.waitForTimeout(450);
    await shoot(page, "needs-you-failed-answer", theme);
    await page.unroute(permUrl, failOnce);
    assert.equal(await status(page, s2), "waiting", "a failed answer leaves the request open");
    await need.getByRole("button", { name: /Allow once/ }).waitFor();
    await finish(page, s2);
    await page.waitForTimeout(4600);

    // ---- the /menubar popover: a pending request, then an Allow in flight -----------------------------------------
    const s3 = await newAsk(page, "edit for the popover");
    const pctx = await ctxFor(theme, { width: 380, height: 520 });
    const pop = await pctx.newPage();
    track(pop, `${theme}/menubar`);
    await pop.goto(A.url, { waitUntil: "networkidle" }); // the token sets the cookie for this context
    await pop.goto(`${origin}/menubar`, { waitUntil: "networkidle" });
    const popNeed = pop.getByRole("region", { name: "Needs you" });
    await popNeed.waitFor();
    await pop.waitForTimeout(300);
    await shoot(pop, "menubar-pending", theme);
    const hold2 = await gate(pop, permUrl, "POST");
    await popNeed.getByRole("button", { name: "Allow once" }).click();
    await pop.waitForTimeout(350);
    await shoot(pop, "menubar-allow-in-flight", theme);
    await hold2.release();
    await until(async () => (await status(page, s3)) !== "waiting", "the popover Allow resolves");
    await finish(page, s3);
    await pctx.close();

    // ---- Sessions stream scrolled up with Jump to latest ----------------------------------------------------------
    const jp = await ctx.newPage();
    track(jp, `${theme}/jump`);
    await jp.goto(`${B.url}#/sessions/${long}`, { waitUntil: "networkidle" });
    const scroller = jp.getByRole("region", { name: "Transcript" });
    await scroller.waitFor();
    await jp.getByLabel("Message to the agent").fill("STREAM 600");
    await jp.getByRole("button", { name: /^Send/ }).click();
    await jp.waitForTimeout(500);
    await scroller.evaluate((el) => { el.scrollTop = Math.max(0, el.scrollTop - 600); el.dispatchEvent(new WheelEvent("wheel", { deltaY: -600, bubbles: true })); });
    await jp.getByRole("button", { name: "Jump to latest" }).waitFor();
    await jp.waitForTimeout(300);
    await shoot(jp, "sessions-jump-to-latest", theme);
    await jp.getByRole("button", { name: "Jump to latest" }).click();
    await jp.getByRole("button", { name: "Jump to latest" }).waitFor({ state: "detached" });
    bTurns += 1;
    await idle(jp, long, bTurns);
    await jp.close();
    await ctx.close();
  }
  await bCtx.close();
  console.log(`\nstates: ${made.length} screenshots in ${OUT}`);
  assert.deepEqual(errors, [], "no console or page errors");
} catch (e) {
  console.error("STATES FAIL:", e);
  process.exitCode = 1;
} finally {
  await browser.close();
  for (const s of servers) stopAura(s.child);
}
