# muster v2: muster hosts every agent inside its own TUI (2026-11-14)

Revision of the first brainstorm after the operator's reply. Read-only again: only `--help`, `--version` and file reads. No session was started and no prompt was sent. Nothing gets built until you say go.

**Settled.** The repo is `aura-lab-wm/muster` (assumed private). muster runs the agent session itself, for any agent, build and route, in a new TUI that has to beat Claude Code's.

**Withdrawn from v1.** B2 ("picker prints, shell launches") and the Python curses pick.

**Kept from v1 by reference.** The per-agent manifest (A3), launch record (B3), honest route rows (B4), drift badge (B5), denylist (B6), the `muster.turn.v1` row and collectors (C1 to C6), the Fleet and Money tabs (D1, D4), the DSH dock change (E1), truthful labels (E3) and the v1 security pass. v1 questions 2 and 3 keep their defaults.

## 1. What I looked at

`--help` of the 10 agent binaries and of their no-TUI subcommands, Grok's bundled guide `~/.grok/docs/user-guide/15-agent-mode.md`, the READMEs of the two DSH ACP packages, the ACP SDK 1.4.0 schema under `~/.dsh/profiles/node_modules/@agentclientprotocol/sdk`, strings in the Codex and Grok binaries, `~/.zshrc` lines 62 to 99, and the toolchain versions and library caches on this Mac.

### How muster drives each agent without its TUI

| Agent | Driver | Command | What the evidence shows | Still inferred |
|---|---|---|---|---|
| claude | native stream | `claude -p --input-format stream-json --output-format stream-json --include-partial-messages --permission-prompts host` | PROVEN (`--help`, 2.1.325): realtime streaming input and output, partial chunks, permission prompts answered by the host, `--include-hook-events`, `--forward-subagent-text`, `--session-id`, `--resume`, `--fork-session` | Message shapes; whether the init event arrives before the first user message |
| codex | native app-server | `codex app-server` (stdio by default); `codex exec --json` for one-shot JSONL | PROVEN (`--help`): `--listen stdio://` is the default, the command is marked experimental. PROVEN (binary strings): `thread/start`, `turn/start`, `turn/steer`, `turn/interrupt`, `item/agentMessage/delta`, `item/commandExecution/requestApproval`, `item/fileChange/requestApproval`, `thread/tokenUsage/updated`, `account/rateLimits/updated`, `turn/diff/updated`, `model/list`. 0.167.2 has no `mcp-server` command | Request and event payloads |
| grok | ACP | `grok agent [-m <id>] stdio` | PROVEN (bundled guide and `--help`): ACP over stdio; streamed message, thought, tool and plan updates; model and reasoning effort change live through `session/set_config_option` | Whether usage updates are sent (the string `usage_update` is in the binary) |
| agy | ACP | `agy acp` | PROVEN (`--help`): "Start the Agent Client Protocol (ACP) stdio server". Print mode also takes stream-json in and out | Everything past the handshake |
| qwen | ACP | `qwen --acp` | PROVEN (`--help`). Also stream-json in and out, `--session-id`, `--resume` | Same |
| kimi | ACP | `kimi acp` | PROVEN (`--help`). Also `-p --output-format stream-json` | Same |
| dsh | ACP | `dsh --profile acp` | PROVEN (package READMEs, dsh-acp 0.2.2-rc.1 on ACP SDK 1.4.0): new, list, resume, close, prompt, cancel, permission requests, model and reasoning-effort options, context-usage updates. Committed messages only, no token deltas, no transcript replay | The `acp` profile is not in `~/.dsh/profiles` yet (only `headless` and `web`) |
| copilot | ACP | `copilot --acp` | PROVEN (`--help`) | Same as agy |
| muse | ACP | `muse acp` | PROVEN (`--help`): ACP v1 over stdio. Also `muse serve` and `exec --json` | Same |
| gemini | ACP | `gemini --acp` | PROVEN (`--help`) | Account not eligible (note of 2026-11-13, not re-tested) |

### Findings the ideas build on

