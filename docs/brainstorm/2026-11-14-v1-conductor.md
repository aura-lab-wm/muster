# muster: brainstorm for the first implementation (2026-11-14)

Read-only recon. Nothing was built, installed, committed or reconfigured. Nothing gets built until you say go.

## 1. What I looked at

`~/.zshrc` (888 lines) and `~/RoccoAI/mac/cli/` (agent wrappers, `rocco-agents`, both pickers), `~/Projects/agent-patcher` (README, CLI, live `status`), `~/Projects/dsh-model-hub` (README, live `dsh-hub status`), `~/.cache-status/line.py`, the Claude statusline tools, `~/.claude/PORTS.md`, the session stores of 10 agents, and the three spend ledgers (6,613 + 41 + 3,126 rows).

### Agents, routes and data on disk

| Agent | Version | Sessions, last 7 d | Builds | Routes | Usage data on disk |
|---|---|---|---|---|---|
| claude | 2.1.325 | 4,665 | 6: standard, max, tor, lean, inj-280, Claude Science | 5 Anthropic rows + gateway roster (60 yaml rows) | 18,229 transcripts with per-turn tokens and cache; meter ledger |
| agy | 1.5.9 | 500 (all files share the window, may be a bulk touch) | 1 | 22: 15 Gemini, 6 Claude, 1 gpt-oss | 500 SQLite conversations (blob columns, not decoded); live counters only |
| codex | 0.167.2 | 139 | 3 launch shapes: default, kira, rocco provider | gpt-6-astra (effort high) + gateway | 147 rollouts: tokens, cache, context window, plan window |
| grok | 1.0.77 | 130 | 1 | grok-4.7 + 57 synced gateway routes | 1,014 session dirs; no token fields in a 3,000-line sample; live counters only |
| dsh | 0.2.2-rc.1 | 9 | web profile | Anthropic plan, rocco, 31 synced gateway routes | hub ledger, 41 rows, 26 sessions; Claude plan windows |
| qwen | 0.27.1 | 6 | 1 | 57 synced gateway routes | 30 chats with tokens and cache |
| kimi | 1.40.0 | 3 | 1 | kimi-code/k3 + 57 synced gateway routes | 129 session dirs: tokens, cache, first-token latency |
| copilot | 0.0.400 | 3 | 1 | its own | none found |
| muse | 1.4.14 | 0 | 1 | its own | none |
| gemini | installed | 0 | 1 | none usable | dropped from agent-patcher (commit `fb75c95`) |

- Not agents today: `opencode`, `aider`, `cursor-agent` and `goose` are zsh functions with no binary behind them. Kiro has no CLI, no app and no data folder.
- Five agents (claude, agy, codex, grok, dsh) hold 5,443 of the 5,455 sessions touched in 7 days (99.8%). Shell history agrees: claude 213, grok 110, codex 34 and agy 22 make up 379 of the 382 agent launches in its 1,039 lines.
- Of the 57 synced gateway routes, 4 belong to the banned model. The 53 usable ones are 24 rocco, 18 Ollama local, 6 on this Mac, 2 abliteration.ai, 2 Ollama cloud, 1 NEAR AI.

### Findings the ideas build on

