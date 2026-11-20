// Shared helpers for the headless end-to-end runs: start the REAL `aura web --port 0`, drive the UI
// with playwright-core on the cached headless Chromium. Nothing visible is ever launched.
import { chromium } from "playwright-core";
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const here = path.dirname(fileURLToPath(import.meta.url));
export const root = path.resolve(here, "../..");
export const shots = process.env.E2E_SHOTS_OUT || path.join(here, "screenshots");
fs.mkdirSync(shots, { recursive: true });

/** The Python the fake agents run under: `python3` on macOS/Linux, `python` on Windows runners. */
export const PY = process.env.AURA_E2E_PYTHON || (process.platform === "win32" ? "python" : "python3");

/**
 * The headless browser: env CHROME_PATH, else the newest headless shell cached on this Mac. When
 * neither exists (CI after `npx playwright-core install chromium-headless-shell`, Linux, Windows)
 * it returns undefined and playwright-core resolves its own installed headless shell.
 */
export function chromePath() {
  if (process.env.CHROME_PATH) return process.env.CHROME_PATH;
  const base = process.env.PLAYWRIGHT_BROWSERS_PATH || path.join(os.homedir(), "Library/Caches/ms-playwright");
  const dirs = fs.existsSync(base) ? fs.readdirSync(base).filter((d) => d.startsWith("chromium_headless_shell-")).sort().reverse() : [];
  for (const d of dirs) {
    for (const sub of ["chrome-headless-shell-mac-arm64/chrome-headless-shell", "chrome-headless-shell-linux64/chrome-headless-shell"]) {
      const p = path.join(base, d, sub);
      if (fs.existsSync(p)) return p;
    }
  }
  return undefined;
}

export function git(dir, ...args) {
  return execFileSync("git", ["-C", dir, "-c", "user.name=t", "-c", "user.email=t@t", ...args], { encoding: "utf8" });
}

/**
 * A folder with do-nothing executables named like the given agents, for a runner (CI) that has none
 * installed: the start screen enables only installed agents, and the fake agent is handed to the
 * server by --test-argv. The stub answers `--version` and exits.
 */
export function stubAgents(names) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-bin-"));
  for (const n of names) {
    if (process.platform === "win32") fs.writeFileSync(path.join(dir, `${n}.cmd`), `@echo ${n} 1.0.0\r\n`);
    else fs.writeFileSync(path.join(dir, n), `#!/bin/sh\necho "${n} 1.0.0"\n`, { mode: 0o755 });
  }
  return dir;
}

/** Start `aura web --port 0`; resolves with the printed link and the child (kill it by its pid). */
export async function startAura({ cwd, env = {}, args = [], stub = [] }) {
  if (stub.length) env = { ...env, PATH: `${stubAgents(stub)}${path.delimiter}${process.env.PATH}` };
  const bin = process.env.AURA_BIN || path.join(root, process.platform === "win32" ? "target/debug/aura.exe" : "target/debug/aura");
  // a run never reads the real Codex account (no app-server is started) unless the caller says so
  const child = spawn(bin, ["web", "--port", "0", "--cwd", cwd, ...args], {
    env: { ...process.env, AURA_CODEX_RATE_LIMITS: "off", ...env }, stdio: ["ignore", "pipe", "pipe"],
  });
  let err = "";
  child.stderr.on("data", (d) => (err += d));
  const url = await new Promise((resolve, reject) => {
    let buf = "";
    child.stdout.on("data", (d) => {
      buf += d;
      const m = buf.match(/^(http:\/\/127\.0\.0\.1:\d+\/\?t=[0-9a-f]{64})\n/);
      if (m) resolve(m[1]);
    });
    child.on("exit", (c) => reject(new Error(`aura exited ${c}: ${err}`)));
    setTimeout(() => reject(new Error("no link in 20 s")), 20000);
  });
  return { url, child, pid: child.pid, cwd };
}

export async function launch(viewport = { width: 1440, height: 900 }) {
  const browser = await chromium.launch({ headless: true, executablePath: chromePath() });
  const ctx = await browser.newContext({ viewport, deviceScaleFactor: 2 });
  const page = await ctx.newPage();
  const errors = [];
  page.on("pageerror", (e) => errors.push(String(e)));
  page.on("console", (m) => m.type() === "error" && !/favicon/.test(m.text()) && errors.push(m.text()));
  return { browser, ctx, page, errors };
}

export const shot = (page, name) => page.screenshot({ path: path.join(shots, name) });
export const api = (page, p) => page.evaluate((p) => fetch(`/api/v1${p}`).then((r) => r.json()), p);

export async function until(fn, what, ms = 60000) {
  const t0 = Date.now();
  for (;;) {
    const v = await fn();
    if (v) return v;
    if (Date.now() - t0 > ms) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 150));
  }
}

/**
 * End a session through the API and wait until it reports ended, so its end is on record before
 * the server stops. On Windows `stopAura` is a forced kill (no signal reaches the process), which
 * leaves no closing row for a session that is still open.
 */
export async function closeSession(page, sid) {
  await page.evaluate((sid) => fetch(`/api/v1/sessions/${sid}/close`, { method: "POST", headers: { "X-Aura": "1" } }), sid);
  await until(async () => ["done", "exited"].includes((await api(page, `/sessions/${sid}`)).status), "the session to end");
}

export function stopAura(child) {
  // by the exact pid of the child we started
  try { process.kill(child.pid, "SIGTERM"); } catch { /* gone */ }
}

export async function chooseLaunch(page, field, option) {
  await page.getByRole("button", { name: `Choose ${field.toLowerCase()}`, exact: true }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("radiogroup", { name: field, exact: true }).getByRole("radio", { name: option }).first().click();
  await dialog.getByRole("button", { name: "Done", exact: true }).click();
}

/** Open the session's inspector (the Details button); `tab` ("Context", "Details" or "Changes") picks its tab. */
export async function showSessionDetails(page, tab) {
  const toggle = page.getByRole("button", { name: "Session details", exact: true });
  if (await toggle.getAttribute("aria-pressed") === "false") await toggle.click();
  if (tab) await page.locator("[data-testid=readout] [role=tab]").filter({ hasText: tab }).first().click();
}
