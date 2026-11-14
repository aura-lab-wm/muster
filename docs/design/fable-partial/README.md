# Fable 5.2 (max) design pass — partial

Stopped on 2026-11-14 when the operator's Fable usage limit was hit (resets 2026-11-19 09:00 ET). No design doc was written. What it produced:

- `mockups/session-dark.{html,png}`, `mockups/session-light.{html,png}` — the Session screen at 120 columns, rendered headless from terminal-accurate HTML. This is the visual baseline for the TUI.
- `gen/` — the Python generators for those mockups (palette, parts, screens, contrast checks).
- `render/` — the headless Playwright renderer.
- `recon/` — `--help`/`--version` of claude, codex and grok, plus idle-screen captures of the Claude Code (120x40, 80x24) and Grok TUIs taken in a pty (no prompt typed).
