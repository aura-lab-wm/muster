// Headless tour of the REAL `muster web` with REAL sessions: phone and desktop widths, light and dark.
// Opens 3 live sessions (one left waiting on a permission) plus one ended session in a throwaway git
// repo, captures every screen + palette + diff dialog + ended session, then closes each session by its
// exact id. Prints muster money before/after. Plan-covered routes only (default claude haiku-5.5).
// Env: TOUR_OUT (dir), TOUR_WIDTHS ("390x844,1440x900"), TOUR_ROUTE (route id), TOUR_REPO (throwaway repo dir).
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { launch, startMuster, stopMuster, shots, api, until, git, root } from "./lib.mjs";

const out = process.env.TOUR_OUT || path.join(shots, "live-tour");
const widths = (process.env.TOUR_WIDTHS || "390x844,1440x900").split(",").map((w) => w.split("x").map(Number));
const route = process.env.TOUR_ROUTE || "haiku-5.5";
const repo = process.env.TOUR_REPO || fs.mkdtempSync(path.join(os.tmpdir(), "muster-live-repo-"));
fs.mkdirSync(out, { recursive: true });
fs.mkdirSync(repo, { recursive: true });
if (!fs.existsSync(path.join(repo, ".git"))) {
  git(repo, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(repo, "README.md"), "throwaway\n");
  git(repo, "add", "-A");
  git(repo, "commit", "-q", "-m", "init");
}
const bin = process.env.MUSTER_BIN || path.join(root, "target/debug/muster");
const money = () => { try { const j = JSON.parse(execFileSync(bin, ["money", "--json"], { encoding: "utf8" })); return j.charged ?? j; } catch (e) { return String(e); } };
console.log("money before:", JSON.stringify(money()));

const muster = await startMuster({ cwd: repo });
const ids = [];
const { browser, ctx, page, errors } = await launch({ width: 1440, height: 900 });
const post = (p, b) => page.evaluate(([p, b]) => fetch(`/api/v1${p}`, { method: "POST", headers: { "X-Muster": "1", "content-type": "application/json" }, body: JSON.stringify(b ?? {}) }).then((r) => r.json()), [p, b]);
const st = async (id) => (await api(page, `/sessions/${id}`)).status;
try {
  await page.goto(muster.url, { waitUntil: "networkidle" });
  const agents = await api(page, "/agents");
  const build = (agents.agents ?? agents).find((x) => x.name === "claude")?.builds?.[0]?.name;
  if (!build) throw new Error("claude has no build here");
  // The waiting session may run on another plan agent (TOUR_ASK_AGENT/TOUR_ASK_ROUTE): Claude with a
  // bypass default in the operator's own settings never asks.
  const pick = (agent, r) => ({ agent, build: (agents.agents ?? agents).find((x) => x.name === agent)?.builds?.[0]?.name, route: r });
  const askWith = process.env.TOUR_ASK_AGENT ? pick(process.env.TOUR_ASK_AGENT, process.env.TOUR_ASK_ROUTE) : { agent: "claude", build, route };
  const mk = async (permission, prompt, other) => {
    const { id } = await post("/sessions", { ...(permission === "ask" || other ? askWith : { agent: "claude", build, route }), cwd: repo, permission });
    ids.push(id);
    await post(`/sessions/${id}/prompt`, { text: prompt });
    return id;
  };
  // ended session first
  const ended = await mk("bypass", "Create ended.txt containing one line, then stop.");
  await until(async () => (await st(ended)) === "idle", "ended session turn", 180000);
  await post(`/sessions/${ended}/close`);
  await until(async () => ["done", "exited"].includes(await st(ended)), "ended");
  const a = await mk("bypass", "Create notes.txt containing one line, then stop.");
  const b = await mk("bypass", "Create todo.txt containing two short lines, then stop.", true); // on the second plan agent when given: it writes files, so Changes has a diff
  const c = await mk("ask", "Run the shell command `ln -s README.md wait-link && ls -l wait-link` and show me the output.");
  await until(async () => (await st(a)) === "idle" && (await st(b)) === "idle", "bypass turns", 180000);
  await until(async () => (await api(page, `/sessions/${b}/changes`)).turns?.length > 0, "the changes snapshot", 60000).catch(() => console.log("no changes snapshot for b"));
  await until(async () => (await api(page, `/sessions/${c}`)).pending_permissions?.length > 0 || (await page.evaluate((c) => fetch(`/api/v1/sessions/${c}/events`).then((r) => r.json()), c)).events.some((e) => e.type === "permission_request"), "permission", 120000).catch(async (e) => { const ev = await page.evaluate((c) => fetch(`/api/v1/sessions/${c}/events`).then((r) => r.json()), c); console.log("c events:", ev.events.map((x) => x.type).join(" ")); throw e; });
  console.log("sessions", JSON.stringify({ ended, a, b, c }), "statuses", await st(a), await st(b), await st(c));
  const base = muster.url.replace(/\/\?t=.*/, "/");
  for (const [w, h] of widths) {
    await page.setViewportSize({ width: w, height: h });
    for (const theme of ["light", "dark"]) {
      await page.evaluate((t) => localStorage.setItem("muster-theme", t), theme);
      const tag = `${w}x${h}-${theme}`;
      const go = async (hash) => { await page.goto(`${base}#/${hash}`, { waitUntil: "networkidle" }); await page.reload({ waitUntil: "networkidle" }); await page.waitForTimeout(700); };
      const snap = async (name) => {
        await page.screenshot({ path: path.join(out, `${name}-${tag}.png`) });
        const ov = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        if (ov > 0) console.log(`HSCROLL ${name}-${tag}: +${ov}px`);
      };
      for (const s of ["sessions", "start", "routes", "fleet", "money", "doctor"]) { await go(s); await snap(s); }
      await go(`sessions/${c}`); await snap("session-needs-you");
      await go(`sessions/${b}`); await snap("session-live");
      const diff = page.getByRole("button", { name: "Open diff" });
      if (await diff.count()) { await diff.first().click(); await page.getByRole("dialog", { name: /Changes/ }).waitFor(); await page.waitForTimeout(400); await snap("diff"); await page.keyboard.press("Escape"); }
      else console.log("no Open diff button at", tag);
      await go(`sessions/${ended}`); await snap("session-ended");
      await page.keyboard.press("Control+k");
      await page.getByRole("dialog", { name: "Command palette" }).waitFor().catch(() => console.log("no palette at", tag));
      await page.waitForTimeout(300); await snap("palette"); await page.keyboard.press("Escape");
    }
  }
  console.log("errors:", JSON.stringify(errors));
} finally {
  for (const id of ids) { try { await post(`/sessions/${id}/close`); } catch { /* gone */ } }
  await new Promise((r) => setTimeout(r, 1500));
  await browser.close();
  stopMuster(muster.child);
  console.log("money after:", JSON.stringify(money()));
}
