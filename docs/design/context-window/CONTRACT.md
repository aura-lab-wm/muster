# Context window + Claude status line: contract (seam, 2026-11-16)

The operator picked **A · Stack** (canvas https://claude.ai/artifact/XifGgREHaRscZsVXjdd9N7; the
boards and renders are in this folder). He asked for two things, in his words: "i should be able
to always inspect the context that grows dynamically, like in a new window that shows the stack
... also tool calls and all the rest ... how many mcp ... how many tool calls", and "keep the same
prompt that claude code generates like tokens etc. during its use", which he confirmed means **his
Claude status line under the composer**.

The types are frozen in this seam commit:
- `muster_core::event::{ContextSnapshot, ContextCategory, ContextFile, ContextCount, ContextMcp,
  McpServerState, ContextMessages, NamedTokens, ToolCallCount}` and `Body::ContextUsage { snapshot }`
  (`crates/muster-core/src/event.rs`, sanitised in `Event::sanitized`);
- `web/src/api/types.ts`: `ContextSnapshot`, `ContextPoint`, `ContextView`, `StatusLineView`, and
  the `context_usage` event.

Sample payloads: `web/src/fixtures/context-sample.json` (a `ContextView`) and
`web/src/fixtures/statusline-sample.json` (a `StatusLineView` with his real status line output).

## What is PROVEN, and what is INFERRED

**PROVEN** on 2026-11-16 with Claude Code 2.1.325, through control requests only (no prompt sent,
no model call):
- `{"type":"control_request","request_id":…,"request":{"subtype":"get_context_usage","detail":"summary"|"full"}}`
  answers `control_response.response.subtype == "success"`, and its `response.response` carries:
  - `categories: [{id?, name, tokens, color, kind, isDeferred?}]`, `totalTokens`, `maxTokens`,
    `rawMaxTokens`, `autoCompactThreshold`, `isAutoCompactEnabled`;
  - `memoryFiles: [{path, type, tokens}]`;
  - `mcpTools: [{name, serverName, tokens, isLoaded}]`, `mcpInstructions`;
  - `agents: [{agentType, source, pluginId, path, tokens}]`;
  - `slashCommands: {totalCommands, includedCommands, tokens}`;
  - `skills: {totalSkills, includedSkills, tokens, skillFrontmatter: […]}`;
  - `messageBreakdown: {toolCallTokens, toolResultTokens, attachmentTokens, assistantMessageTokens,
    userMessageTokens, redirectedContextTokens, unattributedTokens, toolCallsByType: […],
    attachmentsByType: [{name, tokens}]}`;
  - `apiUsage`, `gridRows`, `model`.
- Category names seen: System prompt, System tools, MCP tools, MCP server instructions, MCP tools
  (deferred), System tools (deferred), Custom agents, Memory files, Skills, Messages, Autocompact
  buffer, Free space. Kinds seen: used, deferred, buffer, free.
- `{"subtype":"mcp_status"}` answers with a server list; statuses seen: connected, needs-auth, pending
  (65 servers on his Mac: 29 connected, 35 needs-auth, 1 pending).

**INFERRED (verify before relying on it):**
- `toolCallsByType` entry shape (it was empty because no turn was run);
- the exact `mcp_status` server fields (name, status, tools?);
- that both requests answer during and between turns without a model call or any effect on the turn;
- the category `id` field on every build.

The backend worker checks these, at no cost where possible, otherwise with at most 3 real turns
on a Claude plan route.

## Backend (crates, CLI, desktop shell)