1. PROVEN: 8 of the 10 agents speak ACP from their own binary. Claude and Codex have their own, richer protocols. No ACP adapter for either is on disk (Spotlight search for `claude-agent-acp`, `claude-code-acp`, `codex-acp`: nothing). The Claude Agent SDK exists only inside VS Code's cache (0.3.220).
2. PROVEN (schema read): ACP v1 already names what muster's screen needs. Updates: `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update`, `plan`, `available_commands_update`, `config_option_update`, `usage_update` (`used`, `size`, `cost`), `compaction_update`. `Usage` carries input, output, thought, cached-read and cached-write tokens. `Diff` carries `path`, `oldText`, `newText`. Permission choices are allow once, allow always, reject once, reject always.
3. INFERRED (source read, `~/.zshrc` 90 to 96): the zsh wrappers cannot be the launcher. `run_with_project_title` prints terminal-title escape bytes to stdout before and after the agent, and in a pipe those bytes land in the JSON stream.
4. PROVEN (binary strings): the Codex and Grok TUIs are built on Ratatui (`ratatui` in Codex; `ratatui-0.29.0`, `crossterm-0.28.1` and `agent-client-protocol-0.10.4` in Grok).
5. INFERRED (README read): DSH's shipped ACP profile creates sessions on the banned model by default. muster must replace that row with a patch before the first session.
6. PROVEN (`kimi --help`): `kimi import-sessions` imports Claude Code and Codex sessions, so moving a task between agents already has a precedent.

## 2. Ideas

Sizes: S under half a day, M one to two days, L several days. ★ = recommended.

### A. Driver architecture

| # | Idea | What it does | Size |
|---|---|---|---|
| A1 ★ | Three drivers, one event model | An ACP client (8 agents), a Claude stream driver and a Codex app-server driver. Each translates into one internal vocabulary: ACP's own update list plus two additions (rate-limit update, subagent) | L |
| A2 ★ | `muster run --json` and `muster chat --json` | The same normalized event stream with no TUI. It is the CLI layer under the TUI and the harness for the review trio | M |
| A3 ★ | `muster probe <agent>` | Handshake only, no prompt: ACP `initialize`, Codex `initialize` and `model/list`, Claude's init event. Prints capabilities and turns each "still inferred" cell into a fact for zero tokens | S |
| A4 ★ | A stdout-clean launcher | `rocco-agents exec <agent> --route <id> -- <argv>` in project-rocco-code applies what the zsh functions apply (endpoint, key, session id, prewarm, slim mode) and execs the binary with nothing printed. muster never reads the gateway key | M |
| A5 | ACP only | Install adapters for Claude and Codex so everything is ACP. Less code, but an adapter sits between muster and the patched binary and drops their own events (hooks, subagent text, rate limits) | S |
| A6 | PTY pane fallback | An embedded terminal pane running an agent's own TUI, for a future agent with no protocol and for login screens. `portable-pty` and `vt100` are already in the cargo cache | M |
| A7 | Sessions that outlive muster | Attach to agent-side daemons (`grok agent leader`, `qwen attach`, the Codex app-server daemon) so quitting muster does not stop a task | L |
| A8 | Claude Agent SDK instead of raw stream-json | Adds a Node runtime beside the muster binary | M |

### B. Builds and routes when muster draws the screen

A build becomes three things: which executable, which prompt overlay, which environment. What a patch still changes:

