# Changelog

All notable changes to **Muster** (formerly Partita, and before that AURA) are documented in this file. Entries written before the rename keep the names they used then. The macOS bundle is installed as `/Applications/Muster.app`, without a version in its name; release versions and build commit SHAs are recorded here and emitted in the application startup log (`~/.muster/muster-app.log` and stderr/selftest output).

## [Unreleased]
### Added
- Each release also ships the `partita` command line (and the `aura` alias) for macOS arm64, Windows x86_64 and Linux x86_64, packed by `scripts/package-cli.py`; the archives' SHA-256 lines are merged into the release's `SHA256SUMS.txt`. The updater manifests are unchanged.

### Changed
- **The product is now named Muster** (it was Partita, and AURA before that; the AURA Lab at William & Mary, which develops it, keeps its name). Everything that carried the old name follows, with the old names read for one release so installed copies, scripts and saved data keep working:
  - CLI: the command is `muster`. `partita` and `aura` are built beside it as aliases that run the same program, for one release; they print `muster` in usage and messages.
  - Crates: `aura-core`, `aura-drivers`, `aura-server`, `aura` (library `aura_cli`) are now `muster-core`, `muster-drivers`, `muster-server`, `muster` (`muster_cli`); the desktop crate and binary `aura-ai` is `muster-app`.
  - Desktop app: bundle `Muster.app`, product name `Muster`, identifier `edu.wm.aura-lab.muster`; installers and release files are `Muster-<version>-…`; the updater manifest URL is `https://github.com/aura-lab-wm/muster/releases/latest/download/latest.json` (the repository is renamed; GitHub redirects the old address, including release downloads). The manifest format is unchanged. An installed copy from before the rename checks for `AURA.app` in an update archive, so install the first Muster release by hand once.
  - Data folder: `~/.aura-ai` is now `~/.muster`, and `AURA_HOME` is `MUSTER_HOME`. On the first start, if `~/.muster` does not exist and `~/.aura-ai` does, the folder is renamed in place and one line is logged to stderr; if both exist, `~/.muster` is used and `~/.aura-ai` is left alone. Nothing is deleted.
  - Environment: every `AURA_*` variable is now `MUSTER_*`; the old name is read when the new one is unset (one helper, `muster_core::env`).
  - Snapshots: new snapshot refs are `refs/muster/<session>/…`; snapshots under `refs/aura/<session>/…` are still listed, undone to and pruned. The work tree's turn log is `muster-turns.jsonl`; `aura-turns.jsonl` is still read.
  - HTTP: the CSRF header is `X-Muster: 1`; the server also accepts `X-Aura: 1` for one release (both force a CORS preflight; the Origin and Host checks are unchanged). The session cookie is `muster_session_<port>`.
  - JSON: the ledger schemas are `muster.launch.v1` and `muster.turn.v2`, and the context origin value `"aura"` and the field `outside_aura` are now `"muster"` and `outside_muster`. Rows written under the old schema names are read the same way, and the cache analysis still accepts `"aura"` as a source label.
  - Web: `localStorage` keys `aura-*` are copied once to `muster-*` and removed.
  - Workflows, packaging and scripts: artifact and asset names, `scripts/package-cli.py` (the archive holds `muster`, `partita` and `aura`), `scripts/download-stats.py` and the download alerts. The alert workflow reads `MUSTER_DOWNLOAD_NOTIFY_URL` and `_SECRET`, falling back to the `AURA_` secrets. The deployed Worker keeps its name `aura-download-notifier` and its sender address.
  - Version stays 0.9.0.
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