1. **Claude driver** (`crates/muster-drivers/src/claude_stream.rs`, plus `Command` in `lib.rs`):
   - **New command.** `Command::ContextUsage` asks for a snapshot: send `get_context_usage
     {detail:"full"}` and `mcp_status`, each with its own request id (`muster-ctx-N`, `muster-mcp-N`)
     so they never collide with a pending model switch.
   - **The event.** When the context answer arrives (wait at most 3 s for the MCP answer, then go
     on without it), emit `Body::ContextUsage { snapshot }`.
   - **When.** Send it automatically after every turn's `result` in a Claude session, as well as
     on demand, and (2026-11-16, p10 ctx-live) WHILE a turn runs: after each main-agent API call
     that goes on to a tool (`message_delta.stop_reason` not `end_turn`/`stop_sequence`/`refusal`)
     and after each main-agent tool result; one request in flight, at most one per 2 s, the turn's
     end still asked for after its `result`. A mid-turn snapshot's `turn` is the running turn.
     PROVEN on claude 2.1.326 (real Haiku 5.5 turn with two Bash calls): answers 0.3-0.5 s after
     the call, the turn ran on.
   - **Mapping** into the frozen types:
     - category `id`: use the agent's id; if it has none, derive snake_case from the name;
     - `~/` for the user's home in memory file paths;
     - MCP: group by server, take `tokens_loaded` from `isLoaded`, and `tokens_deferred` from
       the deferred category; merge the per-server status from `mcp_status`;
     - `other` = redirected + unattributed.
   - **`tool_calls`:** the driver's own count of `tool_use` names in primary-agent messages
     (`parent_tool_use_id` null).
   - **Failures.** An error answer, or an older build that does not know the request: emit
     nothing, log a Notice once, and never end the session for it.
2. **Server** (`crates/muster-server`): the same auth and CSRF rules as every other session route.
   - **`GET /api/v1/sessions/{id}/context`** returns a `ContextView`:
     - `latest` is the last `context_usage` event in the session log, live or ended;
     - `series` has one point per API call (2026-11-16: each `usage` event with `context_used`;
       one per turn for an agent that reports once per turn): `n` (1, 2, ... over the session),
       `turn`, `call` (1, 2, ... inside the turn; 0 = before the first prompt), `t`, `total`,
       `cache_read` (the call's own: a figure above `total` is a turn's sum and is dropped),
       `trimmed` (the total fell with no `compaction` event in between), `end` (the turn's last);
       a usage that repeats the running turn's last total (Claude's `result`) adds no point;
     - `latest_in_turn` (the breakdown was taken while a turn ran), `running` (`{turn, api_calls,
       tool_calls, mcp_calls}` of the turn in progress, else null), `turn_tools` (`[{turn, calls,
       mcp_calls}]` per finished turn), `rev` (+1 per change), `changed_at` (unix ms, live only);
     - `latest.tool_calls[]`: `{name, calls, server?}` for every agent; where the snapshot has no
       per-tool tokens, muster adds `call_tokens`, `result_tokens` (chars/4 of the title + diff and of
       the output) and `est: true`; every `latest.mcp.servers[]` entry carries `calls`;
     - MCP attribution: `mcp__<server>__<tool>`, and for an ACP tool named only by its kind, the
       title forms `mcp__s__t`, `MCPTool(s__t)` and `t (s MCP Server)` (INFERRED forms);
     - for agents other than Claude: `supported:false`, `reason` set, `series` still filled.
   - **`POST /api/v1/sessions/{id}/context/refresh`** sends `Command::ContextUsage` to a live Claude
     session. It answers 202, or 409 if the session is not live or not Claude.
   - **Live push (WS `/ws`).** Every change of a live session's view goes out as
     `{"type":"context","session","rev","from","view","points"}`, at most one per 250 ms per
     session: `view` is the document without `series` (and without `latest` / `turn_tools` when
     unchanged since the previous push), `points` the points numbered `from` and up. A page holding
     points up to `from - 1` drops its points from `from` on and appends these; a larger `from`, a
     reconnect or a `resync` reads the document again (`web/src/state/useContextView.ts`).
   - **CLI.** `muster sessions context <id> --watch [--json]` follows the session's transcript
     (`transcript::read_from`, by offset): the breakdown, then one line (or document) per change,
     until the session ends.
   - **`GET /api/v1/sessions/{id}/statusline?cols=N`** returns a `StatusLineView`:
     - **Claude sessions only.** The command comes ONLY from the `statusLine` setting, read with
       Claude Code's precedence: `<cwd>/.claude/settings.local.json` > `<cwd>/.claude/settings.json`
       > `~/.claude/settings.json`. It must be `type:"command"`; also read `refreshInterval`, in
       seconds.
     - **Never** take a command, path or environment variable from the request. `cols` is clamped
       to 40..400 and only sets `COLUMNS`.
     - **Input.** Build Claude Code's status-line input JSON from the session, and verify the exact
       field set against the installed Claude Code binary first (strings near
       `context_window_size`, `used_percentage`, `exceeds_200k_tokens`). The known fields are:
       - `hook_event_name:"Status"`, `session_id` (Claude's), `transcript_path` (if the file
         exists), `cwd`, `model{id,display_name}`, `workspace{current_dir,project_dir}`, `version`,
         `output_style{name}`;
       - `cost{total_cost_usd,total_duration_ms,total_api_duration_ms,total_lines_added,total_lines_removed}`;
       - `context_window{total_input_tokens,total_output_tokens,context_window_size,used_percentage,remaining_percentage,current_usage{input_tokens,output_tokens,cache_creation_input_tokens,cache_read_input_tokens}}`;
       - `exceeds_200k_tokens`.
     - **Running it.** Run it the way Claude Code does (the user's shell, `sh -c` on Unix,
       `cmd /C` on Windows) in the session's cwd, with JSON on stdin and a 3 s timeout. Kill the
       process group on timeout, cap stdout at 16 KiB, and drop stderr.
     - **Output.** Keep only SGR escapes (`ESC[…m`) and `\n`; strip every other control sequence
       (OSC, cursor moves).
     - **Caching.** Cache per session for `refresh_ms` (at least 300 ms), with one run in flight
       per session.
     - **Security.** Do an adversarial pass and prove it: a hostile Origin or DNS-rebinding Host
       is refused like the other routes, request input cannot reach the command, and a hanging
       command is killed.
