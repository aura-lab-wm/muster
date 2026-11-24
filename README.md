<div align="center">

<img src="docs/showcase/aura-icon.png" alt="AURA" width="104" height="104" />

# AURA

### One fast, native workspace for every coding agent.

**Claude Code · Codex · Grok · Antigravity · Qwen Code · Kimi · Copilot · DSH · Muse**

[![Latest Release](https://img.shields.io/github/v/release/aura-lab-wm/project-aura-ai?style=for-the-badge&label=Release&color=10b981)](https://github.com/aura-lab-wm/project-aura-ai/releases/latest)
[![Total Downloads](https://img.shields.io/github/downloads/aura-lab-wm/project-aura-ai/total?style=for-the-badge&logo=github&label=Downloads&color=0ea5e9)](https://github.com/aura-lab-wm/project-aura-ai/releases)
[![CI](https://img.shields.io/github/actions/workflow/status/aura-lab-wm/project-aura-ai/ci.yml?branch=main&style=for-the-badge&label=CI)](https://github.com/aura-lab-wm/project-aura-ai/actions/workflows/ci.yml)
[![Platforms](https://img.shields.io/badge/Platforms-macOS%20%C2%B7%20Windows%20%C2%B7%20Linux-18181b?style=for-the-badge)](https://github.com/aura-lab-wm/project-aura-ai/releases/latest)

[Download](#-download) · [What's Inside](#-whats-inside) · [Screenshots](#-visual-tour) · [CLI & Headless](#-cli--headless-mode) · [Architecture](#-architecture) · [Build from Source](#-build-from-source)

<br />

<img src="docs/showcase/01-sessions-live.png" alt="AURA Live Sessions Workspace" width="100%" />

</div>

---

## Download

Grab the native desktop installer for your OS from [**Releases**](https://github.com/aura-lab-wm/project-aura-ai/releases/latest) — single binary, embedded Rust engine, zero cloud relay, zero telemetry.

| Platform | Architecture | Installer | Format |
| :--- | :--- | :--- | :--- |
| **macOS** | Apple Silicon (`arm64`) | [**Download for macOS**](https://github.com/aura-lab-wm/project-aura-ai/releases/latest) | `.dmg` · `.app.tar.gz` (OTA) |
| **Windows** | 64-bit (`x86_64`) | [**Download for Windows**](https://github.com/aura-lab-wm/project-aura-ai/releases/latest) | `.msi` installer |
| **Linux** | 64-bit (`x86_64`) | [**Download for Linux**](https://github.com/aura-lab-wm/project-aura-ai/releases/latest) | `.AppImage` · `.deb` |

> **Checksum verification:** Every release includes a signed-off `SHA256SUMS.txt` and unified `latest.json` covering all three platforms.
>
> **macOS first launch (unsigned local builds):** If macOS Gatekeeper warns on an ad-hoc build, run `xattr -cr /Applications/AURA.app` and open normally.

---

## What's Inside

<table>
  <tr>
    <td width="50%" valign="top">
      <h3>Unified Multi-Agent Engine</h3>
      Run <b>Claude Code</b>, <b>Codex</b>, <b>Grok</b>, <b>Antigravity</b>, <b>Qwen Code</b>, <b>Kimi</b>, <b>Copilot</b>, <b>DSH</b>, and <b>Muse</b> side-by-side over native protocols (Claude stream-json, Codex app-server, ACP) with live streaming, mid-turn steering, and unified permissions.
    </td>
    <td width="50%" valign="top">
      <h3>Git-Backed Per-Turn Undo</h3>
      Every turn snapshots your working tree cleanly under <code>refs/aura/&lt;session&gt;/</code>. Hit <b>⌘Z</b> (or <code>aura undo</code>) to roll back any turn — including shell edits with no structured diff — and undo an undo safely.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>Live Cache Manipulation Inspector</h3>
      See exact prompt-cache hits, misses, TTL expiry horizons, compaction trims, and token economics turn-by-turn — plus a live <b>What-If Prefix Simulator</b> to measure break-even turns before modifying your context.
    </td>
    <td width="50%" valign="top">
      <h3>Embedded <code>agent-patcher</code> Workbench</h3>
      Inspect, diff, suppress, or trim 1,400+ system prompt blocks at 60fps with a slide-over <b>3-Way Diff Drawer</b> (<code>Pristine</code> / <code>Lean Base</code> / <code>Live</code>), surgical macros, harness safety audits, and time-machine snapshots.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <h3>Doctor &amp; Performance Lab</h3>
      One-click health diagnostics across every agent binary, auth state, and gateway route — paired with a built-in <b>Performance Lab</b> tracking W3C <code>Server-Timing</code> and over-time p50/p95 latency benchmarks.
    </td>
    <td width="50%" valign="top">
      <h3>Local-First &amp; Hardened</h3>
      Binds <code>127.0.0.1</code> only with per-launch cryptographic tokens, strict <code>Origin</code> + <code>Host</code> + <code>X-Aura</code> CSRF guards, zero WebView IPC surface, process-tree containment (Unix PGID / Windows Job Objects), and SHA-256 verified OTA updates.
    </td>
  </tr>
</table>

---

## Visual Tour

### Live Cache Manipulation & Breakpoint Inspector
Track prefix cache hits, compaction trims, and token economics across every API call in real time.

<img src="docs/showcase/02-cache-inspector.png" alt="AURA Live Cache Manipulation Inspector" width="100%" />

### Embedded `agent-patcher` Workbench & 3-Way Diff Drawer
Virtualized prompt block management with surgical macros (`Strip CAPS`, `Strip Hedging`, `Compact Whitespace`), harness safety audits, time-machine snapshots, and an instant slide-over unified diff drawer.

<img src="docs/showcase/03-patcher-workbench.png" alt="AURA agent-patcher Workbench" width="100%" />

<br />

<img src="docs/showcase/04-diff-drawer.png" alt="AURA 3-Way Prompt Diff Slide-Over Drawer" width="100%" />

### Doctor & Performance Lab
Monitor agent readiness alongside live over-time latency trends (`p50` / `p95` vs baseline) with one-click benchmark runs.

<img src="docs/showcase/05-performance-lab.png" alt="AURA Doctor Performance Lab" width="100%" />

---

## CLI & Headless Mode

Every capability in the desktop UI is first-class in the `aura` CLI — built for terminals, SSH boxes, scripts, and CI pipelines.

```bash
# Start the local web UI on loopback
aura web

# Run a single turn or interactive session with structured JSONL events
aura run claude --route sonnet-4.5 --prompt "Summarize this repo" --json
aura chat codex --json

# Inspect fleet health, routes, spend, and undo turns
aura doctor --json
aura fleet --json
aura routes --json
aura money --json
aura sessions --json
aura undo <session-id> 1

# Live cache inspection, simulation, agent-patcher workbench & over-time benchmarks
aura cache inspect <session-id>
aura cache simulate <session-id> --delta -12000 --turns 10
aura patcher status
aura patcher diff claude <block-id>
aura patcher audit claude
aura patcher snapshots claude
aura bench --history
```

---

## Architecture

```mermaid
flowchart LR
    UI["Desktop App (Tauri v2)\nmacOS · Windows · Linux\n+ Menu Bar Popover"] -->|127.0.0.1 HTTP + WS\nToken Cookie + CSRF| SRV["aura-server (Axum)\nServer-Timing · TTL Cache\nSecurity Guard"]
    CLI["aura CLI\nHeadless & JSONL"] --> CORE
    SRV --> DRV["aura-drivers\nClaude stream-json\nCodex app-server · ACP"]
    SRV --> CORE["aura-core\nRegistry · Cache Analysis\nGit Snapshots · Patcher Bridge"]
    CORE --> AP["agent-patcher Engine\nPrompt Diff · Macros · Audit"]
    DRV --> AGENTS["Local Coding Agents\nPGID / Windows Job Object"]
```

| Crate / Directory | Responsibility |
| :--- | :--- |
| `crates/aura-core` | Agent registry (`agents/*.toml`), cache breakpoint analysis & simulator, git snapshots/undo, `agent-patcher` JSON bridge, doctor/probe, denylist & secret masking. |
| `crates/aura-drivers` | Session engine & protocol drivers (Claude stream-json, Codex app-server, ACP) with fail-closed process-tree isolation on Unix & Windows. |
| `crates/aura-server` | Embedded loopback Axum HTTP/WebSocket server, `security::guard`, W3C `Server-Timing` middleware, 5s TTL patcher cache, and SHA-256 OTA updater. |
| `crates/aura` | Headless CLI sharing the exact same engine and data contracts as the desktop app. |
| `apps/desktop` | Tauri v2 shell (zero IPC surface, macOS menu bar popover, `--selftest` / `--selftest-tray` CI harness, DMG/MSI/AppImage/deb packaging). |
| `web/` | React + TypeScript + Vite frontend embedded directly into `aura-server` at compile time, with Vitest unit suite and headless Playwright E2E + `perf-bench.mjs`. |

---

## Tracking Release Downloads

GitHub Releases automatically counts downloads for every installer (`.dmg`, `.msi`, `.AppImage`, `.deb`) with zero in-app telemetry or student PII. Check per-OS counts anytime:

```bash
python3 scripts/download-stats.py          # formatted table by release & OS
python3 scripts/download-stats.py --csv    # CSV for spreadsheets / charts
python3 scripts/download-stats.py --json   # machine-readable JSON
```

---

## Build from Source

**Prerequisites:** Rust (stable), Node.js 22+, and on Linux `libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev patchelf`.

```bash
# 1. Build & test the web UI
npm --prefix web ci
npm --prefix web test -- --run
npm --prefix web run build

# 2. Check, lint & test the Rust workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 3. Run headless E2E & over-time performance benchmarks
cargo build --bin aura
node web/e2e/run.mjs
node web/e2e/perf-bench.mjs --runs 3 --label local

# 4. Build native desktop bundle (.dmg / .msi / .AppImage + .deb)
cd apps/desktop
tauri build
```

---

## Platform Hardening Guarantees

- **Process trees:** Unix agents lead isolated process groups (`killpg`); Windows agents spawn `CREATE_SUSPENDED` into dedicated Job Objects (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) before resuming — closing a session or exiting AURA terminates the entire subtree cleanly.
- **Symlink & reparse-point safety:** Undo/snapshot operations use `O_NOFOLLOW` directory descriptors on Unix and `FILE_FLAG_OPEN_REPARSE_POINT` + exclusive read-share directory pinning on Windows to prevent path-escape attacks.
- **Private local state:** State lives in `~/.aura-ai` (`$AURA_HOME`), `0700` dirs / `0600` files on Unix; credentials are scrubbed before any UI, log, or API surface.

---

<div align="center">
  <sub>Built by <b>AURA Lab · William &amp; Mary</b></sub>
</div>
