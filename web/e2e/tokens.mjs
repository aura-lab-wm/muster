// Live token counts while the model writes, measured headless: the REAL `muster web --port 0`, a session started from
// the UI, one prompt, and the DOM sampled every 100 ms in the page (the stats rail's Out and Speed cells, the
// composer's working line). Prints the samples' summary and writes them as JSON.
//
//   node web/e2e/tokens.mjs                     the slow fake Claude (web/e2e/tokens-agent.py), asserts the count
//   MUSTER_BIN=/path/to/old/muster CHECK=0 node ...  the same instrument on another build (no assertions)
//   REAL=1 AGENT=Claude ROUTE="Haiku 5\.5" PROMPT="..." MUSTER_HOME=<copy> node ...   a real agent on a plan route
//
// Env: OUT (folder for samples + screenshots), THEME (light|dark), CHECK (default 1 for the fake agent).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { chooseLaunch, showSessionDetails, launch, startMuster, stopMuster, closeSession, api, until, here, PY } from "./lib.mjs";

const real = process.env.REAL === "1";
const check = (process.env.CHECK ?? (real ? "0" : "1")) === "1";
const out = process.env.OUT || fs.mkdtempSync(path.join(os.tmpdir(), "muster-tokens-"));
const theme = process.env.THEME || "light";
const label = process.env.LABEL || (real ? "real" : "fake");
fs.mkdirSync(out, { recursive: true });
const work = fs.mkdtempSync(path.join(process.env.WORK_DIR || os.tmpdir(), "muster-tokens-work-"));

const agent = process.env.AGENT || "Claude";
const route = new RegExp(process.env.ROUTE || "Haiku 5\\.5");
const prompt = process.env.PROMPT || "count from 1 to 60";
const home = process.env.MUSTER_HOME || fs.mkdtempSync(path.join(os.tmpdir(), "muster-tokens-home-"));
const startArgs = real
  ? { cwd: work, env: { MUSTER_HOME: home } }
  : { cwd: work, stub: ["claude"], env: { MUSTER_HOME: home }, args: ["--test-argv", `claude=${JSON.stringify([PY, path.join(here, "tokens-agent.py"), "claude-haiku-5-5", process.env.FAKE_MODE || ""])}`] };

const muster = await startMuster(startArgs);
const { browser, page, errors } = await launch({ width: 1512, height: 945 });
let sid = null;
try {
  await page.goto(muster.url, { waitUntil: "networkidle" });
  await page.evaluate((t) => localStorage.setItem("muster-theme", t), theme);
  await page.reload({ waitUntil: "networkidle" });
  await page.getByRole("button", { name: /New session/ }).first().click();

  await chooseLaunch(page, "Agent", new RegExp(`^${agent}`));
  await chooseLaunch(page, "Route", route);
  await page.getByRole("button", { name: "Working folder" }).click();
  await page.locator("#cwd").fill(fs.realpathSync.native(work));
  await page.locator("#cwd").press("Escape");
  await page.getByRole("button", { name: /Start session/ }).click();
  await page.waitForURL(/#\/sessions\/[0-9a-f-]{36}/);
  sid = page.url().split("/").pop();
  await showSessionDetails(page);
  console.log("session", sid);

  // the sampler runs in the page: every 100 ms, the cells a person reads
  await page.evaluate(() => {
    const w = window;
    w.__samples = [];
    const t0 = performance.now();
    const txt = (sel) => document.querySelector(sel)?.textContent?.trim() ?? null;
    w.__sampler = setInterval(() => {
      w.__samples.push({
        ms: Math.round(performance.now() - t0),
        out: txt(".sx-readout .sx-cells > div:nth-child(2) .v"),
        think: txt(".sx-readout .sx-cells > div:nth-child(3) .v"),
        rate: txt(".sx-readout .sx-spark b"),
        line: txt(".sx-work"),
        state: document.querySelector(".sx-work")?.getAttribute("data-state") ?? null,
        text: document.querySelector('[aria-label="Transcript"]')?.textContent?.length ?? null,
      });
    }, 100);
  });
  await page.getByLabel("Message to the agent").fill(prompt);
  await page.getByRole("button", { name: /^Send/ }).click();
  const tSend = Date.now();
  let shotMid = false;
  await until(async () => {
    if (!shotMid && Date.now() - tSend > (real ? 2500 : 3500)) {
      shotMid = true;
      await page.screenshot({ path: path.join(out, `${label}-streaming-${theme}.png`) });
    }
    const s = await api(page, `/sessions/${sid}`);
    return s.status === "idle" && s.turns.length >= 1;
  }, "the turn to end", 180000);
  await page.waitForTimeout(1200);
  await page.screenshot({ path: path.join(out, `${label}-after-${theme}.png`) });
  const samples = await page.evaluate(() => { clearInterval(window.__sampler); return window.__samples; });
  const ev = (await api(page, `/sessions/${sid}/events`)).events;
  const usages = ev.filter((e) => e.type === "usage" && e.output != null).map((e) => ({ t: e.t, output: e.output, thought: e.thought, cost: e.cost_usd }));
  const firstChunk = ev.find((e) => e.type === "chunk" || e.type === "tool_input");
  const toolInputs = ev.filter((e) => e.type === "tool_input").length;
  // the distinct readings of Out while the turn ran, in order
  const seq = (k) => samples.map((s) => s[k]).filter((v, i, a) => v != null && v !== a[i - 1]);
  const summary = {
    label, theme, sid, binary: process.env.MUSTER_BIN || "target/debug/muster", samples: samples.length,
    out_readings: seq("out"), rate_readings: seq("rate"), think_readings: seq("think"),
    line_states: seq("state"), last_line: samples[samples.length - 1]?.line ?? null,
    agent_usage_reports: usages, first_output_event_t: firstChunk?.t ?? null, tool_input_events: toolInputs,
    turn_end_t: ev.find((e) => e.type === "turn_end")?.t ?? null,
  };
  fs.writeFileSync(path.join(out, `${label}-samples-${theme}.json`), JSON.stringify({ summary, samples }, null, 1));
  console.log(JSON.stringify(summary, null, 1));
  if (check) {
    const before = samples.filter((s) => s.out && s.out.startsWith("≈"));
    assert.ok(new Set(before.map((s) => s.out)).size >= 5, `the count rises while the model writes: ${JSON.stringify(seq("out"))}`);
    const last = samples[samples.length - 1];
    const total = usages[usages.length - 1].output;
    assert.equal(last.out, String(total), "it ends at the agent's own number, not marked");
    assert.ok(seq("rate").some((r) => /^≈\d+ tok\/s$/.test(r)), "a speed while it streams");
    assert.ok(seq("state").includes("writing") && seq("state").includes("tool_input") && seq("state").at(-1) === "done", JSON.stringify(seq("state")));
    assert.deepEqual(errors, []);
    console.log("TOKENS PASS");
  }
} catch (e) {
  await page.screenshot({ path: path.join(out, `${label}-failure-${theme}.png`) }).catch(() => undefined);
  console.error("TOKENS FAIL:", e);
  process.exitCode = 1;
} finally {
  if (sid) await closeSession(page, sid).catch(() => undefined);
  await browser.close();
  stopMuster(muster.child);
  console.log("out:", out, "| work:", work, "| home:", home);
}