3. **CLI** (`crates/muster`):
   - `muster sessions context <id> [--json] [--refresh]` prints the stack: categories with tokens
     and % of the window, deferred, MCP counts, top servers, and tool calls;
   - `muster sessions statusline <id> [--cols N]` prints the ANSI rows.
4. **Desktop shell** (`apps/desktop`):
   - `/desktop/context?session=<uuid>` opens or focuses a second window, label `context-<uuid>`,
     1280×860 (min 980×640), at `<origin>/#/context/<uuid>`, titled "Context · muster".
   - It gets the same navigation guard and hardening as the main window, and no new IPC.
   - The path is accepted in that exact shape, from the main window and the popover only, like
     `/desktop/open`.
   - Unit-test the path parsing in `tray_logic.rs`; `--selftest` stays ok.
5. **Test fixture:** `tests/fixtures/agent_claude.py` gets modes that answer `get_context_usage`
   and `mcp_status` with the PROVEN shapes, so the driver, server and E2E tests run with no real
   agent.

## Frontend (web)

1. **Route `#/context/<session>`.** A standalone page with no app nav (it is its own window) that
   follows `A-Stack-Inspector.dc.html` and the PNGs closely.
   - **Left: the memory-map column.**
     - A full-scale 1M bar with the hatched autocompact buffer above an orange "COMPACTS AT 80%"
       line (`--attn` is ONLY for this line and needs-you).
     - A funnel to a zoomed stack of the used part, with leader-line labels (tokens · % of the
       window) and a MESSAGES bracket.
     - The deferred ghost stack beside it.
   - **Right side.**
     - **Header:** agent, build, model and route chips; a live dot; "updated after turn N · Xs ago";
       a Refresh button (the POST above).
     - **KPI row:** used, % of the window, read from cache, to compaction, tool calls, MCP
       connected/total.
     - **"Grew over N turns":** the series, with trims marked.
     - **Tool calls:** `tool_calls` joined with `messages.tools_by_type` tokens; an `mcp__<server>__x`
       tool shows as "MCP · <server>".
     - **MCP:** a status bar (connected, needs login, pending), in context vs deferred, and the top
       servers by tokens.
     - **Loaded on demand.**
     - **Memory, skills and agents.**
   - **Live updates:** update on `context_usage` and `usage` events through the existing store/WS,
     and refetch on focus.
   - **Empty state:** "The first breakdown arrives after the first turn" with Refresh.
   - **Other agents:** the growth chart and KPIs from usage events, plus a quiet note that only
     Claude Code reports a breakdown.
2. **Session screen.**
   - **Entry button:** a "Context ↗" button (stack glyph) at the right end of the context tape.
     - In the desktop app it navigates to `/desktop/context?session=<id>`, the same mechanism the
       popover uses.
     - In a browser: `window.open("/#/context/<id>", "muster-context-<id>", "popup,width=1280,height=860")`.
   - **Status line strip:** under the composer, Claude sessions only.
     - Poll `GET /statusline?cols=` every `refresh_ms` while the view is visible: pause when hidden,
       stop when the session ends, and keep one request in flight at most.
     - Render ANSI SGR as spans safely: escape all text; 16, 256 and truecolor foreground; bold,
       dim, italic, underline; reset.
     - Use a dark strip (`--chrome`) in both themes, with the caption "Your Claude status line ·
       <command> · every N s".
     - Show errors quietly in the caption, and never shift the layout. Hide the strip when it is
       unsupported.