1. PROVEN (each tool's own help text and live status output): four tools each own a piece. agent-patcher has patch state, the Claude picker, the quota cockpit and balances for 6 agents. `rocco-agents` syncs routes into 5. `line.py` and Grok's script draw footers for 6. dsh-model-hub has the DSH ledger, caps, plan windows and a dock chip. None of them has a cross-agent picker (`select` is "claude only today"), a cross-agent stats view, or a link from a ledger row to the agent that made the call.
2. PROVEN (ledger keys): the meter ledger has no agent field. 6,411 of its 6,613 rows carry a session id, so a launch record keyed on that id gives money per agent without touching the meter.
3. PROVEN (ledger `protocol` counts): per-token money is almost all Claude Code. 3,364 calls came over Anthropic messages and 56 over the OpenAI protocols (3,193 older rows carry no protocol field). For Codex, Grok and agy the numbers worth showing are context, cache and plan windows; dollars are "plan" plus a labelled estimate.
4. PROVEN (`rocco-agents status`): 4 of 5 synced agents are STALE today (57 managed against 55 expected; DSH 31 against 30). PROVEN (two probes): nothing listens on `:11434`, so the 20 Ollama routes would be dead picks right now.
5. INFERRED (source read, `line.py:95`): every qwen and kimi session is labelled `local`. Kimi's default model runs on its own plan, and qwen can run a per-token route, so that label is wrong for those sessions.
6. PROVEN (ledger scan): 4,322 of 6,613 meter rows (65%) and 8% of its dollars belong to the banned model. See question 3.
7. INFERRED (README read): the DSH gap is small. The dock chip already shows the 5-hour ring, today's spend, plan credits and cache hit, and each turn has a cost line. Missing against the Claude rows: the context bar and the prepaid balance bar. Whether a DSH plugin receives context numbers is not verified.
8. PROVEN (state folder): kimi's footer is reported "wired" but has left 0 of the 208 footer state files. `muster doctor` should check it.
9. INFERRED (picker source against `dsh-hub status`): the Claude picker hides Fable as "not entitled", yet a Fable weekly window reads 11% used. The comment looks stale.
10. PROVEN: `muster` and `muster` are free names on PATH.

## 2. Ideas

Sizes: S under half a day, M one to two days, L several days. ★ = recommended.

### A. Shape: where muster sits

| # | Idea | What it does | Size |
|---|---|---|---|
| A1 ★ | Conductor over what exists | `muster` calls `agent-patcher`, `rocco-agents` and `dsh-hub` and reads their JSON. It owns only the registry, the launch record, the collectors and the TUI | M |
| A2 ★ | File bus, no daemon | Collectors write `~/.muster/state/*.json` and `launches.jsonl`. TUI, CLI and status rows read files. No port, no listener | S |
| A3 ★ | One manifest per agent | `agents/<name>.toml`: how to detect it, its builds, where its routes come from, its launch argv, where its logs live. A new agent is a new file | M |
| A4 | Module inside agent-patcher | `agent-patcher hub`, no new repo. `patcher.py` is 2,820 lines and built on "one agent at a time" | S |
| A5 | One monorepo | Move the pickers, meter cockpit and footers into muster. A large move of working code | L |
| A6 | `musterd` daemon on 127.0.0.1 | An event stream for the TUI, the DSH plugin and the footers | L |
| A7 | PATH shims replace the zsh wrappers | `claude`, `codex` and the rest become muster shims; retires about 550 lines of zsh | L |
| A8 | PTY supervisor | Runs any agent in a pty and draws its own bottom line, which gives a HUD to agents with no status hook (copilot, muse) | L |

### B. Selector and launcher

| # | Idea | What it does | Size |
|---|---|---|---|
| B1 ★ | Three-step picker | Agent, then build, then route. Enter repeats the last choice for this folder | M |
| B2 ★ | Picker prints, shell launches | `muster pick` prints a validated argv and a five-line zsh function runs it through today's wrappers, the pattern `agent-patcher select claude` already uses. The 450-line `claude()` logic (prewarm, slim mode, GLM variant switch) stays untouched | S |
| B3 ★ | Launch record | One `launches.jsonl` row per start: muster session, agent, build, version, route, billing class, folder, pid, start, end, exit. Exports `ROCCO_SESSION_ID` first so meter rows join | S |
| B4 ★ | Honest rows | Each route shows where it runs, its billing class, price or "plan", window, and a dot from a real probe. Dead routes are counted in a footer, not listed | M |
| B5 ★ | Drift badge and `muster sync` | Shows `STALE` from `rocco-agents status`; one key runs `rocco-agents sync` | S |
| B6 ★ | One denylist file | Applied to the picker, the sync preview and every label | S |
| B7 | Pins and recents | `muster 1` to `muster 9`, `muster last` | S |
| B8 | Route-first view | Pick a model, then see which harnesses can drive it | M |
| B9 | Preflight line | Patched? Route up? Cap headroom? Balance age? Blocks only when `quota prompt` blocks | S |
| B10 | `muster resume` | One list of recent sessions across agents for this folder; Enter resumes in the right agent | M |
| B11 | `muster panel <brief>` | Runs the fixed review trio headless and collects the three files | M |
| B12 | `muster reroute` | Leaves a Claude session and resumes it on the other endpoint in one step | M |
| B13 | Backend for `agent-patcher select` | Gives the five agents with no picker one, so bare `grok` can show it too | M |

```
╭─ Muster · launch ── ~/Projects/agent-patcher · main ──────────────────────────────────────────╮
│ AGENT              BUILD                  ROUTE                           BILLING           │
│ ▸ claude 2.1.325   ▸ standard · stock     ▸ Opus 5.5 [1M]              ●  subscription      │
│   grok   1.0.77      max · direct           Sonnet 5.5                   ●  subscription    │
│   codex  0.167.2     tor                    Qwen3.8-27B · rocco          ◐  local           │
│   agy    1.5.9       lean                   GLM-5.3 large · abliteration ●  metered         │
│   dsh    0.2.2       inj-280 · stock        Qwen3.8-27B · NEAR AI        ●  metered         │
│   qwen   0.27.1                             ⋯ 20 Ollama routes hidden: server not answering │
│   kimi   1.40.0                                                                             │
│   copilot · muse   (launch only)                                                            │
├─────────────────────────────────────────────────────────────────────────────────────────────┤
│ last here  claude · standard · Opus 5.5      drift  grok kimi qwen dsh STALE (s = sync)     │
╰─ ⏎ launch   ␣ last   ←/→ column   / filter   s sync   1-9 pins   q quit ────────────────────╯
```

### C. Stats: one data model, authoritative sources

| # | Idea | What it does | Size |
|---|---|---|---|
| C1 ★ | One row type, `muster.turn.v1` | Modelled on DSH ledger v2: tokens in, out, cache read, cache write, context used and window, `usd` charged, `apiEquivUsd`, billing, plus `source` and `est` | S |
| C2 ★ | Seven read-only collectors | Claude transcripts, Codex rollouts, Qwen chats, Kimi sessions, meter ledger, DSH ledger, footer state files. Incremental by byte offset | M |
| C3 ★ | A source tag on every number | Ranked: ledger row, provider balance read, transcript tokens times price table, status snapshot. Estimates always print `~` or `est.` | S |
| C4 ★ | Billing from the route, not the agent name | The five DSH classes everywhere: subscription, metered, free, local, credits. Fixes finding 5 | S |
| C5 ★ | Plan windows in one place | Claude 5-hour and weekly from `dsh-hub status --json`, Codex primary window from its rollouts, agy quota reset from its status payload. Each shows its age | M |
| C6 ★ | `muster verify` | Totals must equal `quota report --json` and `dsh-hub spend --json`. Later: per-session transcript cost against ledger charge, flagging a gap over 5% and any uniform gap across routes (a stale price) | M |
| C7 | Counter history for grok and agy | Their logs keep no tokens, so keep the footer snapshots over time | S |
| C8 | API-value dollars for plan sessions | From the LiteLLM price table the DSH hub already caches. Labelled est. | S |
| C9 | Cache health per session | Hit share, HOT or RESET, "compact was N%", reusing `line.py`'s classifier | S |
| C10 | Speed per route | First token and tokens per second (DSH `ttftMs`, meter `ms`, Kimi latency) | M |
| C11 | Per-project totals | "This repo, this week, all agents". Cheap once B3 exists | S |
| C12 | SQLite rollup | Long-history queries by day, agent, project | M |
| C13 | Subagent roll-up | Claude subagent transcripts counted under the parent session | M |

### D. TUI

| # | Idea | What it does | Size |
|---|---|---|---|
| D1 ★ | Fleet tab | One row per agent: version, patch state, last route, sessions, tokens, charged and estimated dollars, plan window | M |
| D2 ★ | Live tab | Every running session with the same numbers its own footer shows | M |
| D3 ★ | Launch tab | The picker itself | S |
| D4 ★ | Money tab | Today and 7 days by agent, provider and billing class; balances with their age; caps with runway | M |
| D5 ★ | `--snapshot` | Renders any tab to text with no terminal, for tests and docs | S |
| D6 | Routes tab | Route by agent matrix with drift, dots and prices | M |
| D7 | Session drill-down | Per-turn table; copy as a Markdown receipt | M |
| D8 | Patches tab | `agent-patcher status`, with patch and depatch behind y/N | S |
| D9 | `muster top` | An 80-column live list for a tmux pane beside the agent | S |
| D10 | `muster hud` | One line for RPROMPT or the tmux status bar | S |
| D11 | Logo chips and heat bars | Reuses `~/.claude/tools/logos` and the statusline palette; `NO_COLOR` and ASCII fallbacks | S |

```
╭─ Muster ── 1 Fleet  2 Live  3 Launch  4 Money ── meter ● :4104 ● :4110 · hub ● :8185 ──────────────╮
│ AGENT   BUILD            LAST ROUTE          SESS 7d  TOKENS today      CHARGED  PLAN WINDOW     │
│ claude  stock + footer   Opus 5.5              4,665  12.4M  ~$31 est.  $0.80    5h 5% · week 6% │
│ agy     footer           Gemini 4 Carbon         500  n/a (no log)      plan     resets in 2h10m │
│ codex   patched 0.167.2  gpt-6-astra · high      139   3.1M  ~$9 est.   plan     primary 34%     │
│ grok    footer           grok-4.7 · xhigh        130  n/a (no log)      plan     —               │
│ dsh     hub plugin       Opus 5.5                  9   0.4M  ~$2 est.   $0.00    Claude windows  │
│ qwen    footer           Qwen3.8-27B · rocco       6   0.2M             local    —               │
│ kimi    footer ?         kimi-code/k3              3   0.1M             plan     —               │
├──────────────────────────────────────────────────────────────────────────────────────────────────┤
│ LIVE claude 33e54ee9  ctx ▓▓░░░░░░░░ 21% 214k/1M  cache HOT 212k read  turn 4 in · 1.5k out      │
│ LIVE codex  01a1ccf8  ctx ▓▓▓▓▓▓▓▓░░ 75% 196k     cache 99% of prompt  plan                      │
├──────────────────────────────────────────────────────────────────────────────────────────────────┤
│ MONEY today $0.80 charged (ledger) · abliteration balance live · NEAR AI 30 h old, not connected │
╰─ 1-4 tab   ⏎ open session   r refresh   v verify   ? help   q quit ──────────────────────────────╯
```

Layout sketches. Versions, 7-day session counts, the Claude plan percentages, the $0.80, both live context and cache readings and the NEAR AI balance age are today's readings. Token totals, estimated dollars, DSH's $0.00, turn tokens, the agy reset and the Codex 34% are placeholders. The build column repeats what `agent-patcher status` printed today.

### E. The same row inside every agent, DSH included

| # | Idea | What it does | Size |
|---|---|---|---|
| E1 ★ | DSH dock: context and balance segments | Adds the two things the chip lacks. The change lives in dsh-model-hub, in the `conversation.composer.dock` slot it already fills | M |
| E2 ★ | `muster line --agent X` | One renderer for the two rows (context and cache; turn tokens, billing, cost) plus the money row on metered routes | M |
| E3 ★ | Truthful label everywhere | Harness, then wire model, then where it runs, with the `claude-` transport prefix stripped: "Claude Code · Qwen3.8-27B · rocco". A routed model is never called Claude | S |
| E4 | Point the five footers at `muster line` | `line.py` and Grok's script become thin callers | M |
| E5 | `muster line --json` | The same row for any other consumer | S |
| E6 | Terminal title | Carries agent, route and context % | S |
| E7 | Side-pane HUD | For agents with no hook (copilot, muse); needs D9 or A8 | M |

```
Claude Code · Opus 5.5 · standard     ctx ▓▓░░░░░░░░ 21% 214k/1M · cache HOT 212k read
turn 4 in · 1.5k out │ subscription │ ~$0.42 est. API value │ 5h 5% · week 6%

Claude Code · Qwen3.8-27B · NEAR AI   ctx ▓░░░░░░░░░  9% 24k/262k · cache RESET
turn 2.1k in · 640 out │ metered │ $0.004 turn · $0.37 session │ NEAR AI balance 30 h old, not connected

Grok · grok-4.7                       ctx ▓▓▓▓░░░░░░ 44% · cache holding 123k read
turn n/a │ subscription │ plan
```

The first row's context and cache figures are this session's reading today, and the NEAR AI balance age is real. Everything else in the three rows is a placeholder.

## 3. Recommended package: the first implementation

**The call.** A new standalone repo `muster` with one command, `muster`, built as a conductor: A1 + A2 + A3, B1 to B6, C1 to C6, D1 to D5, E1 and E3. Python 3 standard library with curses, the same choice as agent-patcher's meter cockpit, so there is nothing to install and the picker starts fast. No daemon, no port, and muster reads no credential.

**Why this one.** Patching, routing, metering and the DSH ledger already work and are tested. What is missing is the layer across them. Reading their JSON keeps one source for each number, so muster's screen cannot disagree with the meter or the hub. The existing wrappers keep doing the launch, so day one changes nothing about how `claude` or `grok` start.

**Build order.** Each step ends with a live check, not only unit tests.

| Step | Builds | Size | Live check |
|---|---|---|---|
| 0 | Repo skeleton, registry of 10 agents, denylist, label function. `muster agents`, `muster routes`, `muster doctor`, all with `--json` | S | Fleet table equals `agent-patcher status` and `rocco-agents status`. Zero banned ids in `muster routes --json` |
| 1 | Collectors and `muster stats`, `muster sessions`, `muster money`, `muster verify` | M | Today's metered total equals `quota report --json`. DSH totals equal `dsh-hub spend --json`. One Claude session's token sum equals a by-hand sum of its transcript |
| 2 | TUI, read-only: Fleet, Live, Money, plus `--snapshot` | M | Snapshot frames in tests. A Live row for a running Claude session equals that session's own statusline |
| 3 | `muster pick`, `muster run`, the zsh function, the Launch tab, `launches.jsonl`, `muster sync` | M | A one-prompt headless `muster run qwen --route <rocco route>`, then one meter row carries the launch's session id. An interactive `muster run claude --route opus5.5` under a pty reaches the session with no second picker |
| 4 | DSH dock: context and balance segments (PR in dsh-model-hub) | M | First a ten-line probe that prints which context fields a plugin receives. If there are none, the segment says `n/a` |

**Day-one coverage.**

| Agent | Launch | Builds | Routes in picker | Live context and cache | Token history | Money | Plan window |
|---|---|---|---|---|---|---|---|
| claude | yes | standard, max, tor, lean, inj-280 | 5 Anthropic + gateway | yes | yes | ledger on per-token routes; est. on plan | 5-hour, weekly |
| codex | yes | default, kira, rocco provider | gpt-6-astra + gateway | yes | yes | plan; ledger on gateway routes | primary |
| agy | yes | one | 22 | yes | no | plan | quota reset |
| grok | yes | one | grok-4.7 + gateway | yes | no | plan; ledger on gateway routes | none found |
| dsh | status and URL; muster opens no window | web profile | its three providers | from the hub | yes | hub ledger | Claude windows |
| qwen | yes | one | 53 gateway | yes | yes | ledger | none |
| kimi | yes | one | k3 + gateway | context only | yes | plan; ledger on gateway routes | none |
| copilot, muse | launch only | | | | | | |
| gemini | greyed "account not eligible" (note of 2026-11-13, not re-tested) | | | | | | |

Left out because nothing runs: opencode, aider, cursor-agent, goose, Kiro. Each becomes one manifest file when it is installed. Claude Science is a separate binary and stays outside v0.1.

**Every capability has a command and a screen.**

| Capability | CLI | TUI |
|---|---|---|
| Inventory | `muster agents`, `muster routes` | Fleet, Launch |
| Launch | `muster`, `muster pick`, `muster run <agent> [--build] [--route]` | Launch |
| Live sessions | `muster live` | Live |
| Stats | `muster stats [--by agent\|route\|project\|day]`, `muster sessions` | Fleet, Live |
| Money | `muster money`, `muster verify` | Money, `v` |
| Route sync | `muster sync [--dry-run]` | `s` in Launch |
| Health | `muster doctor` | header dots |

**Security pass on this design.**

- No listener and no credential in v0.1. The wrappers read the gateway key themselves; muster never opens `gateway.env`, `auth.json` or a key file. Billing class comes from the route and from fields already in the logs (Codex `plan_type`), not from auth files.
- Log text is untrusted. Collectors take numeric fields and whitelisted enums only. Route names, branch names and paths pass a character whitelist before they reach the terminal, which stops escape-sequence injection.
- `muster pick` prints argv built from registry values and route ids that match `^[A-Za-z0-9._:/\[\]-]{1,120}$`. The zsh function runs it as an array and never evals free text. Test: a fixture route id holding `; rm` or an ESC byte is rejected.
- `~/.muster` is mode 0700 and its files 0600. It holds numbers, ids, route names and folder paths. Exports redact paths unless asked.
- The denylist is enforced in the registry, so a banned route cannot reach the picker, the sync preview or a label.
- If the daemon (A6) is ever built: bind 127.0.0.1, take the port from 8100 to 8199 with `~/.claude/bin/freeport` and add the PORTS.md row, GET only, exact Host check, one pinned origin for the DSH UI, no wildcard and no reflected origin, a token file at 0600, and a hostile-origin request that returns 403 as the proof.

**Left for v0.2.** `muster line` in all five footers (E2, E4), `muster resume` (B10), per-session verify, counter history for grok and agy (C7), the Patches tab (D8).

**What is still inference.** That `--model` skips both Claude pickers, that a pre-exported `ROCCO_SESSION_ID` wins, and that the zsh function keeps the agent on the real terminal are all read from source, not run. Step 3's live check settles the three of them.

## 4. Questions

1. **Home.** I'll assume a new private repo `muster` at `~/Projects/muster`, under the same GitHub account as agent-patcher and dsh-model-hub, that calls those tools and moves none of their code. `muster` sits beside `claude`, `codex` and `grok`, which keep working exactly as today. Say so if you want it inside agent-patcher, or want `muster` to take over the bare commands.
2. **DSH in the first cut.** I'll assume step 4 is part of v0.1: a PR to dsh-model-hub that adds the context and balance segments to the dock chip, after the TUI works. The alternative is DSH read-only inside muster first, and the dock change as its own piece.
3. **Old ledger rows of the banned model.** I'll assume their dollars stay in the totals under the label "retired route", and the model is never named and never selectable. The alternative is to drop those rows from every view, which makes past totals 8% lower than what was charged.
