// Compare `partita cache inspect --json` with Claude Code's own OpenTelemetry api_request events
// for the same session. Headless: `partita web` is driven over its HTTP API, no browser.
//
//   PARTITA_BIN=<partita> OTEL_PORT=<free port> node scripts/otel-cache-check.mjs [--out <dir>] [--route <id>]
//
// Writes under <out> (default: a fresh dir in $TMPDIR): otel-raw.jsonl (raw OTLP bodies, contains
// identity attributes, do not commit), inspect.json, events.json, report.md (redacted table).
import { spawn, execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import http from "node:http";
import { startReceiver } from "./otel-receiver.mjs";

const arg = (n, d) => { const i = process.argv.indexOf(n); return i > 0 ? process.argv[i + 1] : d; };
const bin = process.env.PARTITA_BIN;
const port = Number(process.env.OTEL_PORT);
if (!bin || !port) throw new Error("set PARTITA_BIN and OTEL_PORT");
const route = arg("--route", "claude-sonnet-5");
const tmp = fs.realpathSync(process.env.TMPDIR || os.tmpdir());
const out = arg("--out", fs.mkdtempSync(path.join(tmp, "otel-check-out-")));
fs.mkdirSync(out, { recursive: true });
const home = fs.mkdtempSync(path.join(tmp, "otel-check-home-"));
const work = fs.mkdtempSync(path.join(tmp, "otel-check-work-"));
const raw = path.join(out, "otel-raw.jsonl");
fs.writeFileSync(raw, "");
const git = (...a) => execFileSync("git", ["-C", work, "-c", "user.name=t", "-c", "user.email=t@t", ...a]);
git("init", "-q");
fs.writeFileSync(path.join(work, "notes.txt"), "alpha\nbravo\ncharlie\n");
git("add", "."); git("commit", "-qm", "init");

const receiver = await startReceiver(port, raw);
const env = {
  ...process.env, AURA_HOME: home, AURA_CODEX_RATE_LIMITS: "off",
  CLAUDE_CODE_ENABLE_TELEMETRY: "1", OTEL_LOGS_EXPORTER: "otlp",
  OTEL_EXPORTER_OTLP_PROTOCOL: "http/json",
  OTEL_EXPORTER_OTLP_LOGS_ENDPOINT: `http://127.0.0.1:${port}/v1/logs`,
  OTEL_LOGS_EXPORT_INTERVAL: "1000",
};
delete env.OTEL_LOG_USER_PROMPTS;

const server = spawn(bin, ["web", "--port", "0", "--cwd", work], { env, stdio: ["ignore", "pipe", "pipe"] });
const url = await new Promise((resolve, reject) => {
  let buf = "";
  server.stdout.on("data", (d) => { buf += d; const m = buf.match(/^(http:\/\/127\.0\.0\.1:\d+)\/\?t=([0-9a-f]{64})\n/); if (m) resolve({ base: m[1], token: m[2] }); });
  server.on("exit", (c) => reject(new Error(`partita exited ${c}`)));
  setTimeout(() => reject(new Error("no link in 20 s")), 20000);
});
const call = (method, p, body, cookie) => new Promise((resolve, reject) => {
  const u = new URL(url.base + p);
  const data = body ? JSON.stringify(body) : undefined;
  const r = http.request(u, { method, headers: { Origin: url.base, "X-Aura": "1", ...(cookie ? { Cookie: cookie } : {}), ...(data ? { "Content-Type": "application/json", "Content-Length": Buffer.byteLength(data) } : {}) } }, (res) => {
    let s = ""; res.on("data", (c) => (s += c)); res.on("end", () => resolve({ status: res.statusCode, headers: res.headers, body: s }));
  });
  r.on("error", reject); if (data) r.write(data); r.end();
});
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let cookie;
{
  const r = await call("GET", `/?t=${url.token}`);
  cookie = r.headers["set-cookie"].map((c) => c.split(";")[0]).join("; ");
}
const api = async (m, p, b) => { const r = await call(m, `/api/v1${p}`, b, cookie); return JSON.parse(r.body || "null"); };

let sid;
const summary = { route, turns: [] };
try {
  const s = await api("POST", "/sessions", { agent: "claude", route, cwd: work, permission: "bypass" });
  if (!s?.id) throw new Error("create failed: " + JSON.stringify(s));
  sid = s.id;
  const prompts = [
    "Read notes.txt and say how many lines it has. Do not change anything.",
    "Append a fourth line 'delta' to notes.txt using your edit tool, then say done.",
    "What are the lines of notes.txt now? Reply in one sentence.",
  ];
  for (let i = 0; i < prompts.length; i++) {
    const t0 = Date.now();
    await api("POST", `/sessions/${sid}/prompt`, { text: prompts[i] });
    for (;;) {
      const d = await api("GET", `/sessions/${sid}`);
      if (d.status === "idle" && d.turns.length === i + 1) break;
      if (["done", "exited"].includes(d.status)) throw new Error("session ended early");
      if (Date.now() - t0 > 240000) throw new Error("turn timed out");
      await sleep(300);
    }
    summary.turns.push({ prompt: prompts[i], seconds: (Date.now() - t0) / 1000 });
    console.log("turn", i + 1, "done");
  }
  fs.writeFileSync(path.join(out, "events.json"), JSON.stringify(await api("GET", `/sessions/${sid}/events`)));
  await api("POST", `/sessions/${sid}/close`);
  await sleep(6000); // let the exporter flush
} finally {
  try { process.kill(server.pid, "SIGTERM"); } catch { /* gone */ }
  receiver.close();
}
const inspect = execFileSync(bin, ["cache", "inspect", sid, "--json"], { env, encoding: "utf8", maxBuffer: 1 << 26 });
fs.writeFileSync(path.join(out, "inspect.json"), inspect);
fs.writeFileSync(path.join(out, "summary.json"), JSON.stringify({ sid, ...summary }, null, 1));
console.log(JSON.stringify({ out, sid, home, work }));
try { execFileSync("node", [new URL("./otel-cache-compare.mjs", import.meta.url).pathname, out], { stdio: "inherit" }); } catch (e) { process.exitCode = e.status ?? 1; }
