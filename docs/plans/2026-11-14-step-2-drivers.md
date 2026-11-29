# Step 2: drivers, headless host, launcher (2026-11-14)

Source design: `docs/brainstorm/2026-11-14-v2-session-host.md` (A1–A4, B1–B4, security pass). Visual baseline for step 3: `docs/design/fable-partial/mockups/session-dark.png`. This step has no TUI; it is the engine and its CLI, so every capability is runnable and testable headless before the TUI draws it.

## Settled by the step-1 probe (PROVEN 2026-11-14)
- All 9 probed agents keep stdout clean when called directly (no bytes before the first JSON frame).
- Claude Code needs `--verbose` with `-p --output-format stream-json`, and emits no `system/init` until the first user message (only hook events).
- Codex `app-server`: `initialize` → `initialized` notification → `model/list` works; no thread started.
- ACP `loadSession`: grok, agy, qwen, kimi, muse, gemini true; copilot false.
- DSH is refused (acp profile missing; composed config names a banned default).
- Open: whether ACP agents send `usage_update` during a session (needs a prompt; this step settles it).

## Crate layout (extends steps 0–1, does not replace them)
- `muster-core` (exists): registry, manifests, denylist, labels, guard, doctor, rpc, proc, probe, paths. Add `event` (the normalized model below), `snapshot` (per-turn git snapshots), `record` (launch record and `muster.turn.v1` rows).
- `muster-drivers` (new): the `Driver` trait and three implementations: `acp`, `claude_stream`, `codex_app_server`. Depends on `muster-core`. tokio, one task per child for stdout, one for stderr, one writer.
- `muster` (exists): adds `run`, `chat`, `undo`, `sessions` subcommands.
- `muster-tui` (step 3, not now).

## Normalized event model (`muster_core::event`)
One enum, serde-tagged (`"type"`), every variant carries `session` (muster session id) and `t` (ms since session start). Unknown driver payloads are never dropped silently: they become `Raw` only when `--raw` is set, and are counted otherwise.

| Variant | Fields | ACP source | Claude stream source | Codex source |
|---|---|---|---|---|
| `SessionStarted` | agent, build, route, model_reported, agent_session_id, capabilities | `initialize` + `session/new` result | `system/init` | `initialize` + `thread/start` |
| `Chunk` | role (`agent`\|`thought`), text | `agent_message_chunk`, `agent_thought_chunk` | `stream_event` content deltas (text, thinking) | `item/agentMessage/delta`, reasoning deltas |
| `MessageEnd` | role | end of chunk run | `content_block_stop` / `assistant` | item completed |
| `ToolCall` | id, kind (`read`\|`edit`\|`search`\|`run`\|`fetch`\|`think`\|`other`), title, status, locations[] | `tool_call` | `tool_use` block | `item/commandExecution`, `item/fileChange` started |
| `ToolUpdate` | id, status (`pending`\|`running`\|`ok`\|`failed`), output_delta?, diff? {path, old, new} | `tool_call_update` (+ `Diff`) | `user` `tool_result` | item updates, `turn/diff/updated` |
| `Plan` | entries[{text, status}] | `plan` | TodoWrite tool input (best effort) | plan updates if present |
| `Usage` | input, output, thought, cache_read, cache_write, context_used, context_size, cost_usd?, source (`stream`\|`estimate`) | `usage_update` (used, size, cost) | `message_delta.usage` / `result.usage`, `result.total_cost_usd` | `thread/tokenUsage/updated` |
| `RateLimit` | window, used_pct, resets_at | — | — (plan windows come from dsh-hub later) | `account/rateLimits/updated` |
| `PermissionRequest` | id, tool, title, options[] (`allow_once`, `allow_always`, `reject_once`, `reject_always`) | `session/request_permission` | `--permission-prompts host` prompts | `item/*/requestApproval` |
| `PermissionDecided` | id, option, by (`policy`\|`user`) | — | — | — |
| `Compaction` | before, after | `compaction_update` | compaction system event if any | — |
| `TurnEnd` | stop_reason, duration_ms | `session/prompt` result | `result` | `turn/completed` |
| `Error` | kind (`auth`\|`rate_limit`\|`cap`\|`offline`\|`protocol`\|`agent`), message, retryable | JSON-RPC error | `result` is_error / non-zero exit | error notifications |
| `Exited` | code, signal | child exit | child exit | child exit |

All text fields pass `muster_core::sanitize` (control and escape bytes stripped) before they leave the driver.

## Commands into a session
`Prompt{text}`, `Steer{text}` (Codex `turn/steer`; Claude: next stream-json user frame; ACP: queue until `TurnEnd`), `Cancel` (ACP `session/cancel`, Codex `turn/interrupt`, Claude: SIGINT to the child), `PermissionResponse{id, option}`, `SetModel{model}` (ACP `session/set_config_option` where advertised; otherwise `Error{kind: agent}`), `Close`.

