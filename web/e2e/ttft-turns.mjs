// The work-tree snapshot of EVERY prompt of a session, headless: the REAL `muster web --port 0`
// (MUSTER_TIMING=1), the fake agents of ttft.mjs, and in a page the calls the app makes: per session,
// TURNS_PROMPTS prompts, each sent once the turn before it has ended. ttft.mjs times one prompt per
// session; this times the ones after it too, and the sessions after a server's first.
// A server's first snapshot of a folder reads every file (cold); later ones read again only what
// changed since (warm, the stat cache). TURNS_SERVERS servers start one after another: each gives
// one cold prompt. Per prompt it reports the server's phases:
//   snapshot_ms        turn.begin -> turn.snapshot (the snapshot taken before the turn)
//   dispatch_ms        the POST of the prompt -> the frame written to the agent
//   end_snapshot_ms    turn.end (the agent's turn end, in the server) -> the turn_end event in the
//                      page: mostly the snapshot taken at the end of the turn
//   TURNS_AGENT     claude | codex | grok (default claude)
//   TURNS_CWD       the sessions' folder (default: a fresh git repo in the temp dir)
//   TURNS_SERVERS   servers, one after another (default 3)
//   TURNS_SESSIONS  sessions per server, one after another (default 2)
//   TURNS_PROMPTS   prompts per session (default 4)
//   TURNS_OUT       write the JSON here too
// Usage: cargo build -p muster && node web/e2e/ttft-turns.mjs     (MUSTER_BIN=<binary> picks another build)
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { launch, startMuster, stopMuster, git, root, PY } from "./lib.mjs";

const AGENT = process.env.TURNS_AGENT || "claude";
const ROUTE = { claude: "haiku-5.5", codex: "gpt-6-astra", grok: "grok-4.7" }[AGENT];
const SERVERS = Number(process.env.TURNS_SERVERS || 3);
const SESSIONS = Number(process.env.TURNS_SESSIONS || 2);
const PROMPTS = Number(process.env.TURNS_PROMPTS || 4);
const fx = (n) => path.join(root, "tests/fixtures", n);
const FAKE = {
  claude: [PY, fx("agent_claude.py"), "real", "", "claude-haiku-5-5"],
  codex: [PY, fx("agent_codex.py"), "turn"],
  grok: [PY, fx("agent_acp.py"), "turn", "", "grok-4.7"],
};

let cwd = process.env.TURNS_CWD;
if (!cwd) {
  cwd = fs.mkdtempSync(path.join(os.tmpdir(), "muster-turns-repo-"));
  git(cwd, "init", "-q", "-b", "main");
  fs.writeFileSync(path.join(cwd, "a.txt"), "one\n");
  git(cwd, "add", "-A");
  git(cwd, "commit", "-q", "-m", "init");
}

const out = [];
for (let server = 0; server < SERVERS; server++) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "muster-turns-home-"));
  const muster = await startMuster({
    cwd, stub: [AGENT], args: ["--test-argv", `${AGENT}=${JSON.stringify(FAKE[AGENT])}`],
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
    for (let s = 0; s < SESSIONS; s++) {
      runs.push(await page.evaluate(async ({ agent, route, cwd, prompts }) => {
        const now = () => performance.timeOrigin + performance.now();
        const ws = new WebSocket(`ws://${location.host}/ws`);
        await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = no; });
        const ends = [];
        let sid = null;
        ws.onmessage = (m) => {
          const t = now();
          const d = JSON.parse(m.data);
          if (d.type === "event" && d.session === sid && ["turn_end", "error", "exited"].includes(d.event.type)) ends.push({ t, type: d.event.type });
        };
        const post = async (p, b) => {
          const r = await fetch(`/api/v1${p}`, { method: "POST", headers: { "Content-Type": "application/json", "X-Muster": "1" }, body: JSON.stringify(b) });
          const j = await r.json();
          if (!r.ok) throw new Error(`${p}: ${r.status} ${JSON.stringify(j)}`);
          return j;
        };
        sid = (await post("/sessions", { agent, route, cwd, permission: "bypass" })).id;
        const sends = [];
        for (let k = 0; k < prompts; k++) {
          const t_send = now();
          await post(`/sessions/${sid}/prompt`, { text: `say ok ${k + 1}` });
          const t0 = now();
          while (ends.length <= k && now() - t0 < 120000) await new Promise((ok) => setTimeout(ok, 10));
          sends.push({ t_send, t_end: ends[k]?.t ?? null, end: ends[k]?.type ?? null });
        }
        await post(`/sessions/${sid}/close`, {});
        ws.close();
        return { sid, sends };
      }, { agent: AGENT, route: ROUTE, cwd, prompts: PROMPTS }));
      await new Promise((ok) => setTimeout(ok, 300));
    }
  } finally {
    await browser.close();
    stopMuster(muster.child);
  }
  await new Promise((ok) => setTimeout(ok, 300));
  const r1 = (x) => (x == null ? null : Math.round(x * 10) / 10);
  runs.forEach((run, s) => {
    const m = marks.filter((x) => x.session === run.sid);
    const all = (phase) => m.filter((x) => x.phase === phase).map((x) => x.t);
    const [begins, snaps, ends] = [all("turn.begin"), all("turn.snapshot"), all("turn.end")];
    run.sends.forEach((p, k) => {
      const write = m.find((x) => x.phase.startsWith("write:") && /user|session\/prompt|turn\/start/.test(x.phase) && x.t >= p.t_send - 5);
      out.push({
        agent: AGENT, server, session: s, prompt: k + 1,
        // the cache lives in the server's memory: its first snapshot of the folder reads everything
        cache: s === 0 && k === 0 ? "cold" : "warm",
        snapshot_ms: begins[k] != null && snaps[k] != null ? r1(snaps[k] - begins[k]) : null,
        dispatch_ms: write ? r1(write.t - p.t_send) : null,
        end_snapshot_ms: ends[k] != null && p.t_end != null ? r1(p.t_end - ends[k]) : null,
        end: p.end,
      });
    });
  });
}

const json = JSON.stringify(out, null, 2);
console.log(json);
const med = (xs) => {
  const v = xs.filter((x) => x != null).sort((a, b) => a - b);
  if (!v.length) return null;
  const h = v.length >> 1;
  return v.length % 2 ? v[h] : (v[h - 1] + v[h]) / 2;
};
for (const kind of ["cold", "warm"]) {
  const rows = out.filter((r) => r.cache === kind);
  console.error(`${kind}: n=${rows.length} snapshot median ${med(rows.map((r) => r.snapshot_ms))} ms, dispatch median ${med(rows.map((r) => r.dispatch_ms))} ms, end snapshot median ${med(rows.map((r) => r.end_snapshot_ms))} ms`);
}
if (process.env.TURNS_OUT) fs.writeFileSync(process.env.TURNS_OUT, json);
