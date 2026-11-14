// Headless screenshots of every screen, light and dark, at 1440x900 and 1280x800, against the mock server.
// Usage: node scripts/screenshots.mjs   (builds are served from web/dist by the mock on :3180)
import { chromium } from "playwright-core";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const out = path.resolve(here, "../screenshots");
fs.mkdirSync(out, { recursive: true });
const PORT = 3180;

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
const screens = [
  ["sessions", "#/sessions/s1"], ["start", "#/start"], ["routes", "#/routes"], ["fleet", "#/fleet"], ["money", "#/money"], ["doctor", "#/doctor"],
];
let bad = 0;
try {
  for (const [w, h] of [[1440, 900], [1280, 800]]) {
    for (const theme of ["light", "dark"]) {
      const ctx = await browser.newContext({ viewport: { width: w, height: h }, deviceScaleFactor: 2, colorScheme: theme });
      await ctx.addInitScript((t) => localStorage.setItem("aura-theme", t), theme);
      const page = await ctx.newPage();
      const errors = [];
      page.on("pageerror", (e) => errors.push(String(e)));
      page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
      for (const [name, hash] of screens) {
        await page.goto(`http://127.0.0.1:${PORT}/${hash}`, { waitUntil: "networkidle" });
        await page.reload({ waitUntil: "networkidle" });
        await page.waitForTimeout(700);
        const over = await page.evaluate(() => ({ x: document.documentElement.scrollWidth - window.innerWidth, y: document.documentElement.scrollHeight - window.innerHeight, body: document.body.scrollWidth - window.innerWidth }));
        if (over.x > 0 || over.body > 0) { bad++; console.log(`HORIZONTAL OVERFLOW ${name} ${w}x${h} ${theme}`, over); }
        await page.screenshot({ path: path.join(out, `${name}-${theme}-${w}x${h}.png`) });
      }
      if (errors.length) console.log(`console errors ${w}x${h} ${theme}:`, [...new Set(errors)].slice(0, 5));
      await ctx.close();
    }
  }
} finally {
  await browser.close();
  mock.kill();
}
console.log(bad ? `overflow on ${bad} screens` : "no horizontal overflow on any screen");
process.exit(bad ? 1 : 0);
