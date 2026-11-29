// Read-only tour: the REAL `muster web` on this machine's real data, every screen, light and dark.
// Starts no session. Screenshots go to $TOUR_OUT, with findings.json beside them (console errors, layout shift on
// load, clipped text, horizontal overflow, where the search box sat) for each shot. Then the empty state (a fresh
// MUSTER_HOME) and the error states (the API answering 500), each screen.
// It fails (exit 1) on a console error, a screen that shifts by more than 0.01 while it loads, a page wider than the
// window, a search box that is not in the same place on every screen of one window size, or an agent, model or
// provider name cut short where it is the row's name (the session's route line, the route rack, the lists).
// Usage: node web/e2e/tour.mjs
//   TOUR_OUT=<dir>          where the screenshots go
//   TOUR_CWD=<folder>       the start folder
//   TOUR_VIEWPORTS=1440x900,1024x768   the window sizes (default 1440x900)
//   TOUR_DPR=1|2            device pixel ratio (default 2)
//   MUSTER_HOME=<dir>         a COPY of ~/.muster, so the tour reads real data and never writes the real folder
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { chromium } from "playwright-core";
import { chromePath, startMuster, stopMuster, shots } from "./lib.mjs";

const out = process.env.TOUR_OUT || path.join(shots, "tour");
fs.mkdirSync(out, { recursive: true });
const viewports = (process.env.TOUR_VIEWPORTS || "1440x900").split(",").map((v) => { const [w, h] = v.split("x").map(Number); return { width: w, height: h }; });
const dpr = Number(process.env.TOUR_DPR || 2);
const cwd = process.env.TOUR_CWD || process.cwd();
const muster = await startMuster({ cwd });
const empty = await startMuster({ cwd, env: { MUSTER_HOME: fs.mkdtempSync(path.join(os.tmpdir(), "muster-tour-empty-")) } });
const browser = await chromium.launch({ headless: true, executablePath: chromePath() });
const findings = [];
const SCREENS = ["sessions", "start", "routes", "fleet", "money", "doctor"];

/** What can be measured on the page as it stands: text cut off inside its box, a page wider than the window, the
 *  layout shift so far, and the search box's place. */
const measure = (page) => page.evaluate(() => {
  const clipped = [];
  for (const el of document.querySelectorAll(".app *")) {
    if (!(el instanceof HTMLElement) || el.children.length > 2 || !el.textContent?.trim()) continue;
    const cs = getComputedStyle(el);
    if (cs.display === "none" || cs.visibility === "hidden" || el.closest(".sr-only,[aria-hidden=true]")) continue;
    const r = el.getBoundingClientRect();
    if (r.width === 0 || r.bottom < 0 || r.top > innerHeight) continue;
    const cutX = el.scrollWidth > el.clientWidth + 1 && cs.overflowX !== "visible" && cs.overflowX !== "auto" && cs.overflowX !== "scroll";
    if (cutX) clipped.push({ text: el.textContent.trim().slice(0, 80), cls: el.className?.toString().slice(0, 40), ellipsis: cs.textOverflow === "ellipsis", w: Math.round(el.clientWidth), need: el.scrollWidth });
  }
  // Names that must be read whole: an agent, model or provider cut to "Antigravi…" or "gemini-4-carbo" hides which one it is.
  const namesCut = [];
  for (const el of document.querySelectorAll(".sx-routeln .nm, .st-rt .rn .t, .st-it .nm, .rk-nm b, .dr-nm > .bi-row, .rb-t b, .sx-msg .w")) {
    const box = el.getBoundingClientRect();
    if (box.width === 0 || box.bottom < 0 || box.top > innerHeight) continue;
    const range = document.createRange();
    range.selectNodeContents(el);
    if (range.getBoundingClientRect().width > box.width + 0.5) namesCut.push(el.textContent.trim().slice(0, 60));
  }
  const s = document.querySelector(".chrome .search")?.getBoundingClientRect();
  return {
    clipped,
    namesCut,
    pageOverflowX: document.documentElement.scrollWidth > innerWidth + 1 || document.body.scrollWidth > innerWidth + 1,
    cls: Math.round((window.__cls ?? 0) * 1000) / 1000,
    search: s && s.width > 0 ? `${Math.round(s.x)}+${Math.round(s.width)}` : null,
  };
});

