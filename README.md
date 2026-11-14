# aura-ai

One terminal app that runs every coding agent we use — plain or patched, on any route — inside its own TUI, with the same live stats for each (context, cache, tokens, billing class, cost, plan windows, balances).

Command: `aura`. Status: **headless host** (steps 0 to 2 of the v2 build order): `aura agents`, `aura routes`, `aura doctor`, `aura probe`, and now `aura run`, `aura chat`, `aura undo`, `aura sessions` over three drivers (ACP, Claude stream-json, Codex app-server). The TUI comes next.

- `docs/brainstorm/2026-11-14-v1-conductor.md` — first brainstorm (aura as a launcher over the existing tools).
- `docs/brainstorm/2026-11-14-v2-session-host.md` — revision: aura hosts each agent session in its own TUI (ACP for most agents, native protocols for Claude Code and Codex). Defaults taken: Rust + Ratatui, a stdout-clean `rocco-agents exec` launcher, permissions on bypass with per-turn undo.

Agents in scope: claude (and its patched builds), codex, grok, agy, qwen, kimi, dsh, copilot, muse.

## Build

Rust workspace: `crates/aura-core` (registry, manifests, denylist, labels, routes, doctor, probe, event model, snapshots, records), `crates/aura-drivers` (the `Driver` trait, the three drivers, launch planning, `Session`) and `crates/aura` (the CLI). Manifests are `agents/<name>.toml`, embedded at build time.

```
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
cargo run -p aura -- doctor --json
```

No daemon, no listener, no credential read. `aura routes` gets the gateway catalogue from `rocco-agents catalog --json` (set `AURA_ROCCO_AGENTS` to point at a checkout), and patch state from `agent-patcher status` (`AURA_AGENT_PATCHER`). Probe sheets go to `~/.aura-ai/probe/<agent>.json` (`AURA_HOME` moves the directory).

## Headless host

```
aura run claude --route haiku-5.5 --prompt "Reply with exactly: pong" --json   # one turn, JSONL events
aura chat grok --json                                                           # JSON commands on stdin
aura sessions --json            # sessions, turns, snapshot refs
aura undo <session> 1           # restore the tree before turn 1 (itself undoable: `aura undo <session> undo-1`)
```

Events are flat JSON (`session`, `t`, `type`, ...); see `crates/aura-core/src/event.rs`. `user_prompt {text, steer}` is emitted by `aura web` only (the transcript's "You" line), never by a driver. Permissions default to bypass (aura answers `allow_once` and logs `permission_decided` by `policy`); `--ask` waits for `{"type":"permission","id":..,"option":..}` on stdin. aura records `~/.aura-ai/launches.jsonl` and `turns.jsonl` (0600, no conversation text) and keeps a git ref per turn under `refs/aura/<session>/`. Gateway routes launch through `rocco-agents exec`, which loads the gateway key itself. Step-2 notes: `docs/plans/2026-11-14-step-2-drivers.md`.
