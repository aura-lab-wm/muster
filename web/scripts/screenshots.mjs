// Headless screenshots of every screen, light and dark, at desktop, tablet and phone widths, against the mock server.
// Usage: node scripts/screenshots.mjs   (builds are served from web/dist by the mock on :3180)
// Knobs: MOCK_PORT (default 3180; give parallel runs their own), SHOTS_OUT (folder, default web/screenshots),
// SHOTS_ONLY=a,b (screen names below), SHOTS_SIZES=1512x945,1920x1080 (default 1440x900,1280x800,1024x900,390x844).
import assert from "node:assert/strict";
import { chromium } from "playwright-core";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const out = process.env.SHOTS_OUT ? path.resolve(process.env.SHOTS_OUT) : path.resolve(here, "../screenshots");
fs.mkdirSync(out, { recursive: true });
const PORT = Number(process.env.MOCK_PORT ?? 3180);

function chromePath() {
  if (process.env.CHROME_PATH) return process.env.CHROME_PATH;
  const base = path.join(os.homedir(), "Library/Caches/ms-playwright");
  const dirs = fs.existsSync(base) ? fs.readdirSync(base).filter((d) => d.startsWith("chromium_headless_shell-")).sort().reverse() : [];
  for (const d of dirs) {
    for (const sub of ["chrome-headless-shell-mac-arm64/chrome-headless-shell", "chrome-headless-shell-linux64/chrome-headless-shell"]) {
      const p = path.join(base, d, sub);
      if (fs.existsSync(p)) return p;
    }
  }
  return undefined; // let playwright find its own
}

const mock = spawn("node", [path.resolve(here, "../mock/server.mjs")], { env: { ...process.env, MOCK_PORT: String(PORT) }, stdio: "inherit" });
await new Promise((r) => setTimeout(r, 900));
const browser = await chromium.launch({ headless: true, executablePath: chromePath() });
// [name, path + hash, the right panel's tab]
const all = [
  ["sessions", "/#/sessions/s1", "session"], ["sessions-context", "/#/sessions/s1", "context"], ["context-window", "/#/context/s1", "session"],
  ["start", "/#/start", "session"], ["routes", "/#/routes", "session"], ["fleet", "/#/fleet", "session"], ["money", "/#/money", "session"],
  ["doctor", "/#/doctor", "session"], ["menubar", "/menubar", "session"],
];
const only = (process.env.SHOTS_ONLY ?? "").split(",").map((x) => x.trim()).filter(Boolean);
const screens = only.length ? all.filter(([n]) => only.includes(n)) : all.filter(([n]) => !["sessions-context", "context-window", "menubar"].includes(n));
const sizes = (process.env.SHOTS_SIZES ?? "1440x900,1280x800,1024x900,390x844").split(",").map((x) => x.trim().split("x").map(Number));
async function checkLayout(page, name, width, height) {
  if (name === "sessions") {
    const transcript = await page.locator(".sx-scroll").boundingBox();
    const input = await page.getByLabel("Message to the agent").boundingBox();
    if (width === 1440 && height === 900) assert.ok(transcript.height >= 450, "the conversation gets half the viewport");
    if (width <= 900) assert.ok(input.y + input.height <= height, "the composer fits alongside the session identity");
    assert.equal(await page.getByTestId("readout").count(), 0, "details open on demand");
    if (width <= 530) {
      const trace = page.getByRole("table", { name: "Steps this turn" }).last();
      assert.ok(await trace.evaluate((el) => el.scrollWidth <= el.clientWidth + 1), "step rows fit without scrolling across");
      for (const row of await trace.getByRole("row").all()) {
        assert.ok(await row.locator(":scope > :last-child").evaluate((cell) => cell.scrollWidth <= cell.clientWidth + 1), "step results fit");
      }
    }
  }
  if (name === "start") {
    const launch = await page.getByRole("button", { name: /Start session/ }).boundingBox();
    assert.ok(launch.y + launch.height <= height, "launch is visible with the selected options");
    const trigger = page.getByRole("button", { name: "Choose route" });
    await trigger.click();
    const options = page.getByRole("radiogroup", { name: "Route" });
    const current = options.getByRole("radio", { checked: true });
    const before = await current.innerText();
    await current.press("ArrowDown");
    assert.notEqual(await current.innerText(), before);
    assert.equal(await options.locator('[role=radio][tabindex="0"]').count(), 1);
    assert.ok(await page.locator(".picker-content").evaluate((e) => e.scrollWidth <= e.clientWidth + 1), "route prices fit");
    await page.keyboard.press("Escape");
    assert.ok(await trigger.evaluate((e) => e === document.activeElement), "the picker returns focus");
  }
  if (name === "routes" && width <= 900) {
    const selected = await page.getByLabel("Selected route").boundingBox();
    const catalogue = await page.getByLabel("Patch bay").boundingBox();
    assert.ok(selected.y < catalogue.y, "the selected route precedes the catalogue");
  }
}

let bad = 0;
try {
  for (const [w, h] of sizes) {
    for (const theme of ["light", "dark"]) {
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, deviceScaleFactor: 2, colorScheme: theme });
      await ctx.addInitScript((t) => localStorage.setItem("muster-theme", t), theme);
      const page = await ctx.newPage();
      const errors = [];
      page.on("pageerror", (e) => errors.push(String(e)));
      page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
      for (const [name, hash, panelTab] of screens) {
        await page.goto(`http://127.0.0.1:${PORT}/`, { waitUntil: "domcontentloaded" });
        await page.evaluate((t) => { localStorage.setItem("muster-right-tab", t); }, panelTab);
        await page.goto(`http://127.0.0.1:${PORT}${hash}`, { waitUntil: "networkidle" });
        // a hash route is a same-document navigation (no response); the reload is a real load of the page
        const resp = await page.reload({ waitUntil: "networkidle" });
        if (!resp || !resp.ok()) { bad++; console.log(`PAGE FAILED ${name} ${w}x${h} ${theme}: HTTP ${resp?.status() ?? "no response"}`); continue; }
        if (name === "sessions-context") await page.locator(".sx-tape-in").click();
        await page.waitForTimeout(700);
        const over = await page.evaluate(() => ({ x: document.documentElement.scrollWidth - window.innerWidth, y: document.documentElement.scrollHeight - window.innerHeight, body: document.body.scrollWidth - window.innerWidth }));
        if (over.x > 0 || over.body > 0) { bad++; console.log(`HORIZONTAL OVERFLOW ${name} ${w}x${h} ${theme}`, over); }
        await page.screenshot({ path: path.join(out, `${name}-${theme}-${w}x${h}.png`) });
        await checkLayout(page, name, w, h);
      }
      assert.deepEqual([...new Set(errors)], [], `browser errors at ${w}×${h} in ${theme}`);
      await ctx.close();
    }
  }
} finally {
  await browser.close();
  mock.kill();
}
console.log(bad ? `${bad} screens overflow or failed to load` : "no horizontal overflow on any screen");
process.exit(bad ? 1 : 0);