async function context(vp, theme) {
  const ctx = await browser.newContext({ viewport: vp, deviceScaleFactor: dpr });
  await ctx.addInitScript((t) => {
    try { localStorage.setItem("muster-theme", t); } catch { /* blocked */ }
    window.__cls = 0;
    window.__shifts = [];
    try {
      new PerformanceObserver((l) => {
        for (const e of l.getEntries()) {
          if (e.hadRecentInput) continue;
          window.__cls += e.value;
          // what moved, for the report: the element and its box before and after
          const src = (e.sources || []).map((s) => { const n = s.node; const d = n && n.nodeType === 1 ? `${n.tagName.toLowerCase()}.${String(n.className).split(" ")[0]}` : "#text"; return `${d} ${Math.round(s.previousRect.x)},${Math.round(s.previousRect.y)} -> ${Math.round(s.currentRect.x)},${Math.round(s.currentRect.y)}`; });
          window.__shifts.push(`${e.value.toFixed(3)} @${Math.round(e.startTime)}ms ${src.join("; ")}`);
        }
      }).observe({ type: "layout-shift", buffered: true });
    } catch { /* no API */ }
  }, theme);
  return ctx;
}

/** A page on `server` whose shots are named `<tag>-<name>.png`; `visit` loads a screen fresh and records its load shift. */
async function tourPage(ctx, server, tag) {
  const page = await ctx.newPage();
  const origin = new URL(server.url).origin;
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  page.on("console", (m) => m.type() === "error" && !/favicon|Failed to load resource/.test(m.text()) && errors.push(m.text()));
  await page.goto(server.url, { waitUntil: "networkidle" });
  let load = null;
  let moves = null;
  const shoot = async (name, full = false) => {
    const file = path.join(out, `${tag}-${name}.png`);
    await page.screenshot({ path: file, fullPage: full });
    const m = await measure(page);
    findings.push({ shot: path.basename(file), group: tag, ...m, loadCls: load, loadShifts: moves, errors: errors.splice(0) });
    load = null;
    moves = null;
  };
  const visit = async (hash) => {
    await page.goto(`${origin}/${hash}`, { waitUntil: "networkidle" });
    await page.reload({ waitUntil: "networkidle" });
    await page.waitForTimeout(1200);
    [load, moves] = await page.evaluate(() => [Math.round((window.__cls ?? 0) * 1000) / 1000, window.__shifts ?? []]);
  };
  return { page, shoot, visit, origin };
}