## Driver trait
```rust
pub trait Driver: Send {
    /// Spawn the child (through the launcher), perform the handshake and open a session.
    async fn start(&mut self, spec: &LaunchSpec) -> Result<SessionInfo>;
    /// Send one command; events arrive on the receiver given at construction.
    async fn send(&mut self, cmd: Command) -> Result<()>;
    /// Graceful close, then kill the process group after a grace period; always reaps.
    async fn close(&mut self) -> Result<ExitInfo>;
}
```
`LaunchSpec`: agent, build, route, cwd, permission policy (`bypass` default, `ask`), muster session id. Events go to a `tokio::sync::mpsc::Sender<Event>`.

ACP client capabilities stay all false (no `fs/*`, no `terminal/*`). An agent calling them gets JSON-RPC `-32601`.

## Permission policy
- `bypass` (default, matches today's stance): muster answers every `PermissionRequest` with `allow_once`, emits `PermissionDecided{by: policy}`, and the footer of step 3 shows BYPASS.
- `ask`: the request is emitted and the driver waits for a `PermissionResponse` command (in `muster chat`, a JSON line on stdin).
- Claude uses `--permission-prompts host` in both modes so the decision always flows through muster (never `--dangerously-skip-permissions`; that is what the `~/.claude/bin/claude` wrapper adds, so muster calls `~/.local/bin/claude` directly).

## Launcher: `rocco-agents exec` (project-rocco-code)
`rocco-agents exec <agent> --route <id> [--session <muster id>] -- <argv...>`: resolves the route from the live catalogue, sets exactly what that agent needs for that route (endpoint, the env NAME that holds the gateway key — the key itself is loaded by rocco-agents from its usual place, never passed on muster's command line), exports `ROCCO_SESSION_ID`, then `execvp`s the binary with stdout untouched (prints nothing itself; diagnostics to stderr only, prefixed). Plan routes (Anthropic, codex, grok, kimi defaults) need no launcher: muster spawns the binary directly with the route's `--model`/`-m`.

## Records
- `~/.muster/launches.jsonl` (0600): one row per start: muster session, agent, build, version, route, billing class, cwd, pid, start, end, exit, agent_session_id.
- `~/.muster/turns.jsonl` (0600): `muster.turn.v1` per `TurnEnd`: session, turn, model_reported, input, output, thought, cache_read, cache_write, context_used, context_size, cost_usd (only when the stream reports it), `est` (bool), source.
- No conversation text is stored by muster.

## Per-turn snapshot and undo
At each `Prompt`, if cwd is inside a git work tree, `muster_core::snapshot` records the work tree (index + untracked, respecting .gitignore) as a commit object under `refs/muster/<session>/<turn>` without touching HEAD, the index or the stash. `muster undo <session> <turn>` restores the work tree to that snapshot (refuses on a dirty tree unless `--force`, and snapshots the current state first so undo is itself undoable). `muster sessions [--json]` lists sessions and turns with their refs.

## CLI
- `muster run <agent> [--build B] [--route R] [--cwd D] [--ask] --prompt "…" [--json] [--raw]`: one turn, events as JSONL on stdout (or a plain transcript without `--json`), exit 0 on `TurnEnd`, non-zero with an `Error` event otherwise.
- `muster chat <agent> [...] --json`: stdin JSON lines are commands (`{"type":"prompt","text":…}`, `{"type":"cancel"}`, `{"type":"permission","id":…,"option":…}`, `{"type":"close"}`), stdout JSON lines are events.
- `muster undo`, `muster sessions` as above.

## Live checks (each must be run and its output reported)
1. `muster run claude --route haiku-5.5 --prompt "Reply with exactly: pong" --json` yields `SessionStarted` (model_reported names Haiku 5.5), `Chunk`s, `Usage`, `TurnEnd`.
2. The same through codex (plan default) and grok (plan default).
3. qwen through the cheapest metered gateway route (`claude-nearai-qwen3.8-27b-abliterated`, $0.04/$1.35 per 1M) via `rocco-agents exec`: the run succeeds and exactly one new meter row in `~/.config/rocco/meter/spend.jsonl` carries the launch's `ROCCO_SESSION_ID`.
4. For every run: `model_reported` equals the route asked for, or the run shows a mismatch banner event.
5. One ACP agent run settles whether `usage_update` arrives (record PROVEN yes/no per agent run).
6. `muster run` with `--ask` on a fake agent that requests a permission waits for the response; with bypass it auto-allows and logs `PermissionDecided{by: policy}`.
7. Snapshot/undo on a scratch git repo: edit, undo, redo.
8. Killing the child mid-turn yields `Exited` and no hang; `muster run` exits non-zero within 2 s.
DSH stays refused by the guard; it is not run.

## Tests
Fake agents under `tests/fixtures/` grow full turns: ACP (`session/new`, `session/prompt` with chunks, tool calls, a permission request, usage, end), Claude stream (init after first user frame, deltas, tool_use/tool_result, result with usage and cost), Codex (thread/start, turn/start, deltas, approval request, token usage, turn/completed). Golden JSONL comparisons for each. Per-child fixture arguments, never process-global env (see the step-1 race).
