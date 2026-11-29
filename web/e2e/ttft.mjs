// Time from Send to the first token, headless: the REAL `muster web --port 0` (MUSTER_TIMING=1, so the
// server writes its phase marks on stderr), a page on its printed link, and in that page the same
// calls the app makes: POST /sessions, a pause while "he types", POST /sessions/{id}/prompt, then the
// first `chunk` event on the WebSocket. Per run it reports the client times and the server's phases.
//   TTFT_AGENT   claude | codex | grok (default claude)
//   TTFT_REAL    1 = the installed agent on a real route (no --test-argv); else the fake agent
//   TTFT_ROUTE   the route (default: haiku-5.5 / gpt-6-astra / grok-4.7)
//   TTFT_DELAY   ms between the session's create and its prompt (default 0)
//   TTFT_RUNS    sessions to time on one server (default 3; a real run should use 1)
//   TTFT_PROMPT  default "say ok"
//   TTFT_CWD     the sessions' folder (default: a fresh git repo in the temp dir)
//   TTFT_OUT     write the JSON here too
//   MUSTER_HOME    passed through (a real run: a COPY of ~/.muster)
// Usage: cargo build -p muster && node web/e2e/ttft.mjs        (MUSTER_BIN=<binary> picks another build)
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { launch, startMuster, stopMuster, git, root, PY } from "./lib.mjs";

const AGENT = process.env.TTFT_AGENT || "claude";
const REAL = process.env.TTFT_REAL === "1";
const ROUTE = process.env.TTFT_ROUTE || { claude: "haiku-5.5", codex: "gpt-6-astra", grok: "grok-4.7" }[AGENT];
const DELAY = Number(process.env.TTFT_DELAY || 0);
const RUNS = Number(process.env.TTFT_RUNS || 3);
const PROMPT = process.env.TTFT_PROMPT || "say ok";
const fx = (n) => path.join(root, "tests/fixtures", n);
const FAKE = {
  claude: [PY, fx("agent_claude.py"), "real", "", "claude-haiku-5-5"],
  codex: [PY, fx("agent_codex.py"), "turn"],
  grok: [PY, fx("agent_acp.py"), "turn", "", "grok-4.7"],
};

let cwd = process.env.TTFT_CWD;
if (!cwd) {
  cwd = fs.mkdtempSync(path.join(os.tmpdir(), "muster-ttft-repo-"));
  git(cwd, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(cwd, "a.txt"), "one\n");
  git(cwd, "add", "-A");
  git(cwd, "commit", "-q", "-m", "init");
}
const home = process.env.MUSTER_HOME || fs.mkdtempSync(path.join(os.tmpdir(), "muster-ttft-home-"));
const args = REAL ? [] : ["--test-argv", `${AGENT}=${JSON.stringify(FAKE[AGENT])}`];
const muster = await startMuster({
  cwd, stub: REAL ? [] : [AGENT], args,
  env: { MUSTER_HOME: home, MUSTER_TIMING: "1" },
});
const marks = [];
let buf = "";
muster.child.stderr.on("data", (d) => {
  buf += d;
  let i;
  while ((i = buf.indexOf("\n")) >= 0) {
    const line = buf.slice(0, i);
    buf = buf.slice(i + 1);
    const m = line.match(/^muster-timing (\d+(?:\.\d+)?) (\S+) (.+)$/);
    if (m) marks.push({ t: Number(m[1]), session: m[2], phase: m[3] });
  }
});

