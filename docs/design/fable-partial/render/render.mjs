// Headless render of the mockup pages to PNG (cached Playwright Chromium headless shell; no window).
import { chromium } from 'playwright-core';
import { readdirSync, existsSync } from 'node:fs';
import { homedir } from 'node:os';
import { join, resolve, basename } from 'node:path';

const cache = join(homedir(), 'Library/Caches/ms-playwright');
const shells = readdirSync(cache).filter(d => d.startsWith('chromium_headless_shell-')).sort((a, b) => Number(b.split('-')[1]) - Number(a.split('-')[1]));
let exe = null;
for (const d of shells) {
  const p = join(cache, d, 'chrome-headless-shell-mac-arm64', 'chrome-headless-shell');
  if (existsSync(p)) { exe = p; break; }
}
if (!exe) throw new Error('no cached chrome-headless-shell');
const [dir, ...names] = process.argv.slice(2);
const browser = await chromium.launch({ executablePath: exe, headless: true });
const ctx = await browser.newContext({ deviceScaleFactor: 2, viewport: { width: 1200, height: 900 } });
const page = await ctx.newPage();
for (const n of names) {
  const file = resolve(dir, n);
  await page.goto('file://' + file);
  await page.evaluate(() => document.fonts.ready);
  const el = await page.$('body');
  const box = await el.boundingBox();
  await page.setViewportSize({ width: Math.ceil(box.width), height: Math.ceil(box.height) });
  const out = file.replace(/\.html$/, '.png');
  await page.screenshot({ path: out, fullPage: true });
  const fonts = await page.evaluate(() => [...document.fonts].filter(f => f.status === 'loaded').map(f => f.family + ' ' + f.weight + ' ' + f.style));
  console.log(basename(out), Math.ceil(box.width) + 'x' + Math.ceil(box.height), 'fonts:', fonts.length ? fonts.join(', ') : '(system)');
}
await browser.close();
