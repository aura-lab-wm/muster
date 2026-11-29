# Context edits with versions: open, change, resume (design, 2026-11-17)

The operator, verbatim:
- "also for each mcp/skills/sysprompt we can access them and change them on the spot to see what happens when we resume the work"
- Resuming: "the same session contionue with the new setting but the original one gets' versioned so each subsequent change can alwasy be reintroduced if not good"
- MCP writes: "Yes, scoped + versioned"
- Standing: "not even attempt any fake shit....you either do good solid real work or nothing". Every proof uses real agents, real MCP servers and real sessions (plan routes, minimal prompts). Unit tests may use fixtures; live acceptance never does.

Defaults he did not override: changes apply to the session only (no profiles yet), and muster never writes his config files except the one scoped key below.

## Proven facts (2026-11-17, Claude Code 2.1.326, his real HOME, no model call unless stated)
- **`mcp_toggle`** (`{"subtype":"mcp_toggle","serverName":<mcp_status name>,"enabled":bool}`) switches a server live in the running process.
  - Measured on openalex: status disabled, connected 34 → 33, its 5 tools (12,084 deferred tokens) leave `get_context_usage`, total 50,667 → 50,281. Back on: everything restored.
  - **It persists:** Claude writes `projects[<session folder>].disabledMcpServers` in `~/.claude.json` (created `["openalex"]`, then `[]` after re-enabling). It writes nothing else.
- **`--resume <id>` with new flags** (`--append-system-prompt …`) loads the whole history before any prompt (messages 29,018 tokens), and `get_context_usage` answers at once.
  - An appended system prompt does NOT show in the breakdown until a real turn.
  - Resuming appends 2 lines to the transcript.
- **ACP `loadSession`:** true for agy, grok, kimi, muse and qwen (probe sheets); false for copilot.
- **Codex** app-server has `thread/resume`. Its per-session MCP, skills and instructions overrides are INFERRED until probed on a real Codex session.

## Model
- **ContextVersion** `{n, at_turn, created_at, reason, changes: {mcp_off: [names], skills_off: [names], commands_off, agents_only, system_prompt: {append|replace: text}, memory_off: [paths]}, applied_via: "live"|"resume", claude_folder_key?: {path, disabledMcpServers}}`.
- Stored append-only in `~/.muster/sessions/<id>/context-versions.jsonl` (0600). v1 = how the session started.
- **Apply** (between turns, never mid-turn) creates v(n+1) = the current version plus pending changes.
  - Claude: MCP through `mcp_toggle` (live, no restart). Everything else through a graceful stop, then a restart with `--resume <agent session id>` and the version's flags. The same muster session continues.
  - A `context_version` event goes into the transcript, and shows as a marker on the timeline and the over-time chart.
- **Bring back vN** = a new version whose changes equal vN's. For Claude it writes the folder's `disabledMcpServers` back to vN's value through `mcp_toggle` for each differing server.
- **Preview before applying:** MCP changes show their real breakdown delta with no turn (Claude live, then revert if not applied; or a breakdown taken after apply). System-prompt and skill changes say "shows after the next turn". A cache warning shows when tools or the prompt change ("the next turn re-reads ~N tokens without cache").

## Per-agent capability (same UI; what an agent can't do says so in place)
| Agent | MCP | Skills/commands | System prompt | Memory | Resume |
|---|---|---|---|---|---|
| Claude | live `mcp_toggle` (proven) | `--disable-slash-commands`, settings overlay (probe per skill) | `--append-system-prompt` / `--system-prompt` (proven mechanics) | `--setting-sources` (probe) | `--resume` (proven) |
| Codex | `-c` overrides at app-server start (probe) | (probe) | `developerInstructions` (probe) | (probe) | `thread/resume` (probe) |
| Grok | muster-owned GROK_HOME managed config (exists) | by name (exists) | (probe) | (probe) | `session/load` (loadSession true) |
| agy, Kimi, Muse, Qwen | ACP `session/new.mcpServers` + config (probe) | (probe) | (probe) | (probe) | `session/load` |
| Copilot, DSH | not changeable / read-only until proven | | | | |

## UI (on top of the core sample, PR #21)
1. **Open any layer:** a drawer with the system prompt (recorded), an MCP server's tools with per-tool tokens, a skill's description and size, memory files, agents and commands. Read-only, every agent.
2. **Pending changes bar:** "−3 MCP servers · −2 skills · prompt +1 line", with Preview and Apply.
3. **Versions list:** v1…vN, each with when, the turn, what changed and its context total; any one can be brought back.
4. **Markers:** each version on the over-time chart and in the transcript.

CLI: `muster sessions context versions <id>`, `muster sessions context apply <id> --mcp-off X --append-prompt …`, `muster sessions context restore <id> <n>`.

## Acceptance (real only)
- A real Claude session in a scratch folder on a plan route: switch off a real MCP server (v2), add a prompt line (v3), bring back v1.
- Each step's `get_context_usage` and the scoped `~/.claude.json` key are shown before and after, and the conversation continues in the same session (a real "say ok" turn after each apply).
- Then the same for Codex and Grok, for whatever they really support.