3. **Tests (vitest):**
   - the ANSI parser, including escaped `<script>` and stripped non-SGR sequences;
   - the context view model: rows, % of the window, zoom scale, trims, the MCP tool label;
   - the entry button in the desktop and browser paths;
   - status-line polling: it pauses when hidden and keeps a single request in flight.
4. **Design rules:** Fira Sans for text, Menlo for code; tokens only (`web/src/styles/tokens.css`),
   with no colour literals outside the status-line spans; light and dark themes; no layout shift;
   it must fit 1280×860 with no page scroll.

## All agents, same UI (operator, 2026-11-16: "the context analyzer and mcp as well as tool calls, is available for all the coding agent with no change whatsoever in the UI")

The window, the KPIs, the tool calls and MCP are the same for EVERY agent (Claude, Codex, Grok, agy,
Qwen, Kimi, Copilot, Muse, DSH). The UI never branches on the agent: it renders one `ContextView`
shape, and a section the agent does not report keeps its place and says "not reported by <Agent>".
The status line strip stays Claude-only (it is HIS Claude status line).

Seam changes (lead, this commit):
- `Body::ToolCall` gains `tool: Option<String>`, the agent's own tool name (serde default, so old
  logs still read). The drivers fill it: Claude with the `tool_use` name (`Bash`,
  `mcp__<server>__<tool>`); Codex with `shell` / `apply_patch`; ACP with the tool call's `kind`.
- `ContextView` gains `origin: "agent" | "muster"` and `not_reported: string[]`.
  The `not_reported` ids are: system_prompt, system_tools, custom_agents, memory_files, skills,
  slash_commands, messages_split, deferred, autocompact, mcp_tools.
- Fixture `web/src/fixtures/context-codex-sample.json`: a Codex view that muster built.

Backend (the ctx-back worker):
- **Tool calls**, for every agent, are counted by the SERVER from the session's `tool_call` events,
  by `tool` (falling back to the `kind` name). This replaces the driver-side count; Claude's
  `tools_by_type` tokens stay as an extra.
- **Codex driver:** map the `mcpToolCall` items to `ToolCall` with
  `tool: "mcp__<server>__<tool>"`, and map `webSearch` and other tool-like item types too (read
  the installed Codex's protocol schema: `codex app-server generate-json-schema --out <dir>`).
  Today they are unmapped.
- **Snapshot for agents other than Claude:** `origin:"muster"`, built from:
  - the latest `usage` event: `total` = `context_used`, `max` = `context_size` (Codex reports
    `modelContextWindow`);
  - categories: `in_context` (`total`) and `free_space`;
  - the counted tool calls;
  - MCP servers from (a) the MCP tool calls seen, with status "used", and (b) the agent's own MCP
    config.
- **MCP config:** the agent manifest (`agents/*.toml`) gets an optional list of
  `{ path, format }` with format `codex-toml` (`[mcp_servers.<name>]`) or `json-mcpServers`
  (`{"mcpServers": {<name>: …}}`), read for server NAMES only, status "configured". Never read or
  return values (they hold tokens). Check every installed agent's real config location read-only
  and fill the manifests you can prove; report the ones you cannot.
- **`not_reported`** lists what the agent did not report. Claude: `[]`, unless a request failed.
- **CLI:** `muster sessions context` works for every agent.

Frontend (the ctx-front worker):
- Exactly ONE layout for every agent. Every section is always present; missing data shows "not
  reported by <Agent>" in that section's own body, at the same size, with no layout shift.
  - The memory-map column shows the agent's categories: for an muster-built view that is
    "In context" plus free space.
  - The compaction line shows only when `autocompact_threshold` is set. Otherwise it reads
    "compaction: not reported" in the same place.
- The "Context ↗" entry is on every agent's session, not only Claude's.
- Render the Codex fixture too, at 1280×860, and check that it uses the same layout as Claude's.
