// Compare a capture made by scripts/otel-cache-check.mjs: Partita's per-call numbers against
// Claude Code's api_request events. Usage: node scripts/otel-cache-compare.mjs <out dir>
// Writes <out>/report.md (no identity attributes: user.*, organization.id, session ids are dropped).
import fs from "node:fs";
import path from "node:path";

const out = process.argv[2];
if (!out) throw new Error("usage: otel-cache-compare.mjs <out dir>");
const rd = (f) => JSON.parse(fs.readFileSync(path.join(out, f), "utf8"));
const val = (v) => v.intValue !== undefined ? Number(v.intValue) : v.doubleValue !== undefined ? v.doubleValue : v.boolValue !== undefined ? v.boolValue : v.stringValue;
const attrs = (l) => Object.fromEntries((l ?? []).map((a) => [a.key, val(a.value)]));

// OTel side
const otel = [];
let ccVersion = null;
for (const line of fs.readFileSync(path.join(out, "otel-raw.jsonl"), "utf8").split("\n").filter(Boolean)) {
  for (const rl of JSON.parse(line).resourceLogs ?? []) {
    ccVersion ??= attrs(rl.resource?.attributes)["service.version"] ?? null;
    for (const sl of rl.scopeLogs ?? []) for (const r of sl.logRecords ?? []) {
      const a = attrs(r.attributes);
      if (a["event.name"] === "api_request") otel.push(a);
    }
  }
}
otel.sort((x, y) => x["event.sequence"] - y["event.sequence"]);
const mainScope = (a) => (a.query_source === "sdk" || a.query_source === "repl_main_thread") && a.agent_id === undefined && a.parent_agent_id === undefined;
const main = otel.filter(mainScope), other = otel.filter((a) => !mainScope(a));

// Partita side: the per-call usage rows (context_input present) are the inspector's input; the
// row without it is Claude's per-turn result total.
const evs = rd("events.json").events;
const calls = evs.filter((e) => e.type === "usage" && e.context_input !== null && e.context_input !== undefined).sort((a, b) => a.seq - b.seq);
const turnTotals = evs.filter((e) => e.type === "usage" && e.cost_usd !== null && e.cost_usd !== undefined && (e.context_input === null || e.context_input === undefined)).sort((a, b) => a.seq - b.seq);
const insp = rd("inspect.json");
const ie = insp.events;
const pr = insp.summary.pricing;

