# aura-ai

One terminal app that runs every coding agent we use — plain or patched, on any route — inside its own TUI, with the same live stats for each (context, cache, tokens, billing class, cost, plan windows, balances).

Command: `aura`. Status: **design phase**, nothing built yet.

- `docs/brainstorm/2026-11-14-v1-conductor.md` — first brainstorm (aura as a launcher over the existing tools).
- `docs/brainstorm/2026-11-14-v2-session-host.md` — revision: aura hosts each agent session in its own TUI (ACP for most agents, native protocols for Claude Code and Codex). Defaults taken: Rust + Ratatui, a stdout-clean `rocco-agents exec` launcher, permissions on bypass with per-turn undo.

Agents in scope: claude (and its patched builds), codex, grok, agy, qwen, kimi, dsh, copilot, muse.
