// Read-only tour: the REAL `aura web` on this machine's real data, every screen, light and dark.
// Starts no session. Screenshots go to $TOUR_OUT.
// Usage: node web/e2e/tour.mjs   (TOUR_OUT=<dir> to pick where, TOUR_CWD=<folder> for the start folder)
import fs from "node:fs";
import path from "node:path";
import { launch, startAura, stopAura, shots } from "./lib.mjs";
const out = process.env.TOUR_OUT || path.join(shots, "tour");
fs.mkdirSync(out, { recursive: true });
const aura = await startAura({ cwd: process.env.TOUR_CWD || process.cwd() });
const { browser, page, errors } = await launch();
try {
  await page.goto(aura.url, { waitUntil: "networkidle" });
  for (const theme of ["light", "dark"]) {
    await page.evaluate((t) => localStorage.setItem("aura-theme", t), theme);
    for (const s of ["sessions", "start", "routes", "fleet", "money", "doctor"]) {
      await page.goto(aura.url.replace(/\/\?t=.*/, `/#/${s}`), { waitUntil: "networkidle" });
      await page.reload({ waitUntil: "networkidle" });
      await page.waitForTimeout(700);
      await page.screenshot({ path: path.join(out, `${s}-${theme}.png`) });
      await page.screenshot({ path: path.join(out, `${s}-${theme}-full.png`), fullPage: true });
    }
  }
  // the menu bar popover at its real size (380 x 520), light and dark
  const pop = await (await browser.newContext({ viewport: { width: 380, height: 520 }, deviceScaleFactor: 2 })).newPage();
  const popOrigin = new URL(aura.url).origin;
  await pop.goto(aura.url.replace(/\/\?t=/, "/menubar?t="), { waitUntil: "networkidle" });
  for (const theme of ["light", "dark"]) {
    await pop.evaluate((t) => localStorage.setItem("aura-theme", t), theme);
    await pop.goto(`${popOrigin}/menubar`, { waitUntil: "networkidle" });
    await pop.waitForTimeout(700);
    await pop.screenshot({ path: path.join(out, `menubar-${theme}.png`) });
  }
  console.log("errors:", JSON.stringify(errors));
} finally { await browser.close(); stopAura(aura.child); }
