# Changelog

All notable changes to **Partita** (formerly AURA; the desktop shell's binary is `aura-ai`) are documented in this file. The macOS bundle is installed as `/Applications/AURA.app`, without a version in its name; release versions and build commit SHAs are recorded here and emitted in the application startup log (`~/.aura-ai/aura-ai.log` and stderr/selftest output).

## [Unreleased]
### Added
- Each release also ships the `partita` command line (and the `aura` alias) for macOS arm64, Windows x86_64 and Linux x86_64, packed by `scripts/package-cli.py`; the archives' SHA-256 lines are merged into the release's `SHA256SUMS.txt`. The updater manifests are unchanged.

### Changed
- **The product is now named Partita** (it was AURA; the AURA Lab at William & Mary develops it):
  - The CLI ships as `partita`; `aura` is built beside it as an alias that runs the same program, and its help, usage and messages say `partita`.
  - The web UI (title, header, menu bar popover, Setup, Context and Money text), the desktop windows, the menu bar item's menu and tooltip, notifications, `--version` and user-facing server messages say Partita.
  - Kept for compatibility: the crate names, `~/.aura-ai` and `AURA_HOME`, the `AURA_*` variables, `refs/aura/<session>/…`, the `X-Aura` header, the ledger schemas (`aura.launch.v1`, `aura.turn.v1`), the JSON field names and values (`outside_aura`, origin `"aura"`), cookie names, the repository, and the desktop bundle's identifier, update channel, file name (`AURA.app`) and release file names, which the in-app updater of installed copies matches.

## [0.9.0] - 2026-11-22
### Added
- **Interactive Tool Execution Pills & Inspector Drawers (`Sessions.tsx`, `sessions.css`):**
  - Added structured category badges with dedicated SVG icons along the Kinetic Execution Spine (`✻ Thought`, `>_ Run`, `✎ Edit`, `＋ Create`, `📄 Read`, `⌕ Search`, `↗ Fetch`).
  - Added dual-segment target + command readout showing both the workspace path and inline invocation command simultaneously.
  - Added click-to-expand inline **Tool Execution Inspector Drawers** (`.sx-step-drawer`) displaying full invocation commands, `+offset → duration` timing windows, dark-chrome terminal stdout/stderr output, full reasoning traces, and inline diff previews.
- **Model Reasoning Effort & Technical Impact Control (`Sessions.tsx`, `events.ts`, `sessions.css`):**
  - Added interactive 4-tier reasoning effort selector (`Low` · `Med` · `High` · `xHigh`) in the session composer bar (`data-testid="effort-control"`) with live route-variant switching via `api.setModel` and per-session persistence.
  - Added the **Effort & Technical Impact Popover** (`data-testid="effort-popover"`) detailing driver-specific wire protocols (`ClaudeStream` `thinking.budget_tokens`, `CodexAppServer` `reasoningEffort`, `ACP` `session/set_config_option`), output-token billing impact, TTFT latency, compaction rules (`clear_thinking_20251015`), and live session reasoning ratio (`✻ think / ↓ out`).
  - Added a live **Reasoning Share Meter** under `This turn` in the right readout panel.
- **Redesigned Precision Instrument App Icon (`apps/desktop/icons/build.py`):**
  - Replaced the legacy 3-line stick-A icon with the **AURA Precision Instrument Dial & 3-Hop Kinetic Routing Core** (anodized obsidian-carbon field, calibrated 240° context-strata gauge arc with amber compaction tick, and a 3-node Agent → Model → Provider circuit routing triad around a luminous emerald reticle).
- **Startup Version & Commit Logging (`apps/desktop/src/main.rs`, `apps/desktop/build.rs`):**
  - Embedded compile-time git commit SHA and UTC build timestamp into `aura-ai`, logging `aura-ai v0.9.0 (commit <sha>, built <timestamp>)` to stderr and `~/.aura-ai/aura-ai.log` while keeping the macOS app bundle named `/Applications/aura-ai.app`.

## [0.8.0] - 2026-11-22
### Changed
- **Kinetic Execution Spine & All-Pages Visual Hierarchy Sweep (`LiveTurn.tsx`, `Sessions.tsx`, `liveturn.css`, `sessions.css`, `tokens.css`):**
  - Replaced boxed `# | Step | Target | Time | Result` tables and the 4-box status card with a continuous vertical **Kinetic Execution Spine** (`.sx-tt.sx-spine`) and morphing **Kinetic Frontier Bar** (`.sx-frontier`).
  - Removed redundant `2.5px` top accent stripes across secondary cards in `Sessions`, `Routes`, `Context`, `Fleet`, `Money`, and `Doctor`, reserving signal accents for live focal surfaces.

## [0.7.0] - 2026-11-21
### Added
- **In-Frame Coding Agent Live Transition Console (`LiveTurn.tsx`, `events.ts`):**
  - Added `liveActivityOf` selector and in-frame live phase transitions (`Starting` → `Thinking` → `Tool Call` → `Running Tool` → `Needs You` → `Writing` → `Complete`) inside the framed transcript stage while retaining the bottom composer `WorkingLine`.
  - Removed the `1000px` centered width cap on `.sx-scroll > *` so turns span the full framed stage width.

## [0.6.0] - 2026-11-21
### Added
- **3-UI Precision Session Inspector (`Context.tsx`, `Trajectory.tsx`, `ContextHistory.tsx`, `Inventory.tsx`):**
  - Restored the Carbon Console UI across all screens and integrated the 3-UI Precision Session Inspector (`UI 1 · Turn Trajectory` 5-column waterfall, `UI 2 · Context History & Compaction Bridge`, `UI 3 · Latest Inventory` 5-segment hardware bank) with persistent dark-chrome bezels.