| Layer | Under muster |
|---|---|
| Binary and version (Claude 2.1.325, the inj-280 multi-file tree, the Codex source build) | Still chosen per build. muster spawns that exact executable with the no-TUI flags |
| Prompt patches (tweakcc overrides, Codex `AGENTS.override.md`, Qwen `system.md`, Kimi `AGENTS.md`, agy `GEMINI.md`, Grok agent profiles) | Still apply, because the same binary builds the request. INFERRED |
| Hooks, MCP sets, settings | Still apply, unless a build passes `--bare` (its help says bare skips hooks) |
| Egress and endpoint (tor, max, gateway) | Still apply, through the launcher (A4) |
| Statuslines and footers (`toolkit.py` rows, cxstatusline, `line.py`, Grok's script) | Not drawn. muster's rail replaces them and reads live protocol events, so footer state files stop being a source for hosted sessions. INFERRED |
| Cosmetic tweakcc patches | No effect |
| agent-patcher's launch guard | muster runs `agent-patcher launch <agent> --unattended` before a spawn and shows a repatch question as its own dialog |

Routes per driver: Claude takes `--model` plus the endpoint environment, and crossing between Anthropic-direct and the gateway means a new process with `--resume`. Codex takes `-c model_provider=rocco -m <id>` at start (INFERRED). Grok takes `-m rocco/<id>` at start or a live `session/set_config_option` (PROVEN, guide). DSH takes the `model` option (PROVEN, README).

| # | Idea | What it does | Size |
|---|---|---|---|
| B1 ★ | Build = executable + overlay + environment | Each manifest lists its builds as argv prefixes | S |
| B2 ★ | Build rows say what is unused | "footer patch: not used in muster" beside a build whose only patch is a footer | S |
| B3 ★ | Reported-model check | The header shows the model the stream reports. A mismatch with the route asked for raises a banner | S |
| B4 ★ | Patch guard as a dialog | Patch drift is still caught at launch | S |
| B5 | Port the six special Claude lanes | Qwen fast, Slotstream, Mac Q4, MLX, Flint warm-up and the GLM variant switch have their own launch code in `~/.zshrc`. Until A4 covers them they are listed as "not ported" | M |
| B6 | Prompt preset per session | Pick a tweakcc preset at launch. It re-patches the shared binary, so it needs its own design | M |

### C. Better than Claude Code's TUI

| # | Idea | What it does | Size |
|---|---|---|---|
| C1 ★ | Stats rail always on | Context, cache, turn tokens and speed, billing class, charged or estimated dollars, plan windows, balance. For every agent, from live events: `usage` on Claude's stream, `thread/tokenUsage/updated` and `account/rateLimits/updated` on Codex, `usage_update` on ACP | M |
| C2 ★ | Tabs and splits | Two or three agents side by side on one repo or on separate worktrees. A background tab raises a badge when it finishes or needs an answer | L |
| C3 ★ | One tool, diff and permission view | Tool cards fold. Edits render as real diffs (ACP `Diff`, Codex `turn/diff/updated`, Claude's edit inputs). One approval card with the four ACP choices | M |
| C4 ★ | Changes panel with per-turn undo | muster snapshots the work tree at each turn start in a hidden git ref, so "undo turn" works the same for every agent | M |
| C5 ★ | Switch route or agent mid-task | Live where the protocol allows it (Grok, DSH), an automatic exit-and-resume across Claude's endpoint boundary, and "continue in another agent" with a brief built from the turns and files touched | L |
| C6 ★ | Type while it works | Queue the next message or steer the running turn (Codex has `turn/steer`; Claude's stream input is realtime) | S |
| C7 ★ | An identity line that cannot drift | Harness, build, the model the stream reports, where it runs, billing class | S |
| C8 | Review trio layout | One brief, three panes (codex gpt-6-astra xhigh, agy gemini-4-carbon-high, Claude), verdict lines collected | M |
| C9 | Subagent tree | Tokens per subagent, from Claude's `--forward-subagent-text` | M |
| C10 | Session timeline | Turns, tool calls, compactions and cache resets on a strip you can jump along | M |
| C11 | Command palette | Agents, routes, sessions, skills and each agent's slash commands (`available_commands_update`) | M |
| C12 | Loading cards | rocco model load, GLM variant switch and cap-reached states as cards with progress | S |
| C13 | Resume across agents | One list of sessions for this folder, resumed natively per driver (`--resume`, `thread/resume`, `session/load` or `session/resume`) | M |
| C14 | Search, fold and copy across the transcript | With cell-diff rendering, so long output does not repaint the screen | M |

```
╭─ muster ── 1 claude · Opus 5.5 ● ── 2 codex · astra ◐ ── 3 grok · 4.7 ✓ ── + ─────────── ~/Projects/muster · main ─╮
│ Claude Code 2.1.325 · standard · Opus 5.5 [1M] · subscription                    │ CONTEXT                        │
│                                                                                  │ ▓▓░░░░░░░░ 21%  214k / 1M      │
│ ▌ you                                                                            │ cache HOT · 212k read          │
│   Add a --json flag to `muster agents` and cover it with a test.                   │                                │
│                                                                                  │ THIS TURN                      │
│ ● claude                                                                         │ in 4 · out 1.5k · 38 tok/s     │
│   I'll add the flag in cli.rs, then a snapshot test.                             │ first token 0.9 s              │
│                                                                                  │                                │
│   ▸ read  src/cli.rs                                   212 lines        ✓        │ MONEY                          │
│   ▾ edit  src/cli.rs                                   +14 −2           ✓        │ subscription · no charge       │
│     41  -     Agents,                                                            │ ~$0.42 est. API value          │
│     41  +     Agents { #[arg(long)] json: bool },                                │ session ~$3.10 est.            │
│   ▸ run   cargo test agents_json                       3.2 s            ⠋        │                                │
│                                                                                  │ PLAN WINDOWS                   │
│                                                                                  │ 5h    ▓░░░░░░░░░  5%           │
│                                                                                  │ week  ▓░░░░░░░░░  6%           │
│                                                                                  │                                │
│                                                                                  │ CHANGES  2 files  +14 −2       │
│                                                                                  │ u undo turn · d full diff      │
├──────────────────────────────────────────────────────────────────────────────────┴────────────────────────────────┤
│ › also print the route column                                                            queued 1 · esc interrupt │
╰─ ⏎ send · ⇧⏎ newline · ^K palette · ^R route · ^A agent · ^T tab · ^\ split · ^P permissions: bypass ─────────────╯
```

Layout sketch. The context, cache and plan-window figures are today's readings from v1. The conversation, turn and money figures are placeholders.

### D. Framework

| Stack | On this Mac | For | Against |
|---|---|---|---|
| Rust + Ratatui ★ | rustc and cargo 1.95.0. ratatui 0.30.2, crossterm, syntect 5.3.0, pulldown-cmark 0.10.3, portable-pty 0.9.0 and vt100 0.16.2 are already in the cargo cache | The Codex and Grok TUIs are built on it, and Grok pairs it with the Rust ACP crate in one process. It draws a cell buffer and repaints only changed cells, so agent text cannot pass escape bytes to the terminal. One static binary, no runtime on lab machines | Slowest to write. Markdown, diff and editor widgets are assembled from crates. None of his projects use it yet |
| Go + Bubble Tea | go 1.26.1. bubbletea v1.3.10, lipgloss v1.1.0 and bubbles v1.0.0 in the module cache. 2 of his projects use it | Fast builds, one binary, good markdown rendering | No Go ACP library found on disk, so the client is written by hand. The view is rebuilt as one string per update (from memory, not checked) |
| Python + Textual | Python 3.14.7, uv 0.11.8. Textual is not installed. One Textual file in the rocco repo | Reuses the Python around it; rich ready-made widgets | A new dependency, the slowest start, the weakest under heavy streaming |
| TypeScript + Ink | node 25.9.0, bun 1.3.14, deno 2.9.6. ACP SDK 1.4.0 on disk | The ACP and Claude SDKs are TypeScript first, so protocol coverage comes quickest | A JavaScript runtime per muster process. I did not verify which renderer Claude Code uses |
| Python curses (v1) | Standard library | Fine for a dashboard | No streaming markdown, diff or editor widgets. Withdrawn |

## 3. Recommended package: the revised first implementation

**The call.** muster becomes a session host: A1 to A4, B1 to B4, C1 to C7, written in Rust with Ratatui as one binary, `muster`. The v1 parts listed at the top move into the same binary and still call `agent-patcher`, `rocco-agents` and `dsh-hub` for their JSON. Agents run as stdio child processes, so there is still no port.

**Why Rust.** The two terminals muster has to match on feel, Codex and Grok, are Ratatui. Eight agents are ACP, and Grok shows Ratatui and the Rust ACP crate working in one process. The libraries are already cached here. A single binary ships to lab machines the way agent-patcher's updates do.

**Why three drivers and not adapters.** Claude and Codex are 88% of the last 7 days' sessions (4,804 of 5,455). Their own protocols carry what the rail needs (per-message usage, rate limits, diffs, hook events), and a native driver runs the exact patched binary with nothing in between.

**Build order.** Each step ends with a live check.

| Step | Builds | Size | Live check |
|---|---|---|---|
| 0 | Rust workspace, manifests for 10 agents with a `driver` field, denylist, labels. `muster agents`, `muster routes`, `muster doctor` | S | `muster doctor` resolves a no-TUI command for 10 of 10. Zero banned ids. The DSH manifest refuses to start while its composed config names a banned route |
| 1 | `muster probe`: handshake with no prompt, for every agent and every Claude build | M | A capability sheet per agent. It settles each "still inferred" cell above: stdout is clean, usage updates are advertised, session load or resume exists |
| 2 | Drivers and the headless host: `muster run --json`, `muster chat --json`, the launcher (A4), launch record, `muster.turn.v1` rows from live events | L | The same prompt through claude, codex, grok and qwen each yields chunks, a turn end and tokens. A per-token route leaves one meter row with the launch's session id. The model the stream reports equals the route asked for |
| 3 | TUI, one session: launch screen (the v1 picker), conversation with streaming markdown, tool and diff cards, input with history, queue and interrupt, stats rail, identity line, changes panel with undo, `--snapshot` | L | A three-turn session with a file edit on a scratch repo, on claude, codex and grok. Rail numbers equal `muster run --json`, and for Claude equal the transcript's usage. Killing the child shows "agent exited" with no hang. A 5,000-line output under a pty does not flicker |
| 4 | Tabs and splits, background badges, route switch, cross-agent resume, the Fleet and Money tabs | L | Two agents side by side on two worktrees. A live route switch on Grok shows the new model in the next turn's reported model |
| 5 | DSH: the dock change from v1, and DSH hosted in muster once its patch row exists | M | As in v1, plus one hosted DSH turn on an allowed route |

**Day-one coverage (steps 0 to 3).** Polished on claude, codex, grok and agy, which hold 5,434 of the 5,455 sessions of the last 7 days (99.6%). qwen, kimi, copilot and muse run through the same ACP driver as it comes. DSH follows in step 5. gemini is greyed.

**New commands, each with its screen.** `muster probe` (doctor panel), `muster run --json` and `muster chat --json` (the session view), `muster sessions resume <id>` (resume list), `muster undo <session> <turn>` (changes panel).

**Security pass: what changes now that muster hosts sessions.**

- Still no listener. Children are stdio only. muster never starts `codex app-server --listen ws://`, `grok agent serve` or `kimi web`.
- muster advertises no client file-system or terminal capability over ACP. The schema has `fs/read_text_file`, `fs/write_text_file` and `terminal/create`; without them an agent cannot make muster read a key file or run a command for it. Test: a fake agent calling `fs/read_text_file` gets method-not-found.
- muster reads no credential. The launcher (A4) places the gateway key in the child's environment. Logins stay with the operator: on an auth-required reply muster shows the command (`grok login`, `kimi acp --login`) and waits.
- Agent text is untrusted. It is rendered into cells with control bytes stripped. Test: a fixture message holding a clipboard-write sequence and a title sequence changes neither.
- The permission stance is visible at all times. Allow-always rules live in muster's own 0600 policy file, per agent and folder.
- "Continue in another agent" quotes the earlier turns as data in a brief and never sends it without a keypress.
- muster's session log keeps numbers, ids and a pointer to the agent's own log, not the conversation text.

**What is still inference.** Every cell in the last column of the driver table, that prompt patches and hooks behave the same in no-TUI mode, and that a statusline command is not invoked there. Step 1 answers the first without a prompt; step 2's live check answers the other two.

## 4. Questions

1. **Stack.** I'll assume Rust with Ratatui, one binary. Say so if you want Go with Bubble Tea (your two existing TUI projects use it) or Python with Textual.
2. **Launcher.** I'll assume step 2 adds `rocco-agents exec` to project-rocco-code, and that the `claude`, `codex` and `grok` functions in `~/.zshrc` stay exactly as they are until the new command matches them on every lane. The alternative is a route table inside muster for the plain lanes only, with the six special Claude lanes left to the native launcher.
3. **Permissions.** I'll assume muster mirrors today's stance: bypass on, shown in the footer, with the changes panel and per-turn undo as the safety net and the approval card built but off. The alternative is ask-by-default for edits and commands inside muster.
