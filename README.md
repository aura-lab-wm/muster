<div align="center">

<img src="docs/showcase/muster-icon.png" alt="Muster" width="112" height="112" />

# Muster

### One blazing-fast native workspace for every coding agent.

Muster is developed by the AURA Lab at William &amp; Mary, led by Antonio Mastropaolo.

**Stop juggling terminal tabs, mystery prompt-cache busts, and blind token bloat.**<br />
Run **Claude Code, Codex, Grok, Antigravity, Qwen Code, Kimi, Copilot, DSH, and Muse** side-by-side<br />
with live cache X-ray vision, surgical prompt trimming, git-backed per-turn undo, and zero cloud relay.

<br />

[![Latest Release](https://img.shields.io/github/v/release/aura-lab-wm/muster?style=for-the-badge&label=Release&color=10b981)](https://github.com/aura-lab-wm/muster/releases/latest)
[![Total Downloads](https://img.shields.io/github/downloads/aura-lab-wm/muster/total?style=for-the-badge&logo=github&label=Downloads&color=0ea5e9)](https://github.com/aura-lab-wm/muster/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/aura-lab-wm/muster/ci.yml?branch=main&style=for-the-badge&label=CI)](https://github.com/aura-lab-wm/muster/actions/workflows/ci.yml)
[![Platforms](https://img.shields.io/badge/macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-Native%20Rust%20%2B%20Tauri%20v2-18181b?style=for-the-badge)](https://github.com/aura-lab-wm/muster/releases/latest)

<br />

[Download](#download) &nbsp;·&nbsp; [Why Muster](#why-muster-vs-stock-cli) &nbsp;·&nbsp; [Feature Tour](#visual-tour) &nbsp;·&nbsp; [Performance](#built-for-speed) &nbsp;·&nbsp; [CLI & Headless](#cli--headless-mode) &nbsp;·&nbsp; [Build from Source](#build-from-source)

<br />

<img src="docs/showcase/01-sessions-live.png" alt="Muster Live Multi-Agent Sessions Workspace" width="100%" />

</div>

---

## Built for Speed

Measured against the real `muster` binary — zero Electron bloat, zero remote proxy hop:

<div align="center">

| **16.7 ms** | **108 ms** | **0.9 ms** | **−34.2%** | **100%** |
| :---: | :---: | :---: | :---: | :---: |
| Local server start (`muster web`, spawn to link) | Web UI boot to interactive (headless Chromium) | Warm `/patcher/overview` from its 5 s cache (`380×` faster than cold) | Tokens trimmed across all prompt strings of the patched Claude Code binary (`188.9k` saved) | Local-first (`127.0.0.1`), zero telemetry |

</div>

<sub>How these were measured: the three timings are medians of three runs of `node web/e2e/perf-bench.mjs` on one Apple-silicon Mac (debug build, 2026-11-24); the boot time is the web UI loading in headless Chromium, not the desktop app starting. The −34.2% is what `agent-patcher status` reports for its patched Claude Code: 188.9k of the 552.5k tokens in all of the binary's prompt strings, not the prefix of a real request. Your numbers will differ.</sub>

---

## Download

Grab the native installer for your machine from [**GitHub Releases**](https://github.com/aura-lab-wm/muster/releases/latest) — one download, everything embedded:

| Platform | Architecture | Download | Packages |
| :--- | :--- | :--- | :--- |
| **macOS** | Apple Silicon (`arm64`) | [**Download for macOS →**](https://github.com/aura-lab-wm/muster/releases/latest) | `.dmg` · `.app.tar.gz` (OTA) |
| **Windows** | 64-bit (`x86_64`) | [**Download for Windows →**](https://github.com/aura-lab-wm/muster/releases/latest) | `.msi` installer |
| **Linux** | 64-bit (`x86_64`) | [**Download for Linux →**](https://github.com/aura-lab-wm/muster/releases/latest) | `.AppImage` · `.deb` |

> **Verified integrity:** Every release ships with `SHA256SUMS.txt` and a unified 3-platform OTA manifest (`latest.json`).
>
> **macOS first launch (unsigned builds):** If Gatekeeper warns on an ad-hoc build, run `xattr -cr /Applications/Muster.app` and open normally. (The product was renamed to Muster; see [The rename](#the-rename).)

---

## Get the Command Line from a Release

Each release also carries the `muster` command (and `partita` and `aura`, its earlier names, for one release) as a plain archive, for people who want the terminal program without the desktop app:

| Platform | Archive |
| :--- | :--- |
| macOS, Apple Silicon | `muster-<version>-aarch64-apple-darwin.tar.gz` |
| Windows, 64-bit | `muster-<version>-x86_64-pc-windows-msvc.zip` |
| Linux, 64-bit | `muster-<version>-x86_64-unknown-linux-gnu.tar.gz` |

Each archive holds one folder with `muster`, `muster`, `LICENSE` and a short `README.txt`. The desktop app's updater does not touch these files; to update the command line, download the next archive.

**Check the download.** The line for each archive is in the release's `SHA256SUMS.txt`. Put the archive and that file in one folder and run, for the file you downloaded:

```bash
shasum -a 256 -c SHA256SUMS.txt --ignore-missing     # macOS
sha256sum -c SHA256SUMS.txt --ignore-missing         # Linux
```

On Windows (PowerShell), compare `(Get-FileHash .\muster-<version>-x86_64-pc-windows-msvc.zip).Hash` with the line in `SHA256SUMS.txt` (case does not matter).

**Install it.** Unpack the archive and put the folder on your `PATH`, or copy `muster` and `muster` into a folder that is already there:

```bash
tar -xzf muster-<version>-aarch64-apple-darwin.tar.gz
mkdir -p ~/.local/bin
cp muster-<version>-aarch64-apple-darwin/{muster,muster} ~/.local/bin/
muster --version
```

On Windows, extract the `.zip`, then add the folder to your user `PATH` (Settings, System, About, Advanced system settings, Environment Variables), or copy the two `.exe` files into a folder that is on it.

The binaries are not code-signed or notarized. On macOS, a file downloaded with a browser is marked as quarantined, and Gatekeeper may refuse to run an unsigned program from it. The fix is to remove the mark from the two files, once:

```bash
xattr -d com.apple.quarantine ~/.local/bin/muster ~/.local/bin/muster
```

Files fetched with `curl` or `gh release download` are not marked. On Windows, SmartScreen may warn about an unsigned download; the checksum above is how you tell the file is the one the release published. `muster --version` prints the release's version, the number in the archive name.

---

## Why Muster vs. Stock CLI

| Capability | Stock Agent CLIs | **Muster** |
| :--- | :--- | :--- |
| **Multi-agent parallelism** | Scattered terminal tabs, separate TUIs | One native workspace + macOS menu bar popover with live `Needs you` alerts |
| **Per-turn rollback** | Manual `git checkout` / praying after bad edits | **⌘Z per-turn Git snapshots** (`refs/muster/<session>/`) — including shell edits, and undo-of-undo; an undo that would also revert another session's edits in the same tree names them and asks first; `muster snapshots prune` deletes the refs of closed sessions |
| **Prompt-cache visibility** | Completely blind to cache busts & TTL cliffs | **Live Cache Manipulation Inspector** + turn-by-turn bust economics & What-If Simulator |
| **System-prompt bloat** | Locked black-box prompts you cannot inspect or trim | **`agent-patcher` Workbench** (with the separate `agent-patcher` CLI) — 3-way diff, macros, safety audit & snapshots |
| **Speed & diagnostics** | Guesswork when agents slow down | **Doctor & Performance Lab** — live `Server-Timing` + over-time `p50`/`p95` trend charts |
| **Headless automation** | Fragile PTY scraping | First-class **`muster` CLI** with identical JSONL events, cache, patcher & bench commands |

---

## Visual Tour

### 1. Command-First Launch Canvas
Pick your agent, model route, workspace folder, and permission policy in seconds — or hit **⌘K** from anywhere.

<img src="docs/showcase/00-start-canvas.png" alt="Muster Start Canvas" width="100%" />

---

### 2. Live Cache Manipulation & Breakpoint Inspector
Stop wondering why your session suddenly got 10× more expensive. See every cache hit, compaction trim, TTL horizon, and prefix layer down to the token — and simulate edits *before* busting your cache.

<img src="docs/showcase/02-cache-inspector.png" alt="Muster Live Cache Manipulation Inspector" width="100%" />

---

### 3. `agent-patcher` Workbench + Slide-Over 3-Way Diff
A front end for the separate `agent-patcher` CLI, which Muster calls but does not ship. Filter and manage the **1,400+ prompt blocks** it finds in Claude Code with virtualized scrolling, one-click surgical macros (`Strip CAPS`, `Strip Hedging`, `Compact Whitespace`), and a side-by-side **3-Way Diff Drawer** (`Pristine` / `Lean Base` / `Live`).

<table>
  <tr>
    <td width="50%">
      <img src="docs/showcase/03-patcher-workbench.png" alt="Embedded agent-patcher Workbench" width="100%" />
      <p align="center"><sub><b>Prompt Workbench</b> — live token savings meter, virtualized block list &amp; surgical macros</sub></p>
    </td>
    <td width="50%">
      <img src="docs/showcase/04-diff-drawer.png" alt="3-Way Prompt Diff Drawer" width="100%" />
      <p align="center"><sub><b>3-Way Diff Drawer</b> — syntax-colored unified diff with <code>${VAR}</code> placeholder safety</sub></p>
    </td>
  </tr>
</table>

---

### 4. Harness Safety Audit, Time-Machine Snapshots & Performance Lab
Verify placeholder integrity and escape safety before applying patches, snapshot/restore in two clicks, and track stack latency over time inside **Doctor → Performance Lab**.

<table>
  <tr>
    <td width="50%">
      <img src="docs/showcase/06-audit-snapshots.png" alt="Harness Safety Audit and Time-Machine Snapshots" width="100%" />
      <p align="center"><sub><b>Audit &amp; Time-Machine Snapshots</b> — catch broken placeholders before patching</sub></p>
    </td>
    <td width="50%">
      <img src="docs/showcase/05-performance-lab.png" alt="Doctor Performance Lab" width="100%" />
      <p align="center"><sub><b>Performance Lab</b> — live <code>p50</code>/<code>p95</code> latency trends &amp; baseline speedup tracking</sub></p>
    </td>
  </tr>
</table>

---

## Feature Breakdown

<table>
  <tr>
    <td width="50%" valign="top">
      <h4>Native Protocol Engine</h4>
      Speaks <b>Claude stream-json</b>, <b>Codex app-server</b>, and <b>ACP</b> directly — structured tool diffs, reasoning traces, mid-turn steering (Codex; for the other agents a message sent during a turn is queued for the next one), token speed sparklines, and unified permission queues.
    </td>
    <td width="50%" valign="top">
      <h4>Fail-Closed Process &amp; Path Isolation</h4>
      Stopping a session kills the agent's whole process tree: its Unix process group (<code>killpg</code>) or its Windows Job Object (<code>KILL_ON_JOB_CLOSE</code>, which also ends the tree if Muster itself dies). Snapshot and undo file operations use <code>O_NOFOLLOW</code> / NTFS reparse-point pinning, so a link planted in the workspace cannot redirect them outside it.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h4>Zero-IPC Desktop Security</h4>
      Runs <code>muster-server</code> in-process on <code>127.0.0.1</code> with per-launch cryptographic tokens, strict <code>Origin</code>/<code>Host</code>/<code>X-Muster</code> CSRF guards, strict CSP, and SHA-256 verified OTA updates.
    </td>
    <td width="50%" valign="top">
      <h4>macOS Menu Bar Popover</h4>
      Keep live sessions running quietly in the background with a native status item showing live &amp; waiting counts — approve or reject permission prompts straight from the menu bar.
    </td>
  </tr>
</table>

---

## CLI & Headless Mode

The engine behind the desktop UI also runs from your terminal, SSH session, or CI job; the `--json` documents are the ones the UI reads. The command is `muster`; `partita` and `aura`, its earlier names, are installed beside it for one release and run the same program, so scripts that call them keep working:

```bash
# Launch the local web UI on loopback
muster web

# Run single-turn or interactive sessions with flat JSONL events
muster run claude --route claude-sonnet-5 --prompt "Summarize this repo" --json
muster chat codex --json

# Inspect agents, routes, spend, sessions, and roll back any turn
muster doctor --json
muster fleet --json
muster routes --json
muster money --json
muster sessions --json
muster undo <session-id> 1
muster snapshots prune --older-than 30 --dry-run

# Cache inspection and what-if simulation; the patcher and bench commands need agent-patcher
muster cache inspect <session-id> --json
muster cache simulate --prefix 30000 --delta -12000 --turns 10 --model claude-sonnet-5
muster patcher status
muster patcher diff claude <block-id>
muster patcher audit claude
muster patcher snapshots claude
muster bench --history
```

---

## Architecture

```mermaid
flowchart LR
    UI["Desktop App (Tauri v2)\nmacOS · Windows · Linux\n+ Menu Bar Popover"] -->|127.0.0.1 HTTP + WS\nToken Cookie + CSRF| SRV["muster-server (Axum)\nServer-Timing · TTL Cache\nSecurity Guard"]
    CLI["muster CLI\nHeadless & JSONL"] --> CORE
    SRV --> DRV["muster-drivers\nClaude stream-json\nCodex app-server · ACP"]
    SRV --> CORE["muster-core\nRegistry · Cache Analysis\nGit Snapshots · Patcher Bridge"]
    CORE --> AP["agent-patcher CLI (separate, optional)\nPrompt Diff · Macros · Audit"]
    DRV --> AGENTS["Local Coding Agents\nPGID / Windows Job Object"]
```

<details>
<summary><b>Workspace layout &amp; crate map</b></summary>

| Crate / Directory | Responsibility |
| :--- | :--- |
| `crates/muster-core` | Agent registry (`agents/*.toml` plus your optional `agents.local.toml`), cache breakpoint analysis & simulator, git snapshots/undo, `agent-patcher` JSON bridge, doctor/probe, denylist & secret masking. |
| `crates/muster-drivers` | Session engine & protocol drivers (Claude stream-json, Codex app-server, ACP) with fail-closed process-tree isolation on Unix & Windows. |
| `crates/muster-server` | Embedded loopback Axum HTTP/WebSocket server, `security::guard`, W3C `Server-Timing` middleware, 5s TTL patcher cache, and SHA-256 OTA updater. |
| `crates/muster` | Headless CLI (`muster`, plus `partita` and `aura` as aliases for one release) sharing the exact same engine and data contracts as the desktop app. |
| `apps/desktop` | Tauri v2 shell (zero IPC surface, macOS menu bar popover, `--selftest` / `--selftest-tray` CI harness, DMG/MSI/AppImage/deb packaging). |
| `web/` | React + TypeScript + Vite frontend embedded directly into `muster-server` at compile time, with Vitest unit suite and headless Playwright E2E + `perf-bench.mjs`. |

</details>

---

## Optional Companions & Your Own Builds

Each agent above runs on its own install and login; a few features use companion tools Muster does not ship, and stay out of the way when they are missing:

- **`agent-patcher`** (on `PATH`) — the Prompt Workbench, `muster patcher` and `muster bench`.
- **`rocco-agents`** (a gateway) — gateway routes, and DSH, which starts only on them.
- **`dsh-hub`** — the DSH hub's plan windows and accounts.

The Doctor checks each of them only where it is installed. Muster ships one build per agent; wrappers, extra launchers and routes that exist only on your machine go in `~/.muster/agents.local.toml` (`$MUSTER_HOME/agents.local.toml` when set), which Muster reads at start and never writes — see [`docs/examples/agents.local.toml`](docs/examples/agents.local.toml). Codex's routes come from Codex itself (`model/list`): after installing or updating Codex, run `muster routes --refresh` or the Doctor's re-check.

---

## The Rename

The product was called Partita, and before that AURA. It is now Muster. The AURA Lab at William &amp; Mary, which develops it, keeps its name. What changed, and what still reads the old names for one release:

| What | Now | Earlier |
| :--- | :--- | :--- |
| Command | `muster` | `partita` and `aura` are installed as aliases of the same program for one release. |
| Data folder | `~/.muster`, or `$MUSTER_HOME` | On the first start, if `~/.muster` does not exist and `~/.aura-ai` does, the folder is renamed in place and one line is logged. If both exist, `~/.muster` is used and `~/.aura-ai` is left alone. Nothing is deleted. `$AURA_HOME` is read when `$MUSTER_HOME` is unset. |
| Environment variables | `MUSTER_*` | The same name under `AURA_*` is read when the new one is unset. |
| Snapshot refs | `refs/muster/<session>/…` | Snapshots under `refs/aura/<session>/…` are still listed, undone to and pruned; new ones are written only under the new name. |
| Turn log in `.git` | `muster-turns.jsonl` | `aura-turns.jsonl` is still read, first. |
| Request header | `X-Muster: 1` | The server also accepts `X-Aura: 1`. The Origin and Host checks are unchanged. |
| Browser settings | `muster-*` keys | The web app copies each `aura-*` key to its new name once and removes the old one. |
| Ledger schemas | `muster.launch.v1`, `muster.turn.v2` | Rows written as `aura.launch.v1`, `aura.turn.v1` and `aura.turn.v2` are read the same way; nothing looks at the prefix. |
| Desktop app | `Muster.app`, `Muster-<version>-…`, bundle id `edu.wm.aura-lab.muster`, binary `muster-app` | `AURA.app`, `AURA-<version>-…`, `edu.wm.aura-lab.aura-ai`, `aura-ai`. |
| Repository | `aura-lab-wm/muster` | `aura-lab-wm/project-aura-ai`. GitHub redirects the old address. |

An installed copy of the desktop app from before the rename keeps polling the old release address, which GitHub redirects. Its updater checks that a macOS archive unpacks to `AURA.app` (read from its source, not run against a Muster release), so it is expected to refuse a `Muster.app` update: install the first Muster release by hand once.

---

## Tracking Downloads

GitHub Releases automatically counts downloads for every macOS, Windows, and Linux installer with **zero in-app telemetry or student PII**. Pull a live per-OS breakdown anytime:

```bash
python3 scripts/download-stats.py          # formatted table by release & OS
python3 scripts/download-stats.py --csv    # CSV export for spreadsheets
python3 scripts/download-stats.py --json   # JSON output
```

---

## Build from Source

<details>
<summary><b>Prerequisites &amp; build commands (macOS, Windows, Linux)</b></summary>

**Prerequisites:** Rust (stable), Node.js 22+, Python 3 and git (the test fixtures), and on Linux: `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev patchelf`. Step 3 needs a headless Chromium (in `web/`: `npx playwright-core install chromium-headless-shell`, or set `CHROME_PATH`); step 4 needs the Tauri CLI (`npm install -g @tauri-apps/cli@^2`).

```bash
# 1. Build & test the web UI
npm --prefix web ci
npm --prefix web test
npm --prefix web run build

# 2. Check, lint & test the Rust workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 3. Run headless Playwright E2E & over-time benchmarks (builds muster)
cargo build -p muster
node web/e2e/run.mjs
node web/e2e/perf-bench.mjs --runs 3 --label local

# 4. Build native desktop installers (.dmg / .msi / .AppImage + .deb)
cd apps/desktop
tauri build
```

</details>

---

<div align="center">
  <sub>Crafted with care by <b>AURA Lab · William &amp; Mary</b> · <a href="LICENSE">MIT License</a></sub>
</div>