try {
  for (const vp of viewports) {
    for (const theme of ["light", "dark"]) {
      const tag = `${vp.width}-${theme}`;
      const ctx = await context(vp, theme);
      const { page, shoot, visit } = await tourPage(ctx, muster, tag);

      // Sessions: the default pick, then each session on record
      await visit("#/sessions");
      await shoot("sessions");
      const ids = await page.evaluate(() => fetch("/api/v1/sessions").then((r) => r.json()).then((j) => (Array.isArray(j) ? j : j.sessions ?? []).map((s) => s.id)));
      for (const id of ids) {
        await visit(`#/sessions/${id}`);
        await shoot(`sessions-${id.slice(0, 8)}`);
      }
      if (ids.length) {
        await page.getByRole("button", { name: "More" }).click();
        await page.waitForTimeout(200);
        await shoot("sessions-more-menu");
        await page.keyboard.press("Escape");
        await page.keyboard.press("Control+k");
        await page.getByRole("dialog", { name: "Command palette" }).waitFor();
        await page.waitForTimeout(500);
        await shoot("palette");
        await page.keyboard.type("switch");
        await page.waitForTimeout(300);
        await shoot("palette-switch");
        await page.keyboard.press("Escape");
      }

      // Start: every agent (never pressing Start or Enter)
      await visit("#/start");
      await shoot("start");
      await page.getByRole("button", { name: "Choose agent" }).click();
      const agents = page.getByRole("radiogroup", { name: "Agent" }).getByRole("radio");
      const n = await agents.count();
      for (let i = 0; i < n; i++) {
        const a = agents.nth(i);
        if ((await a.getAttribute("class"))?.includes("dis")) continue;
        const nm = (await a.getAttribute("aria-label")) ?? (await a.innerText()).replace(/\s+/g, " ").trim().split(" ").slice(0, 2).join("-").replace(/[^A-Za-z0-9-]+/g, "").toLowerCase();
        await a.click();
        await page.getByRole("button", { name: "Done", exact: true }).click();
        await page.getByRole("button", { name: "Choose route" }).click();
        await page.waitForTimeout(600);
        await shoot(`start-${i + 1}-${nm}`);
        const more = page.getByRole("link", { name: /Show them/ });
        if (await more.count()) { await more.click(); await page.waitForTimeout(300); await shoot(`start-${i + 1}-${nm}-all`); }
        await page.getByRole("button", { name: "Done", exact: true }).click();
        await page.getByRole("button", { name: "Choose agent" }).click();
      }
      await page.getByRole("button", { name: "Done", exact: true }).click();
      await page.getByRole("button", { name: "Choose route" }).click();
      await page.getByRole("button", { name: "Map", exact: true }).click();
      await page.waitForTimeout(400);
      await shoot("start-map");

      // Routes: the board, Expand all, Wires, a picked model
      await visit("#/routes");
      await shoot("routes");
      const expand = page.getByRole("button", { name: "Expand all" });
      if (await expand.count()) { await expand.click(); await page.waitForTimeout(400); await shoot("routes-expanded"); await page.getByRole("button", { name: "Collapse all" }).click(); }
      await page.getByRole("radio", { name: "Wires" }).click();
      await page.waitForTimeout(500);
      await shoot("routes-wires");
      await page.getByRole("radio", { name: "Board" }).click();
      await page.waitForTimeout(300);
      const pick = page.locator(".rb-m").nth(1);
      if (await pick.count()) { await pick.click(); await page.waitForTimeout(400); await shoot("routes-picked"); }

      // Fleet, with the first detail open
      await visit("#/fleet");
      await shoot("fleet");
      const det = page.getByRole("button", { name: "Detail" }).first();
      if (await det.count()) { await det.click(); await page.waitForTimeout(300); await shoot("fleet-detail"); }

      // Money (owned elsewhere; looked at, not fixed here)
      await visit("#/money");
      await shoot("money");

      // Doctor, then every probe sheet open (scrolled to them)
      await visit("#/doctor");
      await shoot("doctor");
      await page.evaluate(() => { document.querySelectorAll("details.dr-sh").forEach((d) => { d.open = true; }); document.querySelector("[aria-label='Probe sheets']")?.scrollIntoView(); });
      await page.waitForTimeout(300);
      await shoot("doctor-sheets");
      await ctx.close();

      // The empty state: a fresh home with no sessions on record
      {
        const ectx = await context(vp, theme);
        const e = await tourPage(ectx, empty, `${tag}-empty`);
        for (const s of SCREENS) { await e.visit(`#/${s}`); await e.shoot(s); }
        await ectx.close();
      }
      // The error states: every API read answers 500 (the boot read too, after the first load)
      {
        const xctx = await context(vp, theme);
        const x = await tourPage(xctx, muster, `${tag}-error`);
        await x.page.route(/\/api\/v1\/(?!boot)/, (r) => r.request().method() === "GET" ? r.fulfill({ status: 500, contentType: "application/json", body: JSON.stringify({ error: "the tour failed this read on purpose" }) }) : r.fallback());
        for (const s of SCREENS) { await x.visit(`#/${s}`); await x.shoot(s); }
        // errors are expected here; the console lines they cause are not counted
        for (const f of findings) if (f.group === `${tag}-error`) f.errors = [];
        await xctx.close();
      }
    }
  }
  // the menu bar popover at its real size (380 x 520), light and dark
  for (const theme of ["light", "dark"]) {
    const ctx = await browser.newContext({ viewport: { width: 380, height: 520 }, deviceScaleFactor: dpr });
    await ctx.addInitScript((t) => { try { localStorage.setItem("muster-theme", t); } catch { /* blocked */ } }, theme);
    const pop = await ctx.newPage();
    await pop.goto(muster.url.replace(/\/\?t=/, "/menubar?t="), { waitUntil: "networkidle" });
    await pop.goto(`${new URL(muster.url).origin}/menubar`, { waitUntil: "networkidle" });
    await pop.waitForTimeout(700);
    await pop.screenshot({ path: path.join(out, `menubar-${theme}.png`) });
    await ctx.close();
  }
  fs.writeFileSync(path.join(out, "findings.json"), JSON.stringify(findings, null, 1));
  const errs = findings.flatMap((f) => f.errors.map((e) => `${f.shot}: ${e}`));
  const shifts = findings.filter((f) => f.loadCls != null && f.loadCls > 0.01).map((f) => `${f.shot} ${f.loadCls} [${f.loadShifts.join(" | ")}]`);
  const wide = findings.filter((f) => f.pageOverflowX).map((f) => f.shot);
  const cut = findings.filter((f) => f.namesCut.length).map((f) => `${f.shot}: ${f.namesCut.join(", ")}`);
  const moved = [];
  for (const vp of viewports) {
    const at = new Set(findings.filter((f) => f.shot.startsWith(`${vp.width}-`) && f.search && !/palette/.test(f.shot)).map((f) => f.search));
    if (at.size > 1) moved.push(`${vp.width}: ${[...at].join(" | ")}`);
  }
  console.log(`tour: ${findings.length} shots in ${out}`);
  console.log("console errors:", JSON.stringify(errs));
  console.log("layout shift on load > 0.01:", JSON.stringify(shifts));
  console.log("page wider than the window:", JSON.stringify(wide));
  console.log("search box moved:", JSON.stringify(moved));
  console.log("names cut short:", JSON.stringify(cut));
  if (errs.length || shifts.length || wide.length || moved.length || cut.length) { console.log("TOUR FAIL"); process.exitCode = 1; } else console.log("TOUR PASS");
} finally { await browser.close(); stopMuster(muster.child); stopMuster(empty.child); }
