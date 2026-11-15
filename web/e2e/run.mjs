// End to end, headless: the REAL `aura web --port 0` with a fake ACP agent (tests/fixtures/agent_acp.py,
// mode permedit) handed to the server per child. Start screen -> session -> "You" line and streaming ->
// permission in Needs you -> Allow once -> turn end -> Changes -> Undo turn -> file restored on disk.
// Usage: cargo build -p aura && (cd web && npm ci && npm run build) && cargo build -p aura && node web/e2e/run.mjs
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { launch, startAura, stopAura, shot, api, until, git, root, PY } from "./lib.mjs";

const repo = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-repo-"));
const home = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-home-"));
git(repo, "init", "-q", "-b", "main");
fs.writeFileSync(path.join(repo, "a.txt"), "one\n");
git(repo, "add", "-A");
git(repo, "commit", "-q", "-m", "init");

const fixture = path.join(root, "tests/fixtures/agent_acp.py");
const aura = await startAura({
  cwd: repo,
  stub: ["grok"], // a runner with no agent installed still gets an enabled Grok card
  env: { AURA_HOME: home },
  args: ["--test-argv", `grok=${JSON.stringify([PY, fixture, "permedit"])}`],
});
console.log("aura web pid", aura.pid, "->", aura.url.replace(/t=.*/, "t=<token>"));
const { browser, page, errors } = await launch();
const step = (s) => console.log("step:", s);
try {
  step("open the printed URL");
  await page.goto(aura.url, { waitUntil: "networkidle" });
  assert.equal(new URL(page.url()).search, "", "the token is gone from the address bar");
  await page.getByRole("button", { name: /New session/ }).first().click();
  await page.getByRole("radiogroup", { name: "Agent" }).waitFor();

  step("Start screen: pick agent, build, route, ask first");
  await page.getByRole("radio", { name: /^Grok/ }).click();
  await page.getByRole("radiogroup", { name: "Build" }).getByRole("radio", { name: /default/ }).click();
  await page.getByRole("radio", { name: "Ask first" }).click();
  await page.getByRole("button", { name: /grok-4\.7/ }).first().click();
  // Windows: the server shows the canonical `\\?\C:\...` long path; compare without the prefix
  assert.equal((await page.locator("#cwd").inputValue()).replace(/^\\\\\?\\/, ""), fs.realpathSync.native(repo));
  await shot(page, "01-start.png");
  await page.getByRole("button", { name: /Start session/ }).click();

  step("Sessions: send a prompt, see the You line and streaming text");
  await page.waitForURL(/#\/sessions\/[0-9a-f-]{36}/);
  const sid = page.url().split("/").pop();
  await page.getByLabel("Message to the agent").fill("edit the file");
  await page.getByRole("button", { name: /^Send/ }).click();
  const transcript = page.getByRole("region", { name: "Transcript" });
  await transcript.getByText("edit the file").waitFor();
  await transcript.getByText("You", { exact: true }).waitFor();
  await transcript.getByText(/po/).first().waitFor();
  await shot(page, "02-you-and-streaming.png");

  step("Needs you: permission, Allow once");
  const perm = page.locator("[data-perm]").first();
  await perm.waitFor();
  assert.match(await perm.innerText(), /rm build/);
  await shot(page, "03-needs-you.png");
  await perm.getByRole("button", { name: /Allow once/ }).click();

  step("turn end");
  await until(async () => (await api(page, `/sessions/${sid}`)).status === "idle" && (await api(page, `/sessions/${sid}`)).turns.length === 1, "idle after turn 1");
  await transcript.getByText("chose:ok-once").waitFor();
  const ev = await api(page, `/sessions/${sid}/events`);
  const types = [...new Set(ev.events.map((e) => e.type))];
  console.log("event types:", types.join(" "));
  for (const t of ["user_prompt", "session_started", "chunk", "permission_request", "permission_decided", "usage", "turn_end"]) assert.ok(types.includes(t), `event ${t}`);
  assert.equal(ev.events.find((e) => e.type === "permission_decided").by, "user");
  assert.equal(fs.readFileSync(path.join(repo, "a.txt"), "utf8"), "agent edit\n");
  await shot(page, "04-turn-end.png");

  step("reload the page mid-session: the replay renders and keeps rendering");
  await page.reload({ waitUntil: "networkidle" });
  const t2 = page.getByRole("region", { name: "Transcript" });
  await t2.getByText("edit the file").waitFor();
  await t2.getByText("You", { exact: true }).waitFor();
  await t2.getByText("chose:ok-once").waitFor();
  await shot(page, "04b-after-reload.png");

  step("Changes tab, Undo turn");
  await page.getByRole("tab", { name: /Changes/ }).click();
  await until(async () => (await api(page, `/sessions/${sid}/changes`)).turns.length === 1, "the end-of-turn snapshot");
  await shot(page, "05-changes.png");
  await page.getByRole("button", { name: /Undo turn 01/ }).click();
  await until(() => fs.readFileSync(path.join(repo, "a.txt"), "utf8") === "one\n", "a.txt restored");
  assert.equal(fs.existsSync(path.join(repo, "new.txt")), false, "new.txt removed");
  await page.waitForTimeout(400);
  await shot(page, "06-undone.png");

  assert.deepEqual(errors, [], "no console errors");
  console.log("E2E PASS: a.txt restored to 'one', new.txt removed, no console errors");
} catch (e) {
  await shot(page, "failure.png").catch(() => undefined);
  console.error("E2E FAIL:", e);
  process.exitCode = 1;
} finally {
  await browser.close();
  stopAura(aura.child);
}