const { browser, page } = await launch();
const runs = [];
try {
  await page.goto(muster.url, { waitUntil: "networkidle" });
  for (let n = 0; n < RUNS; n++) {
    const r = await page.evaluate(async ({ agent, route, delay, prompt, cwd }) => {
      const now = () => performance.timeOrigin + performance.now();
      const ws = new WebSocket(`ws://${location.host}/ws`);
      await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = no; });
      const seen = [];
      let sid = null;
      ws.onmessage = (m) => {
        const t = now();
        const d = JSON.parse(m.data);
        if (d.type === "event" && (!sid || d.session === sid)) seen.push({ t, session: d.session, type: d.event.type, role: d.event.role });
      };
      const post = async (p, b) => {
        const r = await fetch(`/api/v1${p}`, { method: "POST", headers: { "Content-Type": "application/json", "X-Muster": "1" }, body: JSON.stringify(b) });
        const j = await r.json();
        if (!r.ok) throw new Error(`${p}: ${r.status} ${JSON.stringify(j)}`);
        return j;
      };
      const t_create = now();
      const c = await post("/sessions", { agent, route, cwd, permission: "bypass" });
      sid = c.id;
      const t_created = now();
      if (delay) await new Promise((ok) => setTimeout(ok, delay));
      const t_send = now();
      await post(`/sessions/${sid}/prompt`, { text: prompt });
      const t_sent = now();
      const mine = () => seen.filter((e) => e.session === sid);
      const t0 = now();
      while (!mine().some((e) => e.type === "turn_end" || e.type === "error" || e.type === "exited")) {
        if (now() - t0 > 120000) break;
        await new Promise((ok) => setTimeout(ok, 20));
      }
      const first = mine().find((e) => e.type === "chunk");
      const thought = mine().find((e) => e.type === "chunk" && e.role === "thought");
      const text = mine().find((e) => e.type === "chunk" && e.role === "agent");
      const end = mine().find((e) => e.type === "turn_end");
      const err = mine().find((e) => e.type === "error");
      await post(`/sessions/${sid}/close`, {});
      ws.close();
      return { sid, t_create, t_created, t_send, t_sent, t_first: first?.t ?? null, t_thought: thought?.t ?? null, t_text: text?.t ?? null, chunks: mine().filter((e) => e.type === "chunk").length, t_end: end?.t ?? null, error: err ? true : false, types: [...new Set(mine().map((e) => e.type))] };
    }, { agent: AGENT, route: ROUTE, delay: DELAY, prompt: PROMPT, cwd });
    runs.push(r);
    await new Promise((ok) => setTimeout(ok, 500));
  }
} finally {
  await browser.close();
  stopMuster(muster.child);
}
await new Promise((ok) => setTimeout(ok, 300));

const r1 = (x) => (x == null ? null : Math.round(x));
const out = runs.map((r) => {
  const m = marks.filter((x) => x.session === r.sid);
  const at = (phase) => m.find((x) => x.phase === phase)?.t ?? null;
  const since = (t, base) => (t == null || base == null ? null : r1(t - base));
  const phases = {};
  for (const x of m) if (!(x.phase in phases)) phases[x.phase] = since(x.t, r.t_create);
  return {
    session: r.sid,
    agent: AGENT, route: ROUTE, real: REAL, delay_ms: DELAY, error: r.error, types: r.types,
    create_reply_ms: since(r.t_created, r.t_create),
    ready_after_create_ms: since(at("open.ready"), r.t_create),
    send_to_first_chunk_ms: since(r.t_first, r.t_send),
    send_to_first_thought_ms: since(r.t_thought, r.t_send),
    send_to_first_text_ms: since(r.t_text, r.t_send),
    chunks: r.chunks,
    send_to_user_frame_ms: since(m.find((x) => x.phase.startsWith("write:") && /user|session\/prompt|turn\/start/.test(x.phase) && x.t >= r.t_send - 5)?.t, r.t_send),
    user_frame_to_first_chunk_ms: (() => {
      const w = m.find((x) => x.phase.startsWith("write:") && /user|session\/prompt|turn\/start/.test(x.phase) && x.t >= r.t_send - 5);
      return w && r.t_first ? r1(r.t_first - w.t) : null;
    })(),
    send_to_turn_end_ms: since(r.t_end, r.t_send),
    phases_ms_since_create: phases,
  };
});
const json = JSON.stringify(out, null, 2);
console.log(json);
if (process.env.TTFT_OUT) fs.writeFileSync(process.env.TTFT_OUT, json);
