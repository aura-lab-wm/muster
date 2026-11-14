# aura-ai

One terminal app that runs every coding agent we use — plain or patched, on any route — inside its own TUI, with the same live stats for each (context, cache, tokens, billing class, cost, plan windows, balances).

Command: `aura`. Status: **CLI foundation** (steps 0 and 1 of the v2 build order): `aura agents`, `aura routes`, `aura doctor`, `aura probe`. The TUI and the drivers come later.

- `docs/brainstorm/2026-11-14-v1-conductor.md` — first brainstorm (aura as a launcher over the existing tools).
- `docs/brainstorm/2026-11-14-v2-session-host.md` — revision: aura hosts each agent session in its own TUI (ACP for most agents, native protocols for Claude Code and Codex). Defaults taken: Rust + Ratatui, a stdout-clean `rocco-agents exec` launcher, permissions on bypass with per-turn undo.

Agents in scope: claude (and its patched builds), codex, grok, agy, qwen, kimi, dsh, copilot, muse.

## Build

Rust workspace: `crates/aura-core` (registry, manifests, denylist, labels, routes, doctor, probe) and `crates/aura` (the CLI). Manifests are `agents/<name>.toml`, embedded at build time.

```
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
cargo run -p aura -- doctor --json
```

No daemon, no listener, no credential read. `aura routes` gets the gateway catalogue from `rocco-agents catalog --json` (set `AURA_ROCCO_AGENTS` to point at a checkout), and patch state from `agent-patcher status` (`AURA_AGENT_PATCHER`). Probe sheets go to `~/.aura-ai/probe/<agent>.json` (`AURA_HOME` moves the directory).
