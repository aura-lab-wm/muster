// Headless E2E verification of the new Muster Projects ("+ Add project") feature against the real `muster web` server.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import assert from "node:assert/strict";
import { launch, startMuster, stopMuster, api, until } from "./lib.mjs";

const projA = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "muster-proj-a-")));
const userHome = fs.realpathSync.native(fs.mkdtempSync(path.join(os.tmpdir(), "muster-proj-user-")));
const home = path.join(userHome, ".muster");
fs.mkdirSync(home, { recursive: true });
const labDir = path.join(userHome, "CSCI680-deck14-class/visible-cache-student");
fs.mkdirSync(labDir, { recursive: true });

const muster = await startMuster({
  cwd: projA,
  stub: ["claude", "codex"],
  env: { MUSTER_HOME: home, HOME: userHome, USERPROFILE: userHome },
});
const { browser, page, errors } = await launch();
try {
  await page.goto(muster.url, { waitUntil: "networkidle" });
  const newBtn = page.getByRole("button", { name: /New session/ });
  if (await newBtn.count()) await newBtn.first().click();

  // 1. Wait for Start screen hydration, then click "+ Add project" pill on the Start canvas
  await page.getByRole("button", { name: "Working folder" }).waitFor();
  await page.getByRole("button", { name: "Add project" }).click();
  await page.locator("#project-path").fill("~/CSCI680-deck14-class/visible-cache-student");
  await page.locator("#project-name").fill("CSCI 680 Cache Lab");
  await page.getByRole("button", { name: "Save project" }).click();

  // 2. Verify active project badge appears & backend persisted it in projects.json
  await page.getByTestId("active-project-badge").waitFor();
  assert.equal(await page.getByTestId("active-project-badge").innerText(), "CSCI 680 Cache Lab");
  const serverList = await api(page, "/projects");
  assert.equal(serverList.projects.length, 1);
  assert.equal(serverList.projects[0].name, "CSCI 680 Cache Lab");

  // 3. Reload the page and verify bootstrap restores the saved project and dropdown lists it
  await page.reload({ waitUntil: "networkidle" });
  await page.getByRole("button", { name: "Working folder" }).click();
  const group = page.getByRole("group", { name: "Projects" });
  await group.getByText("CSCI 680 Cache Lab").waitFor();
  await page.screenshot({ path: "/tmp/muster_add_project_proof.png", fullPage: false });

  // 4. Remove the project and verify empty list
  await page.getByRole("button", { name: "Remove project CSCI 680 Cache Lab" }).click();
  await until(async () => (await api(page, "/projects")).projects.length === 0, "project removed");
  assert.equal(errors.length, 0, `browser errors: ${errors.join("; ")}`);
  console.log("PROJECTS E2E PASS -> /tmp/muster_add_project_proof.png");
} finally {
  await browser.close();
  await stopMuster(muster);
}