const rows = [];
const n = Math.max(main.length, ie.length);
for (let i = 0; i < n; i++) {
  const o = main[i], p = ie[i], u = calls[i];
  rows.push({ i: i + 1, o, p, u });
}
const fields = [
  ["uncached input", (o) => o.input_tokens, (p) => p.uncached_input],
  ["output", (o) => o.output_tokens, (p, u) => u?.output],
  ["cache read", (o) => o.cache_read_tokens, (p) => p.cache_read],
  ["cache write", (o) => o.cache_creation_tokens, (p) => p.cache_write],
  ["cache write 1h", (o) => o.cache_creation_1h_tokens, (p) => p.cache_write_1h],
  ["cache write 5m", (o) => o.cache_creation_5m_tokens, (p) => p.cache_write - p.cache_write_1h],
];
const mism = Object.fromEntries(fields.map(([k]) => [k, 0]));
const M = 1e6;
let md = `# Partita cache inspector vs Claude Code OpenTelemetry\n\n`;
md += `Claude Code ${ccVersion}; session model ${insp.model}; ${main.length} main-thread api_request events, ${ie.length} inspector calls, ${other.length} events outside the main thread.\n\n`;
md += `## Per call (inspector / OTel; = when equal)\n\n| # | request_id | uncached in | output | cache read | cache write | 1h write | 5m write | OTel cost USD | rebuilt cost USD | implied output USD/Mtok |\n|---|---|---|---|---|---|---|---|---|---|---|\n`;
const implied = [];
for (const { i, o, p, u } of rows) {
  if (!o || !p) { md += `| ${i} | ${o ? o.request_id.slice(0, 16) : "(none)"} | unmatched |\n`; continue; }
  const cells = fields.map(([k, fo, fp]) => {
    const a = fp(p, u), b = fo(o);
    if (a === b) return `${a} =`;
    mism[k]++; return `**${a} / ${b}**`;
  });
  const base = (o.input_tokens * pr.input_per_mtok + o.cache_read_tokens * pr.cache_read_per_mtok +
    o.cache_creation_5m_tokens * pr.write_short_per_mtok + o.cache_creation_1h_tokens * pr.write_long_per_mtok) / M;
  const rate = o.output_tokens ? (o.cost_usd - base) / o.output_tokens * M : NaN;
  implied.push(rate);
  md += `| ${i} | ${o.request_id.slice(0, 16)} | ${cells.join(" | ")} | ${o.cost_usd.toFixed(6)} | ${base.toFixed(6)} + out | ${Number.isFinite(rate) ? rate.toFixed(2) : "-"} |\n`;
}
md += `\n## Mismatches per field\n\n` + fields.map(([k]) => `- ${k}: ${mism[k]} of ${Math.min(main.length, ie.length)}`).join("\n") + "\n";
const modelMis = rows.filter((r) => r.o && insp.model !== r.o.model).length;
md += `- model differs from the inspector's session model: ${modelMis}\n`;
// timestamps: offset between OTel wall clock and the inspector's session-relative ts_ms
const offs = rows.filter((r) => r.o && r.p).map((r) => Date.parse(r.o["event.timestamp"]) - r.p.ts_ms);
if (offs.length) md += `- order check: OTel event.timestamp minus inspector ts_ms varies by ${Math.max(...offs) - Math.min(...offs)} ms across the calls (a small spread around a constant offset means the same calls in the same order; ts_ms is relative to the session start)\n`;
md += `\n## Cost\n\n- Rates the inspector uses (${pr.priced_as}, ${pr.provider}, accessed ${pr.accessed}): input ${pr.input_per_mtok}, cache read ${pr.cache_read_per_mtok}, 5m write ${pr.write_short_per_mtok}, 1h write ${pr.write_long_per_mtok} USD/Mtok. It carries no output rate and no per-call total cost; it prices only cache writes, reads savings and the write premium.\n`;
const fin = implied.filter(Number.isFinite);
md += `- Rates Claude Code uses are not published in the event. Rebuilding each OTel cost_usd with the inspector's input/read/write rates leaves a residual; dividing it by output tokens gives ${fin.length ? `${Math.min(...fin).toFixed(2)}..${Math.max(...fin).toFixed(2)}` : "n/a"} USD/Mtok for output (inferred, not stated by either side).\n`;
const sumO = main.reduce((s, a) => s + a.cost_usd, 0);
md += `- Sum of OTel cost_usd over the main thread: ${sumO.toFixed(6)} USD.\n`;
const promptIds = [...new Set(main.map((a) => a["prompt.id"]))];
md += `\n| turn | OTel sum cost_usd (by prompt.id) | Claude result total_cost_usd in the stream | Partita inspector write_cost_usd | OTel 1h+5m write cost at inspector rates |\n|---|---|---|---|---|\n`;
promptIds.forEach((pid, t) => {
  const os = main.filter((a) => a["prompt.id"] === pid);
  const sum = os.reduce((s, a) => s + a.cost_usd, 0);
  const idx = os.map((a) => main.indexOf(a));
  const pw = idx.reduce((s, k) => s + (ie[k]?.write_cost_usd ?? 0), 0);
  const ow = os.reduce((s, a) => s + (a.cache_creation_5m_tokens * pr.write_short_per_mtok + a.cache_creation_1h_tokens * pr.write_long_per_mtok) / M, 0);
  const tt = turnTotals[t]?.cost_usd;
  md += `| ${t + 1} | ${sum.toFixed(6)} | ${tt === undefined ? "-" : tt.toFixed(6)} | ${pw.toFixed(6)} | ${ow.toFixed(6)} |\n`;
});
md += `\n## Outside the inspector's scope\n\n`;
if (!other.length) md += `No api_request events from other query sources in this capture (all ${main.length} are the main thread, query_source sdk).\n`;
else {
  md += `| event.sequence | model | query_source | input | output | cache read | cache write | cost USD |\n|---|---|---|---|---|---|---|---|\n`;
  for (const a of other) md += `| ${a["event.sequence"]} | ${a.model} | ${a.query_source} | ${a.input_tokens} | ${a.output_tokens} | ${a.cache_read_tokens} | ${a.cache_creation_tokens} | ${a.cost_usd} |\n`;
}
fs.writeFileSync(path.join(out, "report.md"), md);
console.log(md);
const bad = Object.values(mism).reduce((a, b) => a + b, 0) + modelMis + Math.abs(main.length - ie.length);
process.exitCode = bad ? 1 : 0;
