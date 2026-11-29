# Cache inspector against Claude Code's OpenTelemetry events

Date: 2026-11-29. Claude Code 2.1.332 (`service.version` in the OTel resource). Partita: release build of
`ecdf291` (`integration/fse27-demo`), `partita 0.1.0`. Route `claude-sonnet-5`, plan billing, `permission: bypass`.

## What was checked

A real Claude Code session was run through `partita web` (headless, over its HTTP API) in a throwaway git
repo with a fresh `AURA_HOME`. Claude Code exported its `claude_code.api_request` events over OTLP/HTTP JSON to a
local receiver on 127.0.0.1. `partita cache inspect <session> --json` was then compared, call by call, with those
events. Partita starts the `claude` child with the parent's environment (`crates/aura-drivers/src/host.rs`
only adds variables, it does not clear any), so the `CLAUDE_CODE_ENABLE_TELEMETRY` and `OTEL_*` variables set on
the `partita` process reach Claude Code. That was confirmed by events arriving, not only by reading the code.

Three turns: read a file, edit it, ask what it contains now. 8 API calls in total.

Matching: the inspector's events carry no request id, so calls are matched by order. The order is supported by
the model (equal on all calls) and by the time offset (OTel `event.timestamp` minus the inspector's `ts_ms` varies
by only a few ms across the calls). Each OTel event carries `request_id`; Partita's rows do not, so a match by id was
not possible.

## Result

Claude Code 2.1.332; session model claude-sonnet-5; 8 main-thread api_request events, 8 inspector calls, 0 events outside the main thread.

## Per call (inspector / OTel; = when equal)

| # | request_id | uncached in | output | cache read | cache write | 1h write | 5m write | OTel cost USD | rebuilt cost USD | implied output USD/Mtok |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | req_011ChWujHf1B | 2 = | 245 = | 0 = | 62549 = | 62549 = | 0 = | 0.252650 | 0.250200 + out | 10.00 |
| 2 | req_011ChWujf4sj | 2 = | 15 = | 62549 = | 1564 = | 1564 = | 0 = | 0.018920 | 0.018770 + out | 10.00 |
| 3 | req_011ChWujp8aV | 2 = | 116 = | 64113 = | 1032 = | 1032 = | 0 = | 0.018115 | 0.016955 + out | 10.00 |
| 4 | req_011ChWuk42Ex | 2 = | 654 = | 65145 = | 141 = | 141 = | 0 = | 0.020137 | 0.013597 + out | 10.00 |
| 5 | req_011ChWukZQLZ | 2 = | 5 = | 65286 = | 740 = | 740 = | 0 = | 0.016071 | 0.016021 + out | 10.00 |
| 6 | req_011ChWukej4q | 2 = | 112 = | 66026 = | 384 = | 384 = | 0 = | 0.015865 | 0.014745 + out | 10.00 |
| 7 | req_011ChWukqvkY | 2 = | 37 = | 66410 = | 143 = | 143 = | 0 = | 0.014228 | 0.013858 + out | 10.00 |
| 8 | req_011ChWum1TFJ | 2 = | 38 = | 66553 = | 61 = | 61 = | 0 = | 0.013939 | 0.013559 + out | 10.00 |

## Mismatches per field

- uncached input: 0 of 8
- output: 0 of 8
- cache read: 0 of 8
- cache write: 0 of 8
- cache write 1h: 0 of 8
- cache write 5m: 0 of 8
- model differs from the inspector's session model: 0
- order check: OTel event.timestamp minus inspector ts_ms varies by 13 ms across the calls (a small spread around a constant offset means the same calls in the same order; ts_ms is relative to the session start)

## Cost

- Rates the inspector uses (claude-sonnet-5, anthropic, accessed 2026-11-29): input 2, cache read 0.2, 5m write 2.5, 1h write 4 USD/Mtok. It carries no output rate and no per-call total cost; it prices only cache writes, reads savings and the write premium.
- Rates Claude Code uses are not published in the event. Rebuilding each OTel cost_usd with the inspector's input/read/write rates leaves a residual; dividing it by output tokens gives 10.00..10.00 USD/Mtok for output (inferred, not stated by either side).
- Sum of OTel cost_usd over the main thread: 0.369924 USD.

| turn | OTel sum cost_usd (by prompt.id) | Claude result total_cost_usd in the stream | Partita inspector write_cost_usd | OTel 1h+5m write cost at inspector rates |
|---|---|---|---|---|
| 1 | 0.271570 | 0.271570 | 0.256452 | 0.256452 |
| 2 | 0.084416 | 0.084416 | 0.009760 | 0.009760 |
| 3 | 0.013939 | 0.013939 | 0.000244 | 0.000244 |

## Outside the inspector's scope

No api_request events from other query sources in this capture (all 8 are the main thread, query_source sdk).

## Reading the result

- Uncached input, cache read, cache write and the 5m/1h split are equal on all 8 calls. All writes were
  1h writes (`cache_creation_1h_tokens` equals `cache_creation_tokens`, 5m is 0), and the inspector reports the same.
  The inspector shows no output count; the output column compares OTel with the per-call usage events Partita
  records for the session (`events.json`), which are the inspector's input. Those are equal on all 8 calls too.
- Cost. The inspector has no per-call total cost. It has an input, a cache-read, a 5m-write and a 1h-write rate
  (above) and uses them for read savings and write premium. Claude Code's `cost_usd` is rebuilt exactly (to the
  printed 6 digits) by those four rates plus 10 USD per Mtok for output. The 10 USD figure is inferred from the
  residual; neither side states an output rate. Per turn, the sum of OTel `cost_usd` equals the
  `total_cost_usd` Claude Code puts in its own result message that Partita also records.
- The inspector's `write_cost_usd` per call equals cache writes at the inspector's rates; the turn sums match the
  same computation on the OTel counts.
- Scope. The inspector covers the main conversation. In this capture every event had `query_source: sdk` and no
  `agent_id`, so no side-model calls or subagent calls occurred and none was left out. A short
  `claude -p` probe was used only to confirm the receiver worked; its events are not in the capture.

## Not covered

- No cache miss was provoked (no TTL expiry, no prefix change, no model switch), so bust and TTL-expiry detection
  were not compared with OTel. One session, one model, one Claude Code version.
- The cost comparison is on this route (plan billing). Partita labels its figures estimates on plan billing; the
  check shows the two sides agree numerically, not that either equals an invoice.
- No Partita defect was found, so no code was changed.

## Re-run

```
export TMPDIR=$(getconf DARWIN_USER_TEMP_DIR)
PORT=$(~/.claude/bin/freeport)
PARTITA_BIN=target/release/partita OTEL_PORT=$PORT node scripts/otel-cache-check.mjs [--out DIR] [--route ID]
node scripts/otel-cache-compare.mjs DIR     # re-compare a saved capture
```

`otel-raw.jsonl` in the output directory holds the raw OTLP bodies, including identity attributes
(`user.email`, `user.account_uuid`, `organization.id`). Keep it out of the repository. `report.md` carries none.
The script does not set `OTEL_LOG_USER_PROMPTS`. It runs real turns on the `claude-sonnet-5` route, about 0.37 USD
at list rates for the three turns above.
