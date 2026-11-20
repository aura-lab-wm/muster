// End to end, headless: the REAL `aura web --port 0` with a fake ACP agent (tests/fixtures/agent_acp.py,
// mode permedit) handed to the server per child. Start screen -> session -> "You" line and streaming ->
// permission in Needs you -> Allow once -> turn end -> Changes -> Undo turn -> file restored on disk.
// Usage: cargo build -p aura && (cd web && npm ci && npm run build) && cargo build -p aura && node web/e2e/run.mjs
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { chooseLaunch, showSessionDetails, shots, launch, startAura, stopAura, closeSession, shot, api, until, git, root, PY } from "./lib.mjs";

const repo = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-repo-"));
const home = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-home-"));
const userHome = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-user-")); // no session yet: the folder to offer
git(repo, "init", "-q", "-b", "main");
fs.writeFileSync(path.join(repo, "a.txt"), "one\n");
git(repo, "add", "-A");
git(repo, "commit", "-q", "-m", "init");

const fixture = path.join(root, "tests/fixtures/agent_acp.py");
const startArgs = {
  cwd: repo,
  stub: ["grok"], // a runner with no agent installed still gets an enabled Grok card
  env: { AURA_HOME: home, HOME: userHome, USERPROFILE: userHome },
  args: ["--test-argv", `grok=${JSON.stringify([PY, fixture, "permedit", "", "grok-4.7"])}`],
};
const aura = await startAura(startArgs);
let current = aura;
console.log("aura web pid", aura.pid, "->", aura.url.replace(/t=.*/, "t=<token>"));
const { browser, page, errors } = await launch();
const step = (s) => console.log("step:", s);
try {
  step("open the printed URL");
  await page.goto(aura.url, { waitUntil: "networkidle" });
  assert.equal(new URL(page.url()).search, "", "the token is gone from the address bar");
  await page.getByRole("button", { name: /New session/ }).first().click();


  step("Start screen: pick agent, build, route, ask first");
  await chooseLaunch(page, "Agent", /^Grok/);
  await chooseLaunch(page, "Build", /default/);
  await page.getByRole("radio", { name: "Ask first" }).click();
  await chooseLaunch(page, "Route", /grok-4\.7/);
  // Windows: the server shows the canonical `\\?\C:\...` long path; compare without the prefix
  // no session has run yet, so the folder offered is the user's home, never the server's own working folder
  const offered = (await page.locator("#cwd").inputValue()).replace(/^\\\\\?\\/, "");
  assert.ok(offered === "~" || offered === userHome || offered === fs.realpathSync.native(userHome), `offered folder ${offered}`);
  await page.locator("#cwd").fill(fs.realpathSync.native(repo));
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

  step("Changes in the readout, Undo turn");
  await showSessionDetails(page, "Changes");
  await until(async () => (await api(page, `/sessions/${sid}/changes`)).turns.length === 1, "the end-of-turn snapshot");
  await shot(page, "05-changes.png");
  step("Changes dialog and the palette");
  await page.getByRole("button", { name: "Open diff" }).click();
  const dlg = page.getByRole("dialog", { name: /Changes/ });
  await dlg.getByText("Turns · snapshots").waitFor();
  await dlg.getByText("a.txt").first().waitFor();
  await dlg.getByRole("button", { name: /Copy path/ }).waitFor();
  await shot(page, "05b-diff-dialog.png");
  await page.keyboard.press("Escape");
  await dlg.waitFor({ state: "detached" });
  await page.keyboard.press("Control+k");
  const pal = page.getByRole("dialog", { name: "Command palette" });
  await pal.waitFor();
  await pal.getByRole("combobox").fill("new");
  await pal.getByRole("option", { name: /Start a new session/ }).waitFor();
  await shot(page, "05c-palette.png");
  await page.keyboard.press("Escape");
  await pal.waitFor({ state: "detached" });
  // The server can refuse a restore after a conflicting edit. Keep the message and permit a retry.
  const undoUrl = `**/sessions/${sid}/undo`;
  const message = "Worktree changed. Review the file before retrying Undo.";
  await page.route(undoUrl, (route) => route.fulfill({ status: 409, json: { error: message } }), { times: 1 });
  await page.getByRole("button", { name: /Undo turn 01/ }).click();
  await page.getByText(message, { exact: true }).waitFor();
  assert.equal(fs.readFileSync(path.join(repo, "a.txt"), "utf8"), "agent edit\n");
  const expectedConflict = errors.findIndex((error) => /409.*Conflict/.test(error));
  if (expectedConflict >= 0) errors.splice(expectedConflict, 1);
  await page.getByRole("button", { name: /Undo turn 01/ }).click();
  // Undo swaps the file in atomically: the poll must never find it missing or partial.
  await until(() => fs.readFileSync(path.join(repo, "a.txt"), "utf8") === "one\n", "a.txt restored");
  assert.equal(fs.existsSync(path.join(repo, "new.txt")), false, "new.txt removed");
  await page.waitForTimeout(400);
  await shot(page, "06-undone.png");

  step("restart aura web on the same home: the finished session still reads, and looks ended");
  await closeSession(page, sid); // its end is recorded before the (on Windows forced) stop
  // A page left on a server that stops must not fire requests at it (Windows CI caught one as ERR_CONNECTION_REFUSED):
  // once the page knows its server is gone ("reconnecting…"), coming back to the window (focus) re-reads nothing; only
  // the socket's reconnect probe (its first one 500 ms after the close) may knock.
  const deadOrigin = new URL(aura.url).origin;
  const toDead = [];
  const onDead = (r) => { if (r.url().startsWith(deadOrigin) && !r.url().includes("/ws")) toDead.push(`${r.method()} ${new URL(r.url()).pathname}`); };
  page.on("request", onDead);
  const exited = new Promise((r) => aura.child.once("exit", r));
  stopAura(aura.child);
  await exited;
  await page.getByText("reconnecting…").waitFor();
  await page.evaluate(() => { window.dispatchEvent(new Event("focus")); document.dispatchEvent(new Event("visibilitychange")); });
  await page.waitForTimeout(150);
  page.off("request", onDead);
  assert.deepEqual(toDead, [], "no request to the stopped server while it is gone");
  // Still with the server gone: connection loss is visible at every width. Checked after the no-request check above,
  // because resizing to a phone width remounts the session's panels (the inspector becomes a sheet), and a remount
  // may read its data again; that is the resize's doing, not the page knocking on a dead server.
  const vp0 = page.viewportSize();
  for (const [w, h] of [[1440, 900], [1024, 800], [390, 844]]) {
    await page.setViewportSize({ width: w, height: h });
    const bar = await page.evaluate(() => {
      const st = document.querySelector(".chrome .crumb.status");
      const r = st.getBoundingClientRect(), cs = getComputedStyle(st);
      const others = [...document.querySelectorAll(".chrome > *")].filter((e) => e !== st && getComputedStyle(e).display !== "none" && getComputedStyle(e).visibility !== "hidden" && e.getBoundingClientRect().width > 0);
      return {
        visible: cs.visibility !== "hidden" && cs.display !== "none" && r.width > 0,
        whole: st.scrollWidth <= st.clientWidth + 1,
        overlaps: others.filter((e) => { const o = e.getBoundingClientRect(); return Math.min(o.right, r.right) - Math.max(o.left, r.left) > 1 && Math.min(o.bottom, r.bottom) - Math.max(o.top, r.top) > 1; }).map((e) => e.className || e.tagName),
        inside: r.left >= 0 && r.right <= window.innerWidth,
      };
    });
    assert.ok(bar.visible && bar.whole && bar.inside, `${w}px: "reconnecting…" is shown whole in the top bar (${JSON.stringify(bar)})`);
    assert.deepEqual(bar.overlaps, [], `${w}px: the connection status overlaps no other top-bar item`);
  }
  await page.setViewportSize(vp0);
  await page.goto("about:blank"); // the socket's probes stop with the page while the server restarts
  current = await startAura(startArgs);
  await page.goto(`${current.url}#/sessions/${sid}`, { waitUntil: "networkidle" });
  const t3 = page.getByRole("region", { name: "Transcript" });
  await t3.getByText("edit the file").waitFor();
  await t3.getByText("You", { exact: true }).waitFor();
  await t3.getByText("chose:ok-once").waitFor();
  await page.getByText("This session has ended.").waitFor();
  assert.equal(await page.getByLabel("Message to the agent").count(), 0, "no composer on an ended session");
  await page.getByRole("button", { name: /^Start again on/ }).waitFor();
  const header = await page.getByTestId("ended-head").innerText();
  assert.match(header, /^ENDED (JUST NOW|\d+ MIN AGO) · 1 TURN · RAN /i, `an ended header, got: ${header.slice(0, 80)}`);
  assert.ok(!(await t3.innerText()).includes("Loading…"), "no endless Loading…");
  const stored = await api(page, `/sessions/${sid}/events`);
  assert.equal(stored.live, false, "served from the stored transcript");
  assert.ok(stored.events.some((e) => e.type === "permission_decided"), "the stored events include the permission decision");
  // The finished session's transcript still opens from the stored events.
  await page.getByText("edit the file").first().waitFor();
  await showSessionDetails(page, "Details");
  await page.locator("summary", { hasText: "Events" }).click();
  await page.getByText(/aura sessions show/).waitFor();
  await page.getByText("Last turn", { exact: true }).waitFor();
  await shot(page, "07-after-restart.png");
  await page.getByRole("button", { name: /^Start again on/ }).click();
  assert.match(page.url(), /#\/start\?agent=grok&build=default&route=grok-4\.7&cwd=/, "Start again links to the Start screen");

  // ---- review fixes: several pending requests, Changes after a shell edit, narrow Close, palette Close, Fleet table ----
  const second = (mode) => {
    const r = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-repo-"));
    const h = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-home-"));
    git(r, "init", "-q", "-b", "main");
    fs.writeFileSync(path.join(r, "a.txt"), "one\n");
    git(r, "add", "-A");
    git(r, "commit", "-q", "-m", "init");
    return { cwd: r, stub: ["grok"], env: { AURA_HOME: h }, args: ["--test-argv", `grok=${JSON.stringify([PY, fixture, mode, "", "grok-4.7"])}`] };
  };
  const startGrok = async (prompt) => {
    await page.getByRole("button", { name: /New session/ }).first().click();

    await chooseLaunch(page, "Agent", /^Grok/);
    await chooseLaunch(page, "Build", /default/);
    await page.getByRole("radio", { name: "Ask first" }).click();
    await chooseLaunch(page, "Route", /grok-4\.7/);
    await page.locator("#cwd").fill(fs.realpathSync.native(current.cwd)); // the offered folder is the last session's or home
    await page.getByRole("button", { name: /Start session/ }).click();
    await page.waitForURL(/#\/sessions\/[0-9a-f-]{36}/);
    const id = page.url().split("/").pop();
    await page.getByLabel("Message to the agent").fill(prompt);
    await page.getByRole("button", { name: /^Send/ }).click();
    return id;
  };
  const stopCurrent = async () => { await page.goto("about:blank"); const ex = new Promise((r) => current.child.once("exit", r)); stopAura(current.child); await ex; };

  step("Previous and Next keep the exact request across sessions with two permissions each");
  await stopCurrent();
  current = await startAura(second("permpair"));
  await page.goto(current.url, { waitUntil: "networkidle" });
  {
    const first = await startGrok("request two permissions in the first session");
    const need = page.getByRole("region", { name: "Needs you" });
    await need.getByText(/of 2$/).waitFor();
    const secondId = await startGrok("request two permissions in the second session");
    await need.getByText(/of 4$/).waitFor();
    const pos = need.locator(".of");
    let selected;
    for (const [button, direction] of [["Previous request", -1], ["Next request", 1]]) {
      const seen = new Set();
      for (let i = 0; i < 4; i++) {
        const currentIndex = Number((await pos.innerText()).split(" ")[0]) - 1;
        const nextIndex = (currentIndex + direction + 4) % 4;
        await need.getByRole("button", { name: button }).click();
        await need.getByText(`${nextIndex + 1} of 4`, { exact: true }).waitFor();
        const session = await need.getAttribute("data-session");
        const perm = await need.getAttribute("data-perm");
        assert.ok(page.url().endsWith(`/sessions/${session}`));
        seen.add(`${session}:${perm}`);
        if (perm === "perm-2") selected = { session, perm };
      }
      assert.equal(seen.size, 4, `${button} reaches all four requests`);
    }
    assert.ok(selected, "the second permission was reached");
    for (let i = 0; i < 4; i++) {
      if (await need.getAttribute("data-session") === selected.session && await need.getAttribute("data-perm") === selected.perm) break;
      await need.getByRole("button", { name: "Next request" }).click();
    }
    assert.equal(await need.getAttribute("data-session"), selected.session);
    assert.equal(await need.getAttribute("data-perm"), selected.perm);
    await page.keyboard.press("Control+Enter");
    await until(async () => (await api(page, `/sessions/${selected.session}/events`)).events.some(e => e.type === "permission_decided" && e.id === selected.perm && e.by === "user"), "the server answered the selected second permission");
    await need.getByText(/of 3$/).waitFor();
    for (const id of [first, secondId]) {
      await page.evaluate(id => { location.hash = `#/sessions/${id}`; }, id);
      const remaining = id === selected.session ? 1 : 2;
      for (let i = 0; i < remaining; i++) {
        const request = page.locator(`[data-session="${id}"][data-perm]`);
        const perm = await request.getAttribute("data-perm");
        await request.getByRole("button", { name: "Reject", exact: true }).click();
        await until(async () => (await api(page, `/sessions/${id}/events`)).events.some(e => e.type === "permission_decided" && e.id === perm), "the remaining request was rejected");
      }
      await until(async () => (await api(page, `/sessions/${id}`)).status === "idle", "both requests settled");
      await closeSession(page, id);
    }
  }

  step("two pending permission requests: both reachable, the shortcut answers the one shown");
  await stopCurrent();
  const bArgs = second("permedit");
  current = await startAura(bArgs);
  await page.goto(current.url, { waitUntil: "networkidle" });
  const s1 = await startGrok("edit the first file");
  await page.locator("[data-perm]").first().waitFor();
  const s2 = await startGrok("edit the second file");
  await until(async () => (await api(page, `/sessions/${s1}`)).status === "waiting" && (await api(page, `/sessions/${s2}`)).status === "waiting", "both sessions waiting");
  const need = page.getByRole("region", { name: "Needs you" });
  await need.getByText(/^[12] of 2$/).waitFor();
  const firstShown = await need.getAttribute("data-session");
  const firstPos = (await need.locator(".of").innerText()).trim().toLowerCase();
  await need.getByRole("button", { name: "Next request" }).click();
  await until(async () => (await need.locator(".of").innerText()).trim().toLowerCase() === (firstPos === "1 of 2" ? "2 of 2" : "1 of 2"), "the bar moves to the other request");
  const secondShown = await need.getAttribute("data-session");
  assert.notEqual(secondShown, firstShown, "next shows the other session's request");
  assert.ok([s1, s2].includes(secondShown), "it is one of the two sessions");
  await shot(page, "08-two-requests.png");
  await page.keyboard.press("Control+Enter"); // answers the request shown, the second one
  await until(async () => (await api(page, `/sessions/${secondShown}`)).status === "idle", "the shown (second) request was answered");
  assert.equal((await api(page, `/sessions/${firstShown}`)).status, "waiting", "the first request is still open");
  await page.getByRole("link", { name: /Review request from/ }).click();
  await need.getByText(/^1 of 1$/).waitFor();
  assert.equal(await need.getAttribute("data-session"), firstShown, "the bar now shows the remaining request");
  // choosing a channel shows its own request: nothing else is pending here, so answer it from the bar
  await need.getByRole("button", { name: /Allow once/ }).click();
  await until(async () => (await api(page, `/sessions/${firstShown}`)).status === "idle", "the remaining request answered");

  step("the rail lists the task title and its accessible name");
  const strip = page.getByRole("list", { name: "Live sessions" });
  assert.equal(await strip.getByRole("link", { name: /edit the first file/ }).count(), 1);
  assert.equal(await strip.getByRole("link", { name: /edit the second file/ }).count(), 1);
  await strip.getByText("edit the second file").first().waitFor();

  step("below 900px the More menu with Close session stays reachable; the palette closes a session too");
  await page.setViewportSize({ width: 800, height: 900 });
  await page.getByRole("button", { name: "More" }).click();
  await page.getByRole("menuitem", { name: "Close session" }).waitFor();
  await shot(page, "09-narrow-more.png");
  await page.keyboard.press("Escape");
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.keyboard.press("Control+k");
  const pal2 = page.getByRole("dialog", { name: "Command palette" });
  await pal2.getByRole("combobox").fill("close session");
  await pal2.getByRole("option", { name: /Close session/ }).first().click();
  const open = page.url().split("/").pop();
  await until(async () => ["done", "exited"].includes((await api(page, `/sessions/${open}`)).status), "the session closed from the palette");

  step("Fleet is a real table with column headers");
  await page.evaluate(() => { location.hash = "#/fleet"; });
  const tbl = page.getByRole("table", { name: "Agents" });
  await tbl.waitFor();
  // beside the rail, the full column set needs a wide window; below 1700px Version and Driver are written under the name
  for (const h of ["Agent", "Builds", "Patch", "7 days", "Last route", "Last started", "Health"]) await tbl.getByRole("columnheader", { name: h, exact: true }).waitFor();
  await tbl.locator(".rk-vd").first().waitFor();
  await page.setViewportSize({ width: 1760, height: 900 });
  for (const h of ["Version", "Driver"]) await tbl.getByRole("columnheader", { name: h, exact: true }).waitFor();
  await page.setViewportSize({ width: 1440, height: 900 });
  await until(async () => (await tbl.getByRole("row").count()) >= 2, "a header row and an agent row");
  assert.ok((await tbl.getByRole("cell").count()) >= 8, "cells, each under its column header");
  await shot(page, "10-fleet-table.png");

  step("the palette runs one command per opening: two Enters in its exit do not toggle the theme twice");
  {
    const theme0 = await page.evaluate(() => document.querySelector(".app").className);
    await page.keyboard.press("Control+k");
    const palD = page.getByRole("dialog", { name: "Command palette" });
    await palD.getByRole("combobox").fill("switch to");
    await palD.getByRole("option", { name: /Switch to (dark|light) theme/ }).first().waitFor();
    // two Enters dispatched in the same task, before the exit has finished and before React re-renders
    await palD.getByRole("combobox").evaluate((el) => { for (let i = 0; i < 2; i++) el.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
    await palD.waitFor({ state: "detached" });
    await page.waitForTimeout(300);
    const theme1 = await page.evaluate(() => document.querySelector(".app").className);
    assert.notEqual(theme1, theme0, "the command ran once, so the theme changed (twice would be back where it began)");
    await page.keyboard.press("Control+k");
    await palD.getByRole("combobox").fill("switch to");
    await palD.getByRole("option", { name: /Switch to (dark|light) theme/ }).first().click();
    await palD.waitFor({ state: "detached" });
    await page.waitForTimeout(300);
    assert.equal(await page.evaluate(() => document.querySelector(".app").className), theme0, "back to the first theme");
  }

  step("a lazy screen whose chunk fails to download keeps the top bar and offers Retry");
  {
    const bad = await page.context().newPage();
    let blocked = true;
    await bad.route(/\/assets\/Money-[^/]*\.js/, (r) => (blocked ? r.abort() : r.continue()));
    await bad.goto(`${new URL(current.url).origin}/`, { waitUntil: "networkidle" });
    await bad.evaluate(() => { location.hash = "#/money"; });
    const alert = bad.getByRole("alert").filter({ hasText: "This screen could not load" });
    await alert.waitFor();
    const nav = bad.getByRole("navigation", { name: "Screens" });
    assert.ok(await nav.isVisible(), "the top bar is still there");
    await nav.getByRole("link", { name: "Doctor", exact: true }).click(); // navigation still works
    await bad.getByRole("heading", { level: 1 }).first().waitFor();
    assert.equal(await alert.count(), 0, "another screen replaces the failed one");
    await bad.evaluate(() => { location.hash = "#/money"; });
    await alert.waitFor();
    await bad.getByRole("button", { name: "Retry" }).click();
    await alert.waitFor(); // still blocked: the failure shows again instead of a blank app
    blocked = false;
    await bad.getByRole("button", { name: "Retry" }).click();
    await bad.locator(".mn-sec, .ph-money").first().waitFor();
    assert.equal(await alert.count(), 0, "after the chunk is reachable, Retry loads the screen");
    await shot(bad, "10b-chunk-retry.png");
    await bad.close();
  }

  step("a shell-edit turn (no structured diff) shows its file and Undo after turn_end, with no remount");
  await stopCurrent();
  const shellCfg = second("shelledit");
  current = await startAura(shellCfg);
  await page.goto(current.url, { waitUntil: "networkidle" });
  const s3 = await startGrok("edit by shell");
  await until(async () => { const d = await api(page, `/sessions/${s3}`); return d.status === "idle" && d.turns.length === 1; }, "the shell-edit turn to end");
  const types3 = new Set((await api(page, `/sessions/${s3}/events`)).events.filter((e) => e.type === "tool_update").map((e) => (e.diff ? "diff" : "nodiff")));
  assert.deepEqual([...types3], ["nodiff"], "this turn emitted no structured diff");
  await showSessionDetails(page, "Changes");
  await page.getByRole("button", { name: /Undo turn 01/ }).waitFor({ timeout: 20000 });
  await page.getByRole("button", { name: "Open diff" }).click();
  const dlg3 = page.getByRole("dialog", { name: /Changes/ });
  await dlg3.locator(".sx-dpane .fh .p").waitFor();
  assert.match(await dlg3.locator(".sx-dpane .fh .p").innerText(), /^(a|new)\.txt$/, "Open diff resolved to an exact recorded path");
  await shot(page, "11-shell-edit-changes.png");
  await page.keyboard.press("Escape");
  await dlg3.waitFor({ state: "detached" });

  step("Cmd-Z undoes the shell-edit turn: the file on disk is restored");
  assert.equal(fs.readFileSync(path.join(shellCfg.cwd, "a.txt"), "utf8"), "agent edit\n", "the shell edit is on disk before the undo");
  await page.locator("body").click({ position: { x: 2, y: 2 } });
  await page.keyboard.press("Control+z");
  await page.getByText(/Undid turn 01 \(2 files\)\. Redo ref/).first().waitFor({ timeout: 20000 });
  await until(() => fs.readFileSync(path.join(shellCfg.cwd, "a.txt"), "utf8") === "one\n", "a.txt restored by Cmd-Z");
  assert.equal(fs.existsSync(path.join(shellCfg.cwd, "new.txt")), false, "new.txt removed by Cmd-Z");

  step("menu bar popover: the pending request is listed at /menubar and Allow once resolves it");
  await stopCurrent();
  current = await startAura(second("permedit"));
  await page.goto(current.url, { waitUntil: "networkidle" });
  const s4 = await startGrok("edit for the popover");
  await until(async () => (await api(page, `/sessions/${s4}`)).status === "waiting", "the session waiting on a permission request");
  const origin = new URL(current.url).origin;
  const popErrors = [];
  const pop = await page.context().newPage();
  pop.on("pageerror", (e) => popErrors.push(String(e)));
  pop.on("console", (m) => m.type() === "error" && !/favicon/.test(m.text()) && popErrors.push(m.text()));
  await pop.setViewportSize({ width: 380, height: 520 });
  await pop.goto(`${origin}/menubar`, { waitUntil: "networkidle" });
  const need4 = pop.getByRole("region", { name: "Needs you" });
  await need4.waitFor();
  assert.match(await need4.innerText(), /rm build/, "the request (tool and target) is listed");
  await need4.getByRole("button", { name: /edit for the popover/ }).waitFor(); // the card's Open names the session's title
  assert.match(await need4.innerText(), /wants to/, "the request reads as a sentence");
  const live4 = pop.getByRole("region", { name: "Live" });
  await live4.waitFor();
  assert.match(await live4.innerText(), /Needs you/i, "the live session is listed as needing you");
  await pop.getByRole("button", { name: "Settings" }).click();
  await pop.getByRole("radiogroup").waitFor();
  assert.equal(await pop.getByRole("menuitem", { name: /^Quit/ }).count(), 0, "a browser tab has nothing to quit");
  await pop.keyboard.press("Escape");
  const over = await pop.evaluate(() => ({ w: document.documentElement.scrollWidth, h: document.documentElement.scrollHeight, bw: document.body.scrollWidth }));
  assert.ok(over.w <= 380 && over.bw <= 380 && over.h <= 520, `the popover never scrolls or overflows: ${JSON.stringify(over)}`);
  await shot(pop, "12-menubar-needs-you.png");
  await pop.evaluate(() => localStorage.setItem("aura-theme", "dark"));
  await pop.reload({ waitUntil: "networkidle" });
  await need4.waitFor();
  await shot(pop, "12b-menubar-needs-you-dark.png");
  await pop.evaluate(() => localStorage.setItem("aura-theme", "light"));
  await pop.reload({ waitUntil: "networkidle" });
  await need4.waitFor();
  await need4.getByRole("button", { name: "Allow once" }).click();
  await until(async () => (await api(page, `/sessions/${s4}`)).status === "idle", "Allow once from the popover resolved the request");
  await need4.waitFor({ state: "detached" });
  await live4.getByRole("button", { name: /edit for the popover/ }).waitFor();
  await shot(pop, "13-menubar-live.png");
  step("a request that reuses an answered id (perm-1 again on the next turn) is shown, not hidden for good");
  await page.evaluate((id) => fetch(`/api/v1/sessions/${id}/prompt`, { method: "POST", headers: { "X-Aura": "1", "Content-Type": "application/json" }, body: JSON.stringify({ text: "edit again" }) }), s4);
  await until(async () => (await api(page, `/sessions/${s4}`)).status === "waiting", "the second turn waiting on perm-1 again");
  await need4.waitFor(); // the popover answered perm-1 a moment ago: the new perm-1 must show
  await need4.getByRole("button", { name: "Allow once" }).click();
  await until(async () => (await api(page, `/sessions/${s4}`)).status === "idle", "the second Allow once resolved it");
  await need4.waitFor({ state: "detached" });
  step("menu bar popover: an incomplete charged total keeps its at-least sign inside the clipped amount box");
  await pop.route("**/api/v1/money*", async (route) => {
    const r = await route.fetch(); const j = await r.json();
    j.charged.incomplete = true; j.charged.incomplete_note = "Incomplete: e2e";
    await route.fulfill({ response: r, json: j });
  });
  await pop.reload({ waitUntil: "networkidle" });
  await pop.locator(".mb-spend .chg-mark").waitFor();
  const clip = await pop.evaluate(() => {
    const box = document.querySelector(".mb-hd").getBoundingClientRect(); const mark = document.querySelector(".mb-spend .chg-mark").getBoundingClientRect();
    const pill = document.querySelector(".mb-pill").getBoundingClientRect();
    return { boxLeft: box.left, boxRight: box.right, markLeft: mark.left, markRight: mark.right, pillRight: pill.right };
  });
  assert.ok(clip.markLeft >= clip.pillRight - 0.5 && clip.markRight <= clip.boxRight + 0.5, `the at-least sign lies inside the header, clear of the state pill: ${JSON.stringify(clip)}`);
  await pop.unroute("**/api/v1/money*");
  await pop.close();

  step("menu bar popover in the desktop app: its buttons ask the shell for the exact /desktop/... paths");
  const dpop = await page.context().newPage();
  await dpop.addInitScript(() => { window.__auraShell = "desktop"; });
  await dpop.setViewportSize({ width: 380, height: 520 });
  await dpop.goto(`${origin}/menubar`, { waitUntil: "networkidle" });
  await dpop.getByRole("button", { name: "Settings" }).click();
  await dpop.getByRole("menuitem", { name: /^Quit \(stops 1 session\)$/ }).waitFor();
  await dpop.keyboard.press("Escape");
  const asked = [];
  dpop.on("request", (r) => r.isNavigationRequest() && asked.push(new URL(r.url()).pathname + new URL(r.url()).search));
  const nav = (btn) => Promise.all([dpop.waitForEvent("framenavigated"), btn.click()]).catch(() => undefined);
  await nav(dpop.getByRole("button", { name: /edit for the popover/ }));
  await dpop.goto(`${origin}/menubar`, { waitUntil: "networkidle" });
  await nav(dpop.getByRole("button", { name: "New session" }).last());
  await dpop.goto(`${origin}/menubar`, { waitUntil: "networkidle" });
  await nav(dpop.getByRole("button", { name: "Open aura-ai" }));
  assert.ok(asked.includes(`/desktop/open?session=${s4}`), `Open on a live session asks for it by id: ${asked}`);
  assert.ok(asked.includes("/desktop/open?view=start"), `New session asks for the Start screen: ${asked}`);
  assert.ok(asked.includes("/desktop/open"), `Open aura-ai asks to open: ${asked}`);
  await dpop.close();
  assert.deepEqual(popErrors, [], "no console errors in the popover");

  step("context window: Claude's own breakdown, Grok, Codex and a session before its first turn in the same layout, the Claude status line under the composer");
  await stopCurrent();
  const cxRepo = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-repo-"));
  git(cxRepo, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(cxRepo, "a.txt"), "one\n");
  // what Grok loads by itself and does not report: aura fills it in from Grok's conventions
  fs.writeFileSync(path.join(cxRepo, "AGENTS.md"), "# Project rules\n\nAnswer briefly.\n");
  git(cxRepo, "add", "-A");
  git(cxRepo, "commit", "-q", "-m", "init");
  const cxUser = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-user-"));
  const cxHome = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-home-"));
  fs.mkdirSync(path.join(cxUser, ".claude"), { recursive: true });
  fs.mkdirSync(path.join(cxUser, ".grok", "skills", "commit"), { recursive: true });
  fs.writeFileSync(path.join(cxUser, ".grok", "skills", "commit", "SKILL.md"), "---\nname: commit\ndescription: write the commit message\n---\n");
  fs.mkdirSync(path.join(cxUser, ".grok/commands/git"), { recursive: true });
  fs.writeFileSync(path.join(cxUser, ".grok/commands/git/check.toml"), 'description = "Check project files"\n');
  fs.mkdirSync(path.join(cxUser, ".grok/agents"), { recursive: true });
  fs.writeFileSync(path.join(cxUser, ".grok/agents/reviewer.md"), "---\ndescription: Review project changes\n---\n");
  fs.writeFileSync(path.join(cxUser, ".grok/config.toml"), "[mcp_servers.docs]\ncommand = 'docs'\n");
  // the status line runs only in a folder Claude Code marked trusted (~/.claude.json, the one boolean)
  // the key Claude Code writes: the real path, with forward slashes on Windows (its normalizePathForConfigKey)
  const ccKey = (p) => { const r = fs.realpathSync.native(p); return process.platform === "win32" ? r.replaceAll("\\", "/") : r; };
  fs.writeFileSync(path.join(cxUser, ".claude.json"), JSON.stringify({ projects: { [ccKey(cxRepo)]: { hasTrustDialogAccepted: true } } }));
  const slCmd = `"${PY}" "${path.join(root, "tests/fixtures/statusline_cmd.py")}" echo`;
  fs.writeFileSync(path.join(cxUser, ".claude", "settings.json"), JSON.stringify({ statusLine: { type: "command", command: slCmd, refreshInterval: 1 } }));
  current = await startAura({
    cwd: cxRepo,
    stub: ["claude", "grok", "codex"],
    env: { AURA_HOME: cxHome, HOME: cxUser, USERPROFILE: cxUser },
    args: [
      "--test-argv", `claude=${JSON.stringify([PY, path.join(root, "tests/fixtures/agent_claude.py"), "ctx", ""])}`,
      "--test-argv", `grok=${JSON.stringify([PY, fixture, "turn", "", "grok-4.7"])}`,
      "--test-argv", `codex=${JSON.stringify([PY, path.join(root, "tests/fixtures/agent_codex.py"), "tools", ""])}`,
    ],
  });
  await page.goto(current.url, { waitUntil: "networkidle" });
  const cxOrigin = new URL(current.url).origin;
  const post = (p, body) => page.evaluate(([p, body]) => fetch(p, { method: "POST", headers: { "X-Aura": "1", "Content-Type": "application/json" }, body: JSON.stringify(body) })
    .then(async (r) => ({ status: r.status, json: await r.json().catch(() => null) })), [p, body]);
  const startOne = async (agent, prompt = true) => {
    const r = await post("/api/v1/sessions", { agent, cwd: fs.realpathSync.native(cxRepo), permission: "bypass" });
    assert.ok(r.json && r.json.id, `${agent} session started: ${JSON.stringify(r)}`);
    if (prompt) await post(`/api/v1/sessions/${r.json.id}/prompt`, { text: "hi" });
    return r.json.id;
  };
  const cid = await startOne("claude");
  await until(async () => (await api(page, `/sessions/${cid}/context`)).latest != null, "Claude's own breakdown after the first turn");
  const cview = await api(page, `/sessions/${cid}/context`);
  assert.equal(cview.origin, "agent", "Claude's view is the agent's own");
  assert.ok(cview.latest.categories.length > 2 && cview.latest.total > 0, `Claude's categories: ${JSON.stringify(cview.latest.categories)}`);
  const gid = await startOne("grok");
  await until(async () => (await api(page, `/sessions/${gid}/context`)).series.length > 0, "Grok's growth series after its first turn");
  const gview = await api(page, `/sessions/${gid}/context`);
  assert.equal(gview.origin, "aura", "Grok's view is built by aura");
  // Grok reports no memory files or skills; aura fills them from Grok's documented places and says so
  assert.ok(!gview.not_reported.includes("memory_files"), `aura fills Grok's memory files: ${gview.not_reported}`);
  assert.equal(gview.origins?.memory, "aura", `the memory section's source: ${JSON.stringify(gview.origins)}`);
  assert.ok(gview.latest.memory_files.some((f) => f.path.endsWith("AGENTS.md")), `the repo's AGENTS.md: ${JSON.stringify(gview.latest.memory_files)}`);
  assert.equal(gview.latest.skills?.count, 1, "the user's Grok skill");

  // the session screen: the entry button and the status line (the fixture prints the session id and $COLUMNS)
  await page.evaluate((id) => { location.hash = `#/sessions/${id}`; }, cid);
  await page.getByRole("button", { name: "Open the context window" }).waitFor();
  const slStrip = page.getByTestId("status-strip");
  await slStrip.waitFor();
  await until(async () => /cols=\d+/.test((await slStrip.getAttribute("aria-label")) || ""), "the status line shows the command's rows");
  assert.match(await slStrip.getAttribute("aria-label"), /sid=/, "the command got the session's id on stdin");
  await shot(page, "14-session-statusline.png");

  // the session's context bar: the core sample sideways, the full width of the stage (no button beside it); a click (or
  // Enter/Space) opens the right panel's Context tab and focuses it; the transcript never moves and is never covered
  const tapeBar = page.locator(".sx-tape-in");
  await tapeBar.waitFor();
  const barFit = await page.evaluate(() => [...document.querySelectorAll(".sx-tape, .sx-tape *")].filter((e) => e.scrollHeight > e.clientHeight + 1 && ["auto", "scroll"].includes(getComputedStyle(e).overflowY)).map((e) => e.className));
  assert.deepEqual(barFit, [], "nothing scrolls inside the context bar");
  assert.doesNotMatch(await page.locator(".sx-rl").innerText(), /80%/, "the bar never shows a guessed 80% compaction point");
  assert.equal(await page.locator(".sx-tape button, .sx-tape .cx-open").count(), 0, "no button in the bar's row");
  // the Context window button sits in the header beside split and More: their top and bottom, the same 6 px rhythm; the
  // bar spans the stage and its figures row ends on the bar's right edge (the operator: "the contextbutton is not aligned")
  const ctxAlign = () => page.evaluate(() => {
    const r = (sel) => document.querySelector(sel)?.getBoundingClientRect();
    const btn = r(".sx-acts .sx-ctxbtn"), split = r(".sx-acts .sx-ib[aria-label='Session details']"), more = r(".sx-acts .sx-ib[aria-label='More']");
    const tape = r(".sx-tape .cs-tape"), det = r(".sx-tape .sx-det"), sec = r(".sx-tape");
    const pad = parseFloat(getComputedStyle(document.querySelector(".sx-tape")).paddingRight);
    return { top: Math.abs(btn.top - split.top), bottom: Math.abs(btn.bottom - split.bottom), h: Math.abs(btn.height - split.height), gap: Math.abs((split.left - btn.right) - (more.left - split.right)), det: Math.abs(det.right - tape.right), span: Math.abs(sec.right - pad - tape.right) };
  });
  const checkAlign = async (at) => {
    const a = await ctxAlign();
    assert.ok(Object.values(a).every((v) => v <= 1), `${at}: the Context button lines up with split and More, the bar spans the stage (off by ${JSON.stringify(a)} px)`);
    return a;
  };
  const tabSel = (name) => page.locator("[data-testid=readout] [role=tab]").filter({ hasText: name });
  const ctxPanel = page.getByTestId("context-panel");
  const scrollTop = () => page.evaluate(() => Math.round(document.querySelector(".sx-scroll").getBoundingClientRect().top));
  const setTheme = async (t) => { await page.evaluate((x) => { try { localStorage.setItem("aura-theme", x); } catch { /* none */ } }, t); await page.reload({ waitUntil: "networkidle" }); await tapeBar.waitFor(); };
  const measured = [];
  for (const [w, h] of [[1280, 860], [1512, 900]]) {
    for (const theme of ["light", "dark"]) {
      await page.setViewportSize({ width: w, height: h });
      await page.evaluate(() => { try { localStorage.setItem("aura-right-tab", "details"); } catch { /* none */ } });
      await setTheme(theme);
      const at = `${w}x${h} ${theme}`;
      await showSessionDetails(page);
      const folded = await checkAlign(`${at}, Details tab`);
      const top0 = await scrollTop();
      assert.equal(await tabSel("Details").getAttribute("aria-selected"), "true", `${at}: the remembered tab (Details)`);
      if (w === 1280) await tapeBar.focus().then(() => tapeBar.press("Enter")); else await tapeBar.click();
      await ctxPanel.waitFor();
      await page.waitForTimeout(250);
      assert.equal(await tabSel("Context").getAttribute("aria-selected"), "true", `${at}: the bar opens the Context tab`);
      assert.equal(await tapeBar.getAttribute("aria-expanded"), "true", `${at}: the bar says the Context tab is open`);
      assert.equal(await page.evaluate(() => document.activeElement?.id), "sx-tab-context", `${at}: the Context tab has the focus`);
      assert.equal(await scrollTop(), top0, `${at}: the transcript's top does not move`);
      const open = await checkAlign(`${at}, Context tab`);
      const [barPct, tabPct] = await page.evaluate(() => [document.querySelector(".sx-tf span b:nth-of-type(2)")?.textContent, document.querySelector("#sx-tab-context .pc")?.textContent]);
      assert.equal(tabPct, barPct, `${at}: the Context tab's figure is the bar's`);
      const ra = await page.evaluate(rpAudit);
      assert.deepEqual(ra.overlaps, [], `${at}: no two texts overlap in the Context tab`);
      assert.deepEqual(ra.outside, [], `${at}: no text leaves the panel`);
      assert.deepEqual(ra.greys, [], `${at}: no grey fill in the panel`);
      assert.deepEqual(ra.hscroll, [], `${at}: nothing scrolls sideways`);
      assert.ok(ra.panes.top <= 1 && ra.panes.bottom <= 1, `${at}: the panel and the transcript column align top and bottom (${JSON.stringify(ra.panes)})`);
      assert.ok(ra.coverComposer === false, `${at}: nothing covers the transcript or the composer`);
      assert.ok(ra.emptyBottom <= 24, `${at}: no empty band at the panel's bottom (${ra.emptyBottom} px)`);
      assert.ok(ra.scrolls === 0 || /auto|scroll/.test(ra.scrollY), `${at}: the Context tab fits its panel or scrolls up and down (nothing cut at its bottom): ${JSON.stringify([ra.scrolls, ra.scrollY])}`);
      // the left rail (248 px) and the 440 px inspector leave 592 px at 1280; the reading column (528 px of it) is still a page line
      assert.ok(ra.stageW >= 560, `${at}: the transcript keeps its room beside the wide panel (${ra.stageW} px)`);
      measured.push({ at, folded, open, width: ra.width, stageW: ra.stageW, rail: ra.rail, panes: ra.panes, emptyBottom: ra.emptyBottom, scrolls: ra.scrolls });
      if (w === 1512 && theme === "light") await shot(page, "20-session-context-tab.png");
      if (w === 1512 && theme === "dark") await shot(page, "21-session-context-tab-dark.png");
      // the tab is remembered; Esc closes the panel (and the focus goes back to the Details button)
      await page.reload({ waitUntil: "networkidle" });
      await showSessionDetails(page);
      await ctxPanel.waitFor();
      assert.equal(await tabSel("Context").getAttribute("aria-selected"), "true", `${at}: the tab choice is remembered`);
      await tabSel("Context").focus();
      await page.keyboard.press("Escape");
      await page.getByTestId("readout").waitFor({ state: "detached" });
      assert.equal(await page.evaluate(() => document.activeElement?.getAttribute("aria-label")), "Session details", `${at}: Esc returns the focus to the Details button`);
      assert.equal(await scrollTop(), top0, `${at}: with the panel closed, the transcript is where it was`);
      // a proper tablist: arrows and End/Home move between the tabs
      await showSessionDetails(page);
      await tabSel("Context").focus();
      await page.keyboard.press("ArrowRight");
      assert.equal(await tabSel("Details").getAttribute("aria-selected"), "true", `${at}: the arrow moves to the next tab`);
      await ctxPanel.waitFor({ state: "detached" });
      await page.keyboard.press("End");
      assert.equal(await tabSel("Changes").getAttribute("aria-selected"), "true", `${at}: End goes to the last tab`);
      await page.keyboard.press("Home");
      await ctxPanel.waitFor();
      assert.equal(await page.evaluate(() => document.activeElement?.id), "sx-tab-context", `${at}: Home goes to the first tab`);
    }
  }
  console.log("context tab measurements:", JSON.stringify(measured));

  // a long streamed reply (fake ACP agent web/e2e/perf-agent.py, text chunks only) and an ended session for the rail, on a
  // server of its own: the reader pinned at the latest message stays there when the Context tab narrows the transcript;
  // the Context tab does not render again for streamed text; the rail's automatic fold and unfold keep the keyboard focus;
  // below 901 px the stacked Context panel is the full width
  step("Context details preserve the latest message and switcher focus while streaming and resizing");
  {
    // every check of this block is collected, so a failing run names all of them
    const failed = [];
    const check = (ok, what) => { if (!ok) failed.push(what); };
    const rRepo = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-rail-repo-"));
    git(rRepo, "init", "-q", "-b", "main");
    fs.writeFileSync(path.join(rRepo, "a.txt"), "one\n");
    git(rRepo, "add", "-A");
    git(rRepo, "commit", "-q", "-m", "init");
    const rUser = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-rail-user-"));
    const rAura = await startAura({
      cwd: rRepo, stub: ["grok"], env: { AURA_HOME: fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-rail-home-")), HOME: rUser, USERPROFILE: rUser },
      args: ["--test-argv", `grok=${JSON.stringify([PY, path.join(root, "web/e2e/perf-agent.py"), "perf"])}`],
    });
    const rCtx = await browser.newContext({ viewport: { width: 1920, height: 900 } });
    const rErrors = [];
    try {
      // which commits rendered the Context tab's panel: a stand-in for the React devtools hook walks each committed tree and
      // finds the component whose own element is [data-testid=context-panel] (names are minified in the build)
      await rCtx.addInitScript(() => {
        const R = window.__railRenders = { on: false, panel: 0, commits: 0, pushes: 0 };
        // the server's context pushes (a real change of the view: each may render the panel, at most twice with a re-read)
        const WS = window.WebSocket;
        window.WebSocket = class extends WS { constructor(...a) { super(...a); this.addEventListener("message", (e) => { if (R.on && typeof e.data === "string" && e.data.includes('"type":"context"')) R.pushes++; }); } };
        const ran = (f) => f.alternate === null || (f.flags & 1) === 1;
        const visit = (f) => {
          if ([0, 1, 11, 14, 15].includes(f.tag) && ran(f) && f.child && f.child.stateNode instanceof Element && f.child.stateNode.getAttribute("data-testid") === "context-panel") R.panel++;
          if (f.alternate && f.child === f.alternate.child) return;
          for (let c = f.child; c; c = c.sibling) visit(c);
        };
        window.__REACT_DEVTOOLS_GLOBAL_HOOK__ = { supportsFiber: true, renderers: new Map(), inject() { return 1; }, checkDCE() {}, isDisabled: false,
          onCommitFiberRoot(id, root) { if (R.on) { R.commits++; visit(root.current); } }, onCommitFiberUnmount() {}, onPostCommitFiberRoot() {} };
      });
      const rp = await rCtx.newPage();
      rp.on("pageerror", (e) => rErrors.push(String(e)));
      await rp.goto(rAura.url, { waitUntil: "networkidle" });
      const rPost = (p, body) => rp.evaluate(([p, body]) => fetch(p, { method: "POST", headers: { "X-Aura": "1", "Content-Type": "application/json" }, body: JSON.stringify(body) }).then((r) => r.json()), [p, body]);
      const rStart = async () => (await rPost("/api/v1/sessions", { agent: "grok", cwd: fs.realpathSync.native(rRepo), permission: "bypass" })).id;
      const idle = (id, turns) => until(async () => { const d = await api(rp, `/sessions/${id}`); return d.status === "idle" && d.turns.length === turns; }, `${id} idle after turn ${turns}`);
      // one finished session: the earlier-sessions rail
      const old = await rStart();
      await rPost(`/api/v1/sessions/${old}/prompt`, { text: "SHORT" });
      await idle(old, 1);
      await closeSession(rp, old);
      const sid2 = await rStart();
      await rPost(`/api/v1/sessions/${sid2}/prompt`, { text: "STREAM 600 a long reply" });
      await idle(sid2, 1);
      await rp.evaluate(() => { try { localStorage.setItem("aura-right-tab", "details"); localStorage.setItem("aura-theme", "light"); } catch { /* none */ } });
      await rp.evaluate((id) => { location.hash = `#/sessions/${id}`; }, sid2);
      await rp.reload({ waitUntil: "networkidle" });
      await rp.getByText("END-OF-STREAM").waitFor();
      await rp.waitForTimeout(400);
      // the latest message's bottom vs the transcript's visible bottom (0: pinned at the latest message)
      const tail = () => rp.evaluate(() => {
        const sc = document.querySelector(".sx-scroll"), last = [...sc.querySelectorAll(".sx-msg")].pop();
        return { gap: Math.round(sc.scrollHeight - sc.scrollTop - sc.clientHeight), lastBelow: Math.round(last.getBoundingClientRect().bottom - sc.getBoundingClientRect().bottom), width: Math.round(sc.clientWidth), height: sc.scrollHeight };
      });
      await showSessionDetails(rp);
      const t0 = await tail();
      assert.ok(t0.gap <= 1 && t0.height > t0.width, `the long reply fills the transcript, which is at its end (${JSON.stringify(t0)})`);
      await rp.locator(".sx-tape-in").click();
      await rp.getByTestId("context-panel").waitFor();
      await rp.waitForTimeout(400);
      const t1 = await tail();
      assert.ok(Math.abs(t1.width - t0.width) <= 1, `the Context tab keeps the panel's width: the transcript does not change size (${JSON.stringify([t0, t1])})`);
      check(t1.gap <= 1 && t1.lastBelow <= 1, `the reader at the latest message stays there when the Context tab opens (${JSON.stringify(t1)})`);
      await rp.keyboard.press("Escape");
      await rp.getByTestId("context-panel").waitFor({ state: "detached" });
      await rp.waitForTimeout(400);
      const t2 = await tail();
      // Esc now closes the whole inspector, so the transcript gets its 440 px back (it was the Context tab only before)
      check(t2.gap <= 1 && t2.lastBelow <= 1 && t2.width >= t0.width, `and when it closes again (${JSON.stringify(t2)})`);
      // streamed text does not render the Context tab again (its view does not change): under 100 chunks the fake agent sends text only
      await rp.locator(".sx-tape-in").click();
      await rp.getByTestId("context-panel").waitFor();
      await rp.waitForTimeout(600);
      await rp.evaluate(() => { window.__railRenders.on = true; });
      await rPost(`/api/v1/sessions/${sid2}/prompt`, { text: "STREAM 95 more" });
      await idle(sid2, 2);
      await rp.waitForTimeout(500);
      const rr = await rp.evaluate(() => { const R = window.__railRenders; R.on = false; return { panel: R.panel, commits: R.commits, pushes: R.pushes }; });
      console.log("Context tab renders during a 95-chunk text-only stream (no tool call):", JSON.stringify(rr));
      assert.ok(rr.commits >= 20, `the stream committed (${rr.commits})`);
      check(rr.panel <= 2 * rr.pushes + 1, `the Context tab rendered ${rr.panel} times in ${rr.commits} streamed commits, for ${rr.pushes} context pushes (budget: two per push, one more)`);
      await rp.setViewportSize({ width: 880, height: 900 });
      const sheet = rp.getByRole("dialog", { name: "Session details" });
      await sheet.getByTestId("context-panel").waitFor();
      await sheet.getByRole("button", { name: "Done" }).click();
      check(await rp.getByLabel("Message to the agent").isVisible(), "the composer returns when details close");
      await rp.screenshot({ path: path.join(shots, "20c-session-context-stacked-880.png"), fullPage: true });
      // the rail's Earlier group: an ended session is reachable from it, and Show all appears only past 8 ended sessions
      await rp.setViewportSize({ width: 1440, height: 900 });
      await rp.evaluate((id) => { location.hash = `#/sessions/${id}`; }, sid2);
      const earlier = rp.getByRole("list", { name: "Earlier sessions" });
      await earlier.waitFor();
      const showAll = rp.getByRole("button", { name: /^Show all/ });
      check(await earlier.getByRole("listitem").count() === 1 && await showAll.count() === 0, "one ended session: listed under Earlier, no Show all");
      const endedLink = earlier.getByRole("link", { name: /, ended/ }).first();
      await endedLink.click();
      await rp.getByText("This session has ended.").waitFor();
      check((await rp.evaluate(() => location.hash)).endsWith(`/${old}`), "the ended session opens from the rail's Earlier group");
      for (let i = 0; i < 7; i++) await closeSession(rp, await rStart());
      await until(async () => await earlier.getByRole("listitem").count() === 8, "eight ended sessions listed under Earlier");
      check(await showAll.count() === 0, "eight ended sessions: no Show all");
      const ninth = await rStart();
      await closeSession(rp, ninth);
      await showAll.waitFor();
      check((await showAll.innerText()) === "Show all 9" && await earlier.getByRole("listitem").count() === 8, `nine ended sessions: eight listed and "Show all 9" (${await showAll.innerText()})`);
      await showAll.click();
      check(await earlier.getByRole("listitem").count() === 9, "Show all lists the ninth");
      await rp.getByRole("button", { name: "Show fewer" }).click();
      check(await earlier.getByRole("listitem").count() === 8, "Show fewer folds back to eight");
    } finally {
      await rCtx.close();
      stopAura(rAura.child);
    }
    assert.deepEqual(rErrors, [], "no page errors");
    assert.deepEqual(failed, [], "the Context tab on a long streamed reply");
  }
  await page.setViewportSize({ width: 1440, height: 900 });
  await setTheme("light");
  await showSessionDetails(page);
  await page.evaluate((id) => { location.hash = `#/sessions/${id}`; }, gid);
  await page.getByRole("button", { name: "Open the context window" }).waitFor();
  assert.equal(await page.getByTestId("status-strip").count(), 0, "the status line is Claude's only");

  const xid = await startOne("codex");
  await until(async () => (await api(page, `/sessions/${xid}/context`)).series.length > 0, "Codex's growth series after its first turn");
  // one compaction point everywhere: the session row (the summary), the context view, the folded bar and the side panel
  let compared = 0;
  for (const id of [cid, xid]) {
    const v = await api(page, `/sessions/${id}/context`);
    const row = (await api(page, "/sessions")).find((r) => r.id === id);
    const thr = v.latest?.autocompact_threshold ?? null;
    if (thr != null) compared++;
    assert.equal(row?.context?.compact_at ?? null, thr, `${id}: the summary's compact_at is the view's threshold (${JSON.stringify(row?.context)})`);
    await page.evaluate((i) => { location.hash = `#/sessions/${i}`; }, id);
    await page.locator(".sx-tape-in").waitFor();
    const want = thr != null && v.latest.max > 0 ? `${Math.round((thr * 100) / v.latest.max)}%` : null;
    const shown = await page.evaluate(() => [document.querySelector(".sx-rl .cmp")?.textContent ?? null, [...document.querySelectorAll(".sx-kv")].find((k) => k.textContent.startsWith("Compacts at"))?.querySelector("b")?.textContent ?? null]);
    assert.equal(shown[0], want ? `COMPACTS AT ${want}` : null, `${id}: the folded bar's mark`);
    assert.equal(shown[1], want ?? "–", `${id}: the side panel's Compacts at`);
  }
  assert.ok(compared > 0, "at least one of them has a compaction point to compare (not null = null)");
  const eid = await startOne("grok", false); // no turn yet: the same layout, every panel waiting

  // the context window at the desktop window's size (1280x860) and his laptop's (1512x900), light and dark, for every
  // agent and before the first turn: the same section boxes, no scroll anywhere, no two labels on top of each other, no
  // text out of its card, no grey fill (measured in the page, see cxAudit)
  const cx = await page.context().newPage();
  const cxErrors = [];
  cx.on("pageerror", (e) => cxErrors.push(String(e)));
  cx.on("console", (m) => m.type() === "error" && !/favicon/.test(m.text()) && cxErrors.push(m.text()));
  const openCx = async (id, [w, h], theme) => {
    await cx.setViewportSize({ width: w, height: h });
    await cx.goto(`${cxOrigin}/#/context/${id}`, { waitUntil: "networkidle" });
    await cx.evaluate((t) => { try { localStorage.setItem("aura-theme", t); } catch { /* none */ } }, theme);
    await cx.reload({ waitUntil: "networkidle" });
    await cx.getByRole("region", { name: "Core sample" }).waitFor();
    await cx.getByRole("region", { name: "Over time" }).waitFor();
    await cx.waitForTimeout(250);
    return cx.evaluate(cxAudit);
  };
  const agentsCx = { claude: cid, grok: gid, codex: xid, empty: eid };
  for (const size of [[1280, 860], [1512, 900]]) {
    for (const theme of ["light", "dark"]) {
      const rects = {};
      for (const [who, id] of Object.entries(agentsCx)) {
        const a = await openCx(id, size, theme);
        const at = `${who} ${size.join("x")} ${theme}`;
        assert.deepEqual(a.scrollers, [], `${at}: nothing scrolls`);
        assert.deepEqual(a.overlaps, [], `${at}: no two labels overlap`);
        assert.deepEqual(a.outside, [], `${at}: no text leaves its card`);
        assert.deepEqual(a.greys, [], `${at}: no grey fills`);
        assert.deepEqual(a.empty, [], `${at}: no card has a large empty area`);
        assert.ok(a.texts > 40, `${at}: the page drew its labels (${a.texts})`);
        rects[who] = a.sec;
        if (size[0] === 1280 && theme === "light") {
          if (who === "claude") {
            assert.match(await cx.getByRole("region", { name: "Turns and tools" }).innerText(), /Bash/, "Claude's tool calls list Bash");
            assert.match(await cx.getByTestId("context-headline").innerText(), /of 1M/, "the headline: used of the window");
            await shot(cx, "15-context-claude.png");
          }
          if (who === "grok") {
            assert.match(await cx.getByRole("region", { name: "Before the first prompt" }).innerText(), /AGENTS\.md/, "Grok's memory files, filled in by aura, in place");
            assert.match(await cx.getByTestId("not-visible").innerText(), /Not visible for Grok/, "what nobody reports for Grok, in one line");
            await shot(cx, "16-context-grok.png");
          }
          if (who === "codex") {
            assert.match(await cx.getByRole("region", { name: "Turns and tools" }).innerText(), /MCP · fake_docs/, "Codex's MCP tool call is named by its server");
            await shot(cx, "17-context-codex.png");
          }
          if (who === "empty") {
            assert.match(await cx.locator(".cs-head").innerText(), /after the first turn/i, "before the first turn the headline says when it starts");
            await shot(cx, "19-context-before-first-turn.png");
          }
        }
        if (size[0] === 1512 && theme === "dark" && who === "claude") await shot(cx, "18-context-claude-dark-1512.png");
      }
      for (const who of Object.keys(agentsCx)) assert.deepEqual(rects[who], rects.claude, `${who} has exactly Claude's layout at ${size.join("x")} ${theme}`);
      assert.equal(rects.claude.foot[1] + rects.claude.foot[3], size[1] - 14, `the last line ends at the window's bottom padding (14 px in the new window, 12 px before) at ${size.join("x")} (no empty band)`);
      assert.equal(rects.claude.core[1] + rects.claude.core[3], rects.claude.side[1] + rects.claude.side[3], `the core and the side end on one line at ${size.join("x")}`);
      assert.equal(rects.claude.core[1], rects.claude.side[1], `the core and the side start on one line at ${size.join("x")}`);
    }
  }
  step("context edits with versions (fake Claude): open a layer, switch an MCP server off, preview, apply (v2); add a prompt line (v3, restart on the same conversation); bring v1 back (v4)");
  const ccKeyNow = () => { try { return JSON.parse(fs.readFileSync(path.join(cxUser, ".claude.json"), "utf8")).projects[ccKey(cxRepo)].disabledMcpServers ?? null; } catch { return null; } };
  await cx.setViewportSize({ width: 1280, height: 860 });
  await cx.goto(`${cxOrigin}/#/context/${cid}`, { waitUntil: "networkidle" });
  await cx.evaluate(() => { try { localStorage.setItem("aura-theme", "light"); } catch { /* none */ } });
  await cx.reload({ waitUntil: "networkidle" });
  const bar = cx.getByTestId("edit-bar");
  await bar.waitFor();
  await until(async () => /Nothing pending · v1 in force/.test(await bar.innerText()), "the bar: nothing pending, v1 in force");
  // the same bar for an agent that cannot change anything yet
  await cx.goto(`${cxOrigin}/#/context/${gid}`, { waitUntil: "networkidle" });
  await until(async () => /Not changeable for Grok yet/.test(await cx.getByTestId("edit-bar").innerText()), "Grok: not changeable yet, in place");
  await cx.locator('[data-open="skills"]').first().click();
  const localSkills = cx.getByTestId("layer-drawer");
  await localSkills.getByText("Found locally", { exact: true }).waitFor();
  await localSkills.getByRole("button", { name: /^commit/ }).click();
  await localSkills.getByText("write the commit message", { exact: true }).waitFor();
  await localSkills.getByLabel("Inventory detail").getByText("~/.grok/skills/commit/SKILL.md", { exact: true }).waitFor();
  await localSkills.getByRole("button", { name: "Close", exact: true }).click();
  await cx.goto(`${cxOrigin}/#/sessions/${gid}`, { waitUntil: "networkidle" });
  await cx.locator(".sx-tape-in").click();
  const skillsOpener = cx.getByRole("region", { name: "What fills it" }).getByRole("button", { name: /Skills/ });
  await skillsOpener.click();
  await localSkills.getByRole("searchbox", { name: "Search skills" }).fill("commit");
  await localSkills.getByRole("button", { name: /^commit/ }).click();
  await localSkills.getByLabel("Inventory detail").getByText("write the commit message", { exact: true }).waitFor();
  await cx.keyboard.press("Escape");
  assert.ok(await skillsOpener.evaluate(el => el === document.activeElement), "focus returns to the Skills layer");
  await cx.goto(`${cxOrigin}/#/context/${gid}`, { waitUntil: "networkidle" });
  // All three inspector sections share a scroll container and keep their state on section jumps.
  const inspectorNav = cx.getByRole("navigation", { name: "Session inspector" });
  await inspectorNav.getByRole("button", { name: "Latest inventory" }).click();
  const sections = cx.locator(".ci-sections");
  const skillSearch = sections.getByRole("searchbox", { name: "Search skills" });
  await skillSearch.fill("commit");
  assert.equal(await sections.locator(":scope > section").count(), 3);
  await inspectorNav.getByRole("button", { name: "Context history" }).click();
  await until(async () => sections.locator('[data-section="history"]').evaluate(el =>
    Math.abs(el.getBoundingClientRect().top - el.parentElement.getBoundingClientRect().top) < 4), "jump to history");
  await inspectorNav.getByRole("button", { name: "Trajectory" }).click();
  await inspectorNav.getByRole("button", { name: "Latest inventory" }).click();
  assert.equal(await skillSearch.inputValue(), "commit");
  await inspectorNav.getByRole("button", { name: "Overview" }).click();
  for (const [kind, entry, description] of [
    ["commands", "git:check", "Check project files"],
    ["agents", "reviewer", "Review project changes"],
  ]) {
    await cx.getByTestId("ledger-start").locator(`[data-open="${kind}"]`).click();
    await localSkills.getByRole("button", { name: new RegExp(entry) }).click();
    await localSkills.getByText(description, { exact: true }).waitFor();
    await localSkills.getByRole("button", { name: "Close", exact: true }).click();
  }
  await cx.getByTestId("ledger-start").locator("[data-open=memory]").filter({ hasText: "AGENTS.md" }).first().click();
  await localSkills.locator("pre").filter({ hasText: "Answer briefly." }).waitFor();
  await localSkills.getByRole("button", { name: "Close", exact: true }).click();
  await cx.getByTestId("ledger-mcp").locator("[data-open=mcp]").filter({ hasText: "docs" }).click();
  await localSkills.getByText("Not reported", { exact: true }).first().waitFor();
  await localSkills.getByRole("button", { name: "Close", exact: true }).click();
  await cx.goto(`${cxOrigin}/#/context/${cid}`, { waitUntil: "networkidle" });
  await bar.waitFor();
  // an MCP row opens its drawer: its tools with their tokens
  await cx.getByTestId("ledger-mcp").locator("[data-open=mcp]").filter({ hasText: "claude.ai Fake Docs" }).click();
  const drawer = cx.getByTestId("layer-drawer");
  await drawer.waitFor();
  await drawer.getByText("read", { exact: true }).waitFor();
  assert.match(await drawer.innerText(), /write[\s\S]*deferred[\s\S]*2\.5k/, "the server's tools: names, loaded or deferred, tokens");
  await drawer.getByRole("button", { name: "Switch off" }).click();
  await drawer.getByRole("button", { name: /Pending: switch off/ }).waitFor();
  await cx.waitForTimeout(300);
  await shot(cx, "22-context-drawer-mcp.png");
  await cx.keyboard.press("Escape");
  await drawer.waitFor({ state: "detached" });
  assert.match(await bar.innerText(), /Pending −1 MCP/, "the bar shows what is pending");
  await bar.getByRole("button", { name: "Preview" }).click();
  await until(async () => /−0\.85k in context, −2\.5k on demand/.test(await bar.innerText()) && /without cache/.test(await bar.innerText()), "the preview: the agent's own numbers and the cache warning");
  assert.equal(ccKeyNow(), null, "a preview switches nothing");
  await shot(cx, "23-context-pending.png");
  await bar.getByRole("button", { name: "Apply" }).click();
  await until(async () => (await bar.getByRole("button", { name: "v2" }).count()) === 1 && /v2 in force/.test(await bar.innerText()), "v2 in force");
  assert.deepEqual(ccKeyNow(), ["claude.ai Fake Docs"], "Claude (the fake) persisted the folder's key through mcp_toggle");
  await post(`/api/v1/sessions/${cid}/prompt`, { text: "after v2" });
  await until(async () => (await api(page, `/sessions/${cid}`)).status === "idle" && (await api(page, `/sessions/${cid}`)).turns.length === 2, "a turn after v2, same session");
  // the system prompt row opens the prompt drawer; a line is added and applied (a restart on the same conversation)
  await cx.getByTestId("ledger-start").locator("[data-open=system_prompt]").first().click();
  await drawer.waitFor();
  await drawer.getByLabel("System prompt text").fill("Answer in French.");
  await drawer.getByRole("button", { name: "Add to pending" }).click();
  await cx.keyboard.press("Escape");
  await until(async () => /prompt \+1 line/.test(await bar.innerText()), "the prompt line is pending");
  await bar.getByRole("button", { name: "Apply" }).click();
  // a restart is committed when Claude's next init names the conversation it resumed
  await until(async () => /Waiting for Claude to confirm the conversation · v3/.test(await bar.innerText()), "v3 waits for the next prompt");
  await post(`/api/v1/sessions/${cid}/prompt`, { text: "after v3" });
  await until(async () => (await api(page, `/sessions/${cid}`)).status === "idle" && (await api(page, `/sessions/${cid}`)).turns.length === 3, "a turn after v3, same session");
  await until(async () => /v3 in force/.test(await bar.innerText()), "v3 in force once confirmed");
  await until(async () => (await cx.locator(".ot-v").count()) === 2, "two version horizons on the over-time chart");
  const sp = (v) => v.latest.categories.find((c) => c.id === "system_prompt").tokens;
  assert.ok(sp(await api(page, `/sessions/${cid}/context`)) > 5000, "the system prompt category grew");
  // the audits again with the bar and the horizons in place: nothing overlaps, nothing leaves its card, no grey
  let ea = await cx.evaluate(cxAudit);
  assert.deepEqual(ea.overlaps, [], "no two labels overlap with the versions in place");
  assert.deepEqual(ea.outside, [], "no text leaves its card with the versions in place");
  assert.deepEqual(ea.greys, [], "no grey fills with the versions in place");
  assert.deepEqual(ea.scrollers, [], "nothing scrolls with the versions in place");
  await shot(cx, "24-context-versions-marks.png");
  await bar.getByRole("button", { name: "All versions" }).click();
  await drawer.waitFor();
  assert.match(await drawer.innerText(), /How the session started[\s\S]*disabledMcpServers/, "the versions list with the folder's key");
  await cx.waitForTimeout(300);
  await shot(cx, "25-context-versions.png");
  await drawer.locator("li").filter({ hasText: "How the session started" }).getByRole("button", { name: "Bring back" }).click();
  await until(async () => /Waiting for Claude to confirm the conversation · v4/.test(await bar.innerText()), "v4 waits for the next prompt");
  assert.deepEqual(ccKeyNow(), [], "the folder's key is back to v1's servers (none off)");
  assert.equal(sp(await api(page, `/sessions/${cid}/context`)), 5000, "the system prompt is the agent's own again");
  await cx.keyboard.press("Escape");
  await drawer.waitFor({ state: "detached" });
  await post(`/api/v1/sessions/${cid}/prompt`, { text: "after v4" });
  await until(async () => /v4 in force/.test(await bar.innerText()), "v1 brought back as v4, confirmed");
  // light and dark at both sizes: the bar, the drawer and the horizons
  for (const [w, h, theme, name] of [[1280, 860, "dark", "26-context-drawer-dark-1280.png"], [1512, 900, "light", "27-context-drawer-1512.png"], [1512, 900, "dark", "28-context-versions-dark-1512.png"]]) {
    await cx.setViewportSize({ width: w, height: h });
    await cx.evaluate((t) => { try { localStorage.setItem("aura-theme", t); } catch { /* none */ } }, theme);
    await cx.reload({ waitUntil: "networkidle" });
    await bar.waitFor();
    await until(async () => (await cx.locator(".ot-v").count()) === 3, `three horizons at ${w}x${h} ${theme}`);
    ea = await cx.evaluate(cxAudit);
    assert.deepEqual([ea.overlaps, ea.outside, ea.greys, ea.scrollers], [[], [], [], []], `audit at ${w}x${h} ${theme}`);
    if (name.includes("versions")) await bar.getByRole("button", { name: "All versions" }).click();
    else await cx.getByTestId("ledger-mcp").locator("[data-open=mcp]").first().click();
    await drawer.waitFor();
    await cx.waitForTimeout(250);
    const clipped = await cx.evaluate(() => [...document.querySelectorAll("[data-testid=layer-drawer] .dr-row .nm, [data-testid=layer-drawer] .vt b")].filter((e) => e.scrollWidth > e.clientWidth + 1 && getComputedStyle(e).textOverflow !== "ellipsis").map((e) => e.textContent));
    assert.deepEqual(clipped, [], `nothing cut in the drawer at ${w}x${h} ${theme}`);
    await shot(cx, name);
    await cx.keyboard.press("Escape");
    await drawer.waitFor({ state: "detached" });
  }
  // the transcript carries each version as a horizon
  await page.evaluate((id) => { location.hash = `#/sessions/${id}`; }, cid);
  const cvEvents = (await api(page, `/sessions/${cid}/events`)).events.filter((e) => e.type === "context_version");
  assert.deepEqual(cvEvents.map((e) => e.n), [2, 3, 4], "the transcript carries v2, v3, v4");
  assert.ok(!JSON.stringify(cvEvents).includes("French"), "no prompt text in the transcript");
  // the transcript renders what is in view: the newest version, v1 brought back, as a horizon above the composer
  await until(async () => /Context v4[\s\S]*v1 brought back/.test((await page.locator(".sx-ver").last().innerText().catch(() => "")) || ""), "the v4 horizon in the transcript");
  await shot(page, "29-transcript-versions.png");
  step("the same Changes bar, drawers and versions in the session's right-panel Context tab, 1512 light and dark");
  await page.setViewportSize({ width: 1512, height: 900 });
  for (const theme of ["light", "dark"]) {
    await page.evaluate((id) => { location.hash = `#/sessions/${id}`; }, cid);
    await page.evaluate((t) => { try { localStorage.setItem("aura-theme", t); localStorage.setItem("aura-right-tab", "context"); } catch { /* none */ } }, theme);
    await page.reload({ waitUntil: "networkidle" });
    const tpanel = page.getByTestId("context-panel");
    await showSessionDetails(page);
    await tpanel.waitFor();
    const tbar = tpanel.getByTestId("edit-bar");
    await until(async () => /v4 in force/.test(await tbar.innerText()), `${theme}: the tab's bar says what is in force`);
    await until(async () => (await tpanel.locator(".ot-v").count()) === 3, `${theme}: three version horizons in the tab`);
    await page.waitForTimeout(250);
    await shot(page, `32-tab-changes-1512-${theme}.png`);
    await tpanel.locator(".cp-fr[data-open=mcp_all]").click();
    const tdrawer = page.getByTestId("layer-drawer");
    await tdrawer.waitFor();
    assert.match(await tdrawer.innerText(), /claude\.ai Fake Docs[\s\S]*plugin:fake:stdio/, `${theme}: the tab opens the MCP drawer`);
    await page.waitForTimeout(300);
    await shot(page, `33-tab-drawer-1512-${theme}.png`);
    await page.keyboard.press("Escape");
    await tdrawer.waitFor({ state: "detached" });
    await tbar.getByRole("button", { name: "v2" }).click();
    await tdrawer.waitFor();
    assert.match(await tdrawer.innerText(), /How the session started/);
    await page.waitForTimeout(300);
    await shot(page, `34-tab-versions-1512-${theme}.png`);
    await page.keyboard.press("Escape");
    await tdrawer.waitFor({ state: "detached" });
  }
  step("on a phone Escape closes the Context layer drawer and retains the staged edit in Details");
  await page.setViewportSize({ width: 390, height: 844 });
  {
    const sheet = page.getByRole("dialog", { name: "Session details" });
    await sheet.waitFor();
    const opener = sheet.locator(".cp-fr[data-open=mcp_all]");
    await opener.click();
    const drawer = sheet.getByTestId("layer-drawer");
    await drawer.getByRole("button", { name: "Switch off claude.ai Fake Docs" }).click();
    await page.keyboard.press("Escape");
    await drawer.waitFor({ state: "detached" });
    await sheet.waitFor();
    assert.ok(await opener.evaluate(el => el === document.activeElement), "focus returns to the layer row");
    const bar = sheet.getByTestId("edit-bar");
    assert.match(await bar.innerText(), /Pending −1 MCP/);
    await bar.getByRole("button", { name: "Discard" }).click();
    await page.keyboard.press("Escape");
    await sheet.waitFor({ state: "detached" });
  }
  step("the tab's Changes bar at a 1200 px window (the 394 px bar) and at 1280: three-digit versions, the busy labels, a long preview; the line wraps, the actions take their own row, nothing is clipped or overlaps, the whole line is in its title");
  {
    // versions up to v120 (copies of the last one, as if brought back again and again)
    const vf = path.join(cxHome, "sessions", cid, "context-versions.jsonl");
    const rows = fs.readFileSync(vf, "utf8").trim().split("\n");
    const last = JSON.parse(rows[rows.length - 1]);
    const more = [];
    for (let n = last.n + 1; n <= 120; n++) more.push(JSON.stringify({ ...last, n, reason: "restore", restored_from: 1 }));
    fs.appendFileSync(vf, more.join("\n") + "\n");
  }
  const tabBar = async (w, h) => {
    await page.setViewportSize({ width: w, height: h });
    await page.evaluate((id) => { location.hash = `#/sessions/${id}`; }, cid);
    await page.evaluate(() => { try { localStorage.setItem("aura-right-tab", "context"); localStorage.setItem("aura-theme", "light"); } catch { /* none */ } });
    await page.reload({ waitUntil: "networkidle" });
    const tpanel = page.getByTestId("context-panel");
    await showSessionDetails(page);
    await tpanel.waitFor();
    return tpanel;
  };
  // below 1280 the Context tab's panel is 440 px wide: 394 px inside it for the bar
  const narrow = 1200;
  const barSizes = [];
  for (const [w, h] of [[narrow, 900], [1280, 860]]) {
    const tpanel = await tabBar(w, h);
    const at = `${w}x${h}`;
    const tbar = tpanel.getByTestId("edit-bar");
    await until(async () => /v120 in force/.test(await tbar.innerText()), `${at}: v120 in force`);
    await tbar.scrollIntoViewIfNeeded();
    const checkBar = async (what) => {
      const a = await page.evaluate(barAudit);
      assert.deepEqual(a.clipped, [], `${at}, ${what}: nothing in the bar is clipped`);
      assert.deepEqual(a.outside, [], `${at}, ${what}: nothing leaves the bar or the panel`);
      assert.deepEqual(a.overlaps, [], `${at}, ${what}: nothing in the bar overlaps`);
      assert.ok(a.ownRow, `${at}, ${what}: the actions take their own row`);
      assert.equal(a.title, a.text, `${at}, ${what}: the whole line is in its title`);
      const ra = await page.evaluate(rpAudit);
      assert.deepEqual(ra.overlaps, [], `${at}, ${what}: no two texts overlap in the tab`);
      // the session strip at the top scrolls sideways by design (this server runs several sessions); the panel never does
      assert.deepEqual(ra.hscroll.filter((c) => c !== "sx-chs"), [], `${at}, ${what}: nothing in the panel scrolls sideways`);
      barSizes.push({ at, what, panel: a.width, barW: a.barWidth, barH: a.height, labels: a.labels.join(" ") });
      return a;
    };
    await checkBar("v120 in force");
    // a long pending change: three MCP servers off
    await tpanel.locator(".cp-fr[data-open=mcp_all]").click();
    const tdrawer = page.getByTestId("layer-drawer");
    await tdrawer.waitFor();
    for (const n of ["claude.ai Fake Docs", "plugin:fake:stdio", "needs-login"]) await tdrawer.getByRole("button", { name: new RegExp(`^Switch (off|on) ${n.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}$`) }).click();
    await page.keyboard.press("Escape");
    await tdrawer.waitFor({ state: "detached" });
    // the busy labels, held by the network
    let release;
    const held = new Promise((r) => { release = r; });
    await page.route("**/context/preview", async (route) => { await held; await route.continue(); });
    await tbar.getByRole("button", { name: "Preview" }).click();
    await tbar.getByRole("button", { name: "Previewing…" }).waitFor();
    await checkBar("Previewing…");
    release();
    await until(async () => /in context/.test(await tbar.innerText()), `${at}: the preview`);
    await page.unroute("**/context/preview");
    const pv = await checkBar("the long preview");
    assert.match(pv.text, /in context[\s\S]*on demand/, `${at}: the whole preview is readable`);
    if (w === narrow) { assert.ok(pv.barWidth <= 400, `${at}: the narrow bar (${pv.barWidth} px)`); await shot(page, "35-tab-bar-1200.png"); }
    let drop;
    const held2 = new Promise((r) => { drop = r; });
    await page.route("**/context/apply", async (route) => { await held2; await route.abort(); });
    await tbar.getByRole("button", { name: "Applying…" }).waitFor({ state: "detached" });
    await tbar.getByRole("button", { name: "Apply" }).click();
    await tbar.getByRole("button", { name: "Applying…" }).waitFor();
    await checkBar("Applying…");
    if (w === 1280) await shot(page, "36-tab-bar-1280-applying.png");
    drop();
    await until(async () => (await tbar.getByRole("button", { name: "Applying…" }).count()) === 0, `${at}: the held apply ends`);
    await page.unroute("**/context/apply");
    await tbar.getByRole("button", { name: "Discard" }).click();
    await until(async () => /Nothing pending/.test(await tbar.innerText()), `${at}: discarded`);
    // the aborted request is the browser's own console line
    for (let i = errors.length - 1; i >= 0; i--) if (/ERR_FAILED|Failed to load resource/.test(errors[i])) errors.splice(i, 1);
  }
  console.log("the tab's Changes bar:", JSON.stringify(barSizes));
  await page.evaluate(() => { try { localStorage.setItem("aura-right-tab", "details"); localStorage.setItem("aura-theme", "light"); } catch { /* none */ } });

  step("an edit whose restart (and its recovery) lose the conversation stops edits and turns; Reconcile brings the original conversation back and turns go on (fake Claude that ignores its first two --resume)");
  await closeSession(page, gid);
  await cx.goto(`${cxOrigin}/#/context/${gid}`, { waitUntil: "networkidle" });
  await cx.getByTestId("ledger-start").locator('[data-open="commands"]').click();
  const endedCommands = cx.getByTestId("layer-drawer");
  await endedCommands.getByText(/1 command · .* tokens/).waitFor();
  await endedCommands.getByRole("button", { name: /^git:check/ }).click();
  await endedCommands.getByLabel("Inventory detail").getByText("Check project files", { exact: true }).waitFor();
  await endedCommands.getByText(/current configured folders/).waitFor();
  await cx.goto("about:blank");
  await stopCurrent();
  const nrUser = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-user-"));
  current = await startAura({
    cwd: cxRepo,
    stub: ["claude"],
    env: { AURA_HOME: fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-home-")), HOME: nrUser, USERPROFILE: nrUser },
    args: ["--test-argv", `claude=${JSON.stringify([PY, path.join(root, "tests/fixtures/agent_claude.py"), "ctxnoresume2", ""])}`],
  });
  await page.goto(current.url, { waitUntil: "networkidle" });
  const nrOrigin = new URL(current.url).origin;
  const nid = await startOne("claude");
  await until(async () => (await api(page, `/sessions/${nid}/context`)).latest != null, "the breakdown after the first turn");
  const refused = await post(`/api/v1/sessions/${nid}/context/apply`, { mcp_off: [], mcp_on: [], append_prompt: "x" });
  assert.equal(refused.status, 409, `the apply is refused: ${JSON.stringify(refused.json)}`);
  // that refusal is the one expected console line (the browser logs a 409)
  const e409 = errors.findIndex((m) => /status of 409/.test(m));
  if (e409 >= 0) errors.splice(e409, 1);
  await cx.setViewportSize({ width: 1280, height: 860 });
  await cx.goto(`${nrOrigin}/#/context/${nid}`, { waitUntil: "networkidle" });
  await cx.evaluate(() => { try { localStorage.setItem("aura-theme", "light"); } catch { /* none */ } });
  await cx.reload({ waitUntil: "networkidle" });
  const nbar = cx.getByTestId("edit-bar");
  await until(async () => /Stopped: .*does not hold the conversation/.test(await nbar.innerText()), "the bar says edits are stopped and why");
  assert.equal(await nbar.getByRole("button", { name: "Apply" }).isDisabled(), true, "nothing applies while stopped");
  await shot(cx, "30-context-stopped.png");
  // no turn while the context is uncertain
  const noTurn = await post(`/api/v1/sessions/${nid}/prompt`, { text: "no" });
  assert.equal(noTurn.status, 409, "a prompt is refused while stopped");
  assert.match(noTurn.json.error, /uncertain/);
  const e409b = errors.findIndex((m) => /status of 409/.test(m));
  if (e409b >= 0) errors.splice(e409b, 1);
  await nbar.getByRole("button", { name: "Reconcile" }).click();
  await until(async () => /Waiting for Claude to confirm the conversation · v2/.test(await nbar.innerText()), "reconciled: v1 is back, waiting for the next prompt");
  const sid0 = (await api(page, `/sessions/${nid}/events`)).events.find((e) => e.type === "session_started").agent_session_id;
  await post(`/api/v1/sessions/${nid}/prompt`, { text: "after reconcile" });
  await until(async () => /Nothing pending · v2 in force/.test(await nbar.innerText()), "confirmed: v2 (v1 brought back) in force");
  const starts = (await api(page, `/sessions/${nid}/events`)).events.filter((e) => e.type === "session_started").map((e) => e.agent_session_id);
  assert.deepEqual([...new Set(starts)], [sid0], "the original conversation, before and after");
  const nver = (await api(page, `/sessions/${nid}/context/edit`)).versions.at(-1);
  assert.equal(nver.reason, "recover");
  // and the session goes on: another real prompt on the original conversation
  await post(`/api/v1/sessions/${nid}/prompt`, { text: "and on" });
  await until(async () => (await api(page, `/sessions/${nid}`)).status === "idle" && (await api(page, `/sessions/${nid}`)).turns.length === 3, "the turns go on");
  await shot(cx, "31-context-reconciled.png");

  step("many layers in the tab (fake Claude with 24 more MCP servers, memory files, skills, agents): the tab scrolls up and down, never sideways, nothing overlaps, at 1280x860 and 1200x700 (the 394 px bar)");
  await cx.goto("about:blank");
  await stopCurrent();
  const mUser = fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-user-"));
  current = await startAura({
    cwd: cxRepo,
    stub: ["claude"],
    env: { AURA_HOME: fs.mkdtempSync(path.join(os.tmpdir(), "aura-e2e-home-")), HOME: mUser, USERPROFILE: mUser },
    args: ["--test-argv", `claude=${JSON.stringify([PY, path.join(root, "tests/fixtures/agent_claude.py"), "ctxmany", ""])}`],
  });
  await page.goto(current.url, { waitUntil: "networkidle" });
  const mid = await startOne("claude");
  await until(async () => (await api(page, `/sessions/${mid}/context`)).latest != null, "the many-layer breakdown");
  // the tab folds its layers into rows (26 MCP servers are one row), so the window is also made short: 1200x700
  for (const [w, h] of [[1280, 860], [narrow, 700]]) {
    await page.setViewportSize({ width: w, height: h });
    await page.evaluate((id) => { location.hash = `#/sessions/${id}`; }, mid);
    await page.evaluate(() => { try { localStorage.setItem("aura-right-tab", "context"); } catch { /* none */ } });
    await page.reload({ waitUntil: "networkidle" });
    const tpanel = page.getByTestId("context-panel");
    await showSessionDetails(page);
    await tpanel.waitFor();
    await until(async () => /many-server-23/.test(await tpanel.innerText()) || (await tpanel.locator(".cp-fr[data-open=mcp_all]").count()) > 0, `${w}: the many layers`);
    await page.waitForTimeout(300);
    const at = `many layers, ${w}x${h}`;
    const ra = await page.evaluate(rpAudit);
    assert.deepEqual(ra.overlaps, [], `${at}: no two texts overlap`);
    assert.deepEqual(ra.outside, [], `${at}: no text leaves the panel`);
    assert.deepEqual(ra.hscroll, [], `${at}: nothing scrolls sideways`);
    const sc = await tpanel.evaluate((panel) => {
      const tab = panel.closest('[role="tabpanel"]');
      tab.scrollTop = tab.scrollHeight;
      const bottom = tab.scrollTop + tab.clientHeight;
      const reachedEnd = bottom >= tab.scrollHeight - 1 && panel.getBoundingClientRect().bottom <= tab.getBoundingClientRect().bottom + 1;
      const scrolled = tab.scrollTop;
      tab.scrollTop = 0;
      return { reachedEnd, scrolled, overflow: getComputedStyle(tab).overflowY };
    });
    assert.ok(sc.reachedEnd, `${at}: every layer is reachable (${JSON.stringify(sc)})`);
    assert.match(sc.overflow, /auto|scroll/, `${at}: the panel scrolls whenever the layers need more space`);
    if (h === 700) assert.ok(sc.scrolled > 0, `${at}: the shorter panel scrolled`);
    const ba = await page.evaluate(barAudit);
    assert.deepEqual([ba.clipped, ba.overlaps], [[], []], `${at}: the bar is whole`);
    console.log(`${at}:`, JSON.stringify(sc));
    if (w === 1280) await shot(page, "37-tab-many-layers-1280.png");
    else await shot(page, "38-tab-many-layers-1200.png");
  }
  await page.evaluate(() => { try { localStorage.setItem("aura-right-tab", "details"); } catch { /* none */ } });
  await cx.close();
  assert.deepEqual(cxErrors, [], "no console errors in the context window");

  assert.deepEqual(errors, [], "no console errors");
  console.log("E2E PASS: a.txt restored to 'one', new.txt removed, ended session readable after a restart, no console errors");
} catch (e) {
  await shot(page, "failure.png").catch(() => undefined);
  console.error("E2E FAIL:", e);
  process.exitCode = 1;
} finally {
  await browser.close();
  stopAura(current.child);
}

/** Runs in the Context window: inner scrollers, overlapping labels, text outside its card, grey fills, section rects. */
function cxAudit() {
  /* each card whose content (its texts and drawn shapes) leaves an empty band at its bottom of more than 160 px and
     more than 35% of the card */
  function cxEmpty() {
    const out = [];
    for (const card of document.querySelectorAll(".cx-page .cx-card")) {
      const c = card.getBoundingClientRect();
      let bottom = c.top;
      const w = document.createTreeWalker(card, NodeFilter.SHOW_TEXT);
      for (let n = w.nextNode(); n; n = w.nextNode()) {
        if (!(n.nodeValue || "").trim()) continue;
        const r = document.createRange();
        r.selectNodeContents(n);
        for (const b of r.getClientRects()) if (b.width >= 1) bottom = Math.max(bottom, Math.min(b.bottom, c.bottom));
      }
      for (const e of card.querySelectorAll("svg rect, svg path, svg line, svg polygon")) {
        if (e.closest("defs")) continue;
        const b = e.getBoundingClientRect();
        if (b.width >= 1 && b.height >= 1) bottom = Math.max(bottom, Math.min(b.bottom, c.bottom));
      }
      const empty = c.bottom - 10 - bottom;
      if (empty > 160 && empty > 0.35 * c.height) out.push(`${card.getAttribute("aria-label")} ${Math.round(empty)}px of ${Math.round(c.height)}`);
    }
    return out;
  }
  const page = document.querySelector(".cx-page");
  const items = [];
  const clip = (b, el) => {
    for (let e = el; e && e !== page; e = e.parentElement) {
      if (e instanceof SVGElement && e.tagName !== "svg") continue;
      const cs = getComputedStyle(e);
      if (cs.overflowX !== "visible" || cs.overflowY !== "visible") {
        const c = e.getBoundingClientRect();
        b = { x: Math.max(b.x, c.left), y: Math.max(b.y, c.top), r: Math.min(b.r, c.right), b: Math.min(b.b, c.bottom) };
      }
    }
    return b;
  };
  for (const t of page.querySelectorAll("svg text")) {
    const s = (t.textContent || "").trim();
    const b = t.getBoundingClientRect();
    if (s && b.width > 0) items.push({ s, el: t, b: clip({ x: b.left, y: b.top, r: b.right, b: b.bottom }, t) });
  }
  const w = document.createTreeWalker(page, NodeFilter.SHOW_TEXT);
  for (let n = w.nextNode(); n; n = w.nextNode()) {
    const s = (n.nodeValue || "").trim();
    if (!s || n.parentElement.closest("svg")) continue;
    const r = document.createRange();
    r.selectNodeContents(n);
    for (const b of r.getClientRects()) if (b.width >= 1) items.push({ s, el: n.parentElement, b: clip({ x: b.left, y: b.top, r: b.right, b: b.bottom }, n.parentElement) });
  }
  const vis = items.filter((it) => it.b.r - it.b.x >= 1 && it.b.b - it.b.y >= 1 && getComputedStyle(it.el).visibility !== "hidden");
  const overlaps = [];
  for (let i = 0; i < vis.length; i++) for (let j = i + 1; j < vis.length; j++) {
    if (vis[i].el === vis[j].el) continue;
    const a = vis[i].b, c = vis[j].b;
    if (Math.min(a.r, c.r) - Math.max(a.x, c.x) > 1 && Math.min(a.b, c.b) - Math.max(a.y, c.y) > 1) overlaps.push(`${vis[i].s} × ${vis[j].s}`);
  }
  const outside = vis.filter((it) => {
    const c = (it.el.closest(".cx-card, .cx-hdr, .cx-tile, .cs-foot") || page).getBoundingClientRect();
    return it.b.x < c.left - 1 || it.b.r > c.right + 1 || it.b.y < c.top - 1 || it.b.b > c.bottom + 1;
  }).map((it) => it.s);
  const scrollers = [document.documentElement, ...page.querySelectorAll("*")].filter((e) => e.scrollHeight > e.clientHeight + 1 && (e === document.documentElement || ["auto", "scroll"].includes(getComputedStyle(e).overflowY))).map((e) => `${e.className || e.tagName} ${e.scrollHeight}>${e.clientHeight}`);
  // a grey fill: a neutral colour (r≈g≈b) visibly off the card's own background, on anything larger than a dot; the
  // shared billing chip (components/ui Chip) is the app's own and not the page's to change
  const cv = document.createElement("canvas"); cv.width = cv.height = 1;
  const g = cv.getContext("2d", { willReadFrequently: true });
  const rgba = (col) => { g.clearRect(0, 0, 1, 1); g.fillStyle = "#000"; g.fillStyle = col; g.fillRect(0, 0, 1, 1); return g.getImageData(0, 0, 1, 1).data; };
  // the cards are transparent in the new design: what a grey is measured against is the first opaque background behind one
  const behind = (el) => { for (let e = el; e; e = e.parentElement) { const c = getComputedStyle(e).backgroundColor; if (rgba(c)[3] > 0) return c; } return "#fff"; };
  const panel = rgba(behind(page.querySelector(".cx-card")));
  const grey = (col) => { if (!col || col === "none" || col.startsWith("url(")) return false; const [r, gg, b, a] = rgba(col); return a >= 13 && Math.max(r, gg, b) - Math.min(r, gg, b) < 18 && Math.abs(r - panel[0]) + Math.abs(gg - panel[1]) + Math.abs(b - panel[2]) > 30; };
  const greys = [];
  for (const e of page.querySelectorAll("*")) {
    // the shared billing chip, the official brand logos (a mono logo is a mask filled with the text colour) and the dark
    // chrome band (the app's own top band) are not the page's to change
    if (e.closest(".chip, .cx-strip, .bi")) continue;
    const b = e.getBoundingClientRect();
    if (b.width * b.height <= 300) continue;
    // the design draws meter tracks and progress bars as thin neutral greys on purpose: a track at most 8px tall (or 8px
    // wide for a vertical bar) is exempt, anything thicker is a grey block and still flagged
    if (Math.min(b.width, b.height) <= 8) continue;
    const cs = getComputedStyle(e);
    if (e instanceof SVGElement ? ["rect", "polygon", "path"].includes(e.tagName) && grey(cs.fill) : grey(cs.backgroundColor)) greys.push(e.getAttribute("class") || e.tagName);
  }
  const sec = {};
  // the regions every agent shares; inside the side, each panel is sized to what the agent reports
  for (const [k, sel] of Object.entries({ strip: ".cx-strip", hdr: ".cx-hdr", core: ".cx-core", side: ".cx-side", foot: ".cs-foot" })) {
    const b = document.querySelector(sel).getBoundingClientRect();
    sec[k] = [Math.round(b.x), Math.round(b.y), Math.round(b.width), Math.round(b.height)];
  }
  return { scrollers, overlaps: [...new Set(overlaps)], outside: [...new Set(outside)], greys: [...new Set(greys)], sec, texts: vis.length, empty: cxEmpty() };
}

/** Runs in the session screen with the Context tab open: the tab's Changes bar. Clipped parts (a label, the line, a
 *  button), parts outside the bar or the panel, overlapping parts, whether the actions sit on a row below the line, the
 *  line's title against its text. */
function barAudit() {
  const bar = document.querySelector("[data-testid=context-panel] [data-testid=edit-bar]");
  const pr = document.querySelector("[data-testid=readout]").getBoundingClientRect(), b = bar.getBoundingClientRect();
  const parts = [...bar.querySelectorAll(".lab, .tx, button")].filter((e) => e.getBoundingClientRect().width > 0);
  const name = (e) => (e.textContent || "").trim().slice(0, 40);
  const clipped = parts.filter((e) => e.scrollWidth > e.clientWidth + 1 || e.scrollHeight > e.clientHeight + 1).map(name);
  const outside = parts.filter((e) => { const r = e.getBoundingClientRect(); return r.left < Math.max(pr.left, b.left) - 1 || r.right > Math.min(pr.right, b.right) + 1 || r.top < b.top - 1 || r.bottom > b.bottom + 1; }).map(name);
  const overlaps = [];
  for (let i = 0; i < parts.length; i++) for (let j = i + 1; j < parts.length; j++) {
    if (parts[i].contains(parts[j]) || parts[j].contains(parts[i])) continue;
    const x = parts[i].getBoundingClientRect(), y = parts[j].getBoundingClientRect();
    if (Math.min(x.right, y.right) - Math.max(x.left, y.left) > 1 && Math.min(x.bottom, y.bottom) - Math.max(x.top, y.top) > 1) overlaps.push(`${name(parts[i])} × ${name(parts[j])}`);
  }
  const tx = bar.querySelector(".tx"), btns = [...bar.querySelectorAll("button")];
  return {
    clipped, outside, overlaps, title: tx.title, text: tx.textContent,
    ownRow: btns.every((e) => e.getBoundingClientRect().top >= tx.getBoundingClientRect().bottom - 1),
    width: Math.round(pr.width), barWidth: Math.round(b.width), height: Math.round(b.height), labels: btns.map((e) => e.textContent),
  };
}

/** Runs in the session screen with the Context tab open: overlapping texts, text outside the panel, grey fills, sideways
 *  scrollers, the panel vs the transcript column (top, bottom), whether the panel covers the stage, the empty band at
 *  the panel's bottom, the widths. */
function rpAudit() {
  const ro = document.querySelector("[data-testid=readout]"), st = document.querySelector(".sx-stage");
  const pr = ro.getBoundingClientRect(), sr = st.getBoundingClientRect();
  const items = [];
  const w = document.createTreeWalker(ro, NodeFilter.SHOW_TEXT);
  for (let n = w.nextNode(); n; n = w.nextNode()) {
    const s = (n.nodeValue || "").trim();
    if (!s) continue;
    const r = document.createRange();
    r.selectNodeContents(n);
    for (const b of r.getClientRects()) if (b.width >= 1) items.push({ s, el: n.parentElement, b });
  }
  const vis = items.map((it) => {
    let b = { x: it.b.left, y: it.b.top, r: it.b.right, bt: it.b.bottom };
    for (let e = it.el; e && e !== ro.parentElement; e = e.parentElement) {
      if (e instanceof SVGElement && e.tagName !== "svg") continue;
      const cs = getComputedStyle(e);
      if (cs.overflowX !== "visible" || cs.overflowY !== "visible") { const c = e.getBoundingClientRect(); b = { x: Math.max(b.x, c.left), y: Math.max(b.y, c.top), r: Math.min(b.r, c.right), bt: Math.min(b.bt, c.bottom) }; }
    }
    return { ...it, v: b };
  }).filter((it) => it.v.r - it.v.x >= 1 && it.v.bt - it.v.y >= 1);
  const overlaps = [];
  for (let i = 0; i < vis.length; i++) for (let j = i + 1; j < vis.length; j++) {
    if (vis[i].el === vis[j].el || vis[i].el.contains(vis[j].el) || vis[j].el.contains(vis[i].el)) continue;
    const a = vis[i].v, c = vis[j].v;
    if (Math.min(a.r, c.r) - Math.max(a.x, c.x) > 1 && Math.min(a.bt, c.bt) - Math.max(a.y, c.y) > 1) overlaps.push(`${vis[i].s} × ${vis[j].s}`);
  }
  const outside = vis.filter((it) => it.v.x < pr.left - 1 || it.v.r > pr.right + 1 || it.v.y < pr.top - 1 || it.v.bt > pr.bottom + 1).map((it) => it.s);
  const hscroll = [document.documentElement, ...document.querySelectorAll(".sx *")].filter((e) => e.scrollWidth > e.clientWidth + 1 && (e === document.documentElement || ["auto", "scroll"].includes(getComputedStyle(e).overflowX))).map((e) => `${e.className || e.tagName}`);
  const cv = document.createElement("canvas"); cv.width = cv.height = 1;
  const g = cv.getContext("2d", { willReadFrequently: true });
  const rgba = (col) => { g.clearRect(0, 0, 1, 1); g.fillStyle = "#000"; g.fillStyle = col; g.fillRect(0, 0, 1, 1); return g.getImageData(0, 0, 1, 1).data; };
  const bg = rgba(getComputedStyle(ro).backgroundColor);
  const grey = (col) => { if (!col || col === "none" || col.startsWith("url(")) return false; const [r, gg, b, a] = rgba(col); return a >= 13 && Math.max(r, gg, b) - Math.min(r, gg, b) < 18 && Math.abs(r - bg[0]) + Math.abs(gg - bg[1]) + Math.abs(b - bg[2]) > 30; };
  const greys = [];
  for (const e of ro.querySelectorAll("*")) {
    if (e.closest(".chip, .bi")) continue;
    const b = e.getBoundingClientRect();
    if (b.width * b.height <= 300) continue;
    // the design draws meter tracks and progress bars as thin neutral greys on purpose: a track at most 8px tall (or 8px
    // wide for a vertical bar) is exempt, anything thicker is a grey block and still flagged
    if (Math.min(b.width, b.height) <= 8) continue;
    const cs = getComputedStyle(e);
    if (e instanceof SVGElement ? ["rect", "polygon", "path"].includes(e.tagName) && grey(cs.fill) : grey(cs.backgroundColor)) greys.push(e.getAttribute("class") || e.tagName);
  }
  const tp = ro.querySelector("[role=tabpanel]"), tr = tp.getBoundingClientRect();
  let bottom = tr.top;
  for (const e of tp.querySelectorAll("*")) { const b = e.getBoundingClientRect(); if (b.width >= 1 && b.height >= 1 && (e.childElementCount === 0 || e.tagName === "svg")) bottom = Math.max(bottom, Math.min(b.bottom, tr.bottom)); }
  return {
    overlaps: [...new Set(overlaps)], outside: [...new Set(outside)], greys: [...new Set(greys)], hscroll,
    panes: { top: Math.abs(pr.top - sr.top), bottom: Math.abs(pr.bottom - sr.bottom) },
    coverComposer: pr.left < sr.right - 1 && pr.right > sr.left + 1,
    emptyBottom: Math.round(tr.bottom - bottom), width: Math.round(pr.width), stageW: Math.round(sr.width), scrolls: tp.scrollHeight - tp.clientHeight, scrollY: getComputedStyle(tp).overflowY,
    rail: document.querySelector(".sx-rail") ? "open" : document.querySelector(".sx-rail-tab") ? "folded" : "none",
  };
}

