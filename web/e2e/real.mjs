// Live, headless: the REAL `muster web --port 0` and the REAL claude on route haiku-5.5, prompted through
// the UI composer. Screenshots the Sessions screen with the real turn. Records under the real ~/.muster.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { chooseLaunch, launch, startMuster, stopMuster, shot, api, until } from "./lib.mjs";

const work = fs.mkdtempSync(path.join(os.tmpdir(), "muster-real-"));
const muster = await startMuster({ cwd: work });
let current = muster;
console.log("muster web pid", muster.pid);
const { browser, page, errors } = await launch();
try {
  await page.goto(muster.url, { waitUntil: "networkidle" });
  await page.getByRole("button", { name: /New session/ }).first().click();

  await chooseLaunch(page, "Agent", /^Claude/);
  await chooseLaunch(page, "Route", /Haiku 5\.5/);
  await shot(page, "real-1-start.png");
  await page.getByRole("button", { name: "Working folder" }).click();
  await page.locator("#cwd").fill(fs.realpathSync(work)); // the offered folder is the last session's or home
  await page.locator("#cwd").press("Escape");
  await page.getByRole("button", { name: /Start session/ }).click();
  await page.waitForURL(/#\/sessions\/[0-9a-f-]{36}/);
  const sid = page.url().split("/").pop();
  await page.getByLabel("Message to the agent").fill("Reply with exactly: pong");
  await page.getByRole("button", { name: /^Send/ }).click();
  await until(async () => { const s = await api(page, `/sessions/${sid}`); return s.status === "idle" && s.turns.length === 1; }, "the real turn", 120000);
  const transcript = page.getByRole("region", { name: "Transcript" });
  await transcript.getByText("pong").first().waitFor();
  await page.waitForTimeout(800);
  await shot(page, "real-2-sessions.png");
  const d = await api(page, `/sessions/${sid}`);
  const ev = await api(page, `/sessions/${sid}/events`);
  console.log("event types:", [...new Set(ev.events.map((e) => e.type))].join(" "));
  console.log("model_reported:", d.model_reported, "| route:", d.route, "| billing:", d.billing);
  console.log("cost:", JSON.stringify(d.cost), "| context:", JSON.stringify(d.context));
  console.log("agent text:", JSON.stringify(ev.events.filter((e) => e.type === "chunk" && e.role === "agent").map((e) => e.text).join("")));
  assert.equal(d.billing, "plan");
  assert.equal(d.cost.charged_usd, 0);
  assert.ok(d.cost.est_usd > 0);
  assert.deepEqual(errors, []);
  await api(page, `/sessions/${sid}`);
  await page.evaluate((sid) => fetch(`/api/v1/sessions/${sid}/close`, { method: "POST", headers: { "X-Muster": "1" } }), sid);
  // restart on the same home: the session reads from its stored transcript, light and dark
  await until(async () => ["done", "exited"].includes((await api(page, `/sessions/${sid}`)).status), "the session to end");
  const exited = new Promise((r) => muster.child.once("exit", r));
  stopMuster(muster.child);
  await exited;
  current = await startMuster({ cwd: work });
  const out = process.env.REAL_OUT || path.join(os.tmpdir(), "muster-real-out");
  fs.mkdirSync(out, { recursive: true });
  for (const theme of ["light", "dark"]) {
    await page.goto(current.url, { waitUntil: "networkidle" });
    await page.evaluate((t) => localStorage.setItem("muster-theme", t), theme);
    await page.goto(`${current.url.replace(/\/\?t=.*/, "/")}#/sessions/${sid}`, { waitUntil: "networkidle" });
    await page.reload({ waitUntil: "networkidle" });
    const t = page.getByRole("region", { name: "Transcript" });
    await t.getByText("pong").first().waitFor();
    await page.getByText("This session has ended.").waitFor();
    assert.ok(!(await t.innerText()).includes("Loading…"));
    await page.waitForTimeout(500);
    await page.screenshot({ path: path.join(out, `session-after-restart-${theme}.png`) });
  }
  const stored = await api(page, `/sessions/${sid}/events`);
  assert.equal(stored.live, false);
  assert.ok(stored.events.some((e) => e.type === "chunk"));
  console.log("SHOW:\n" + execFileSync(path.join(process.cwd(), "target/debug/muster"), ["sessions", "show", sid], { encoding: "utf8" }));
  console.log("screenshots in", out);
  console.log("REAL RUN PASS");
} catch (e) {
  await shot(page, "real-failure.png").catch(() => undefined);
  console.error("REAL RUN FAIL:", e);
  process.exitCode = 1;
} finally {
  await browser.close();
  stopMuster(current.child);
}
