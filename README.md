# aura-ai

Aura runs local coding agents in a shared session interface. Use `aura web` in a browser, open the desktop app, or use `aura run` and `aura chat` in a terminal. Each interface uses the same session engine for permissions, turn history, snapshots and undo.

The engine speaks ACP, Claude stream-json and Codex app-server. The tools for inspecting available agents, routes and credentials are `aura agents`, `aura routes` and `aura doctor`.

- `docs/brainstorm/2026-11-14-v1-conductor.md` — first brainstorm (aura as a launcher over the existing tools).
- `docs/brainstorm/2026-11-14-v2-session-host.md` — revision: aura hosts each agent session in its own TUI (ACP for most agents, native protocols for Claude Code and Codex). Defaults taken: Rust + Ratatui, a stdout-clean `rocco-agents exec` launcher, permissions on bypass with per-turn undo.

Agents in scope: claude (and its patched builds), codex, grok, agy, qwen, kimi, dsh, copilot, muse.

## Build

Rust workspace: `crates/aura-core` (registry, manifests, denylist, labels, routes, doctor, probe, event model, snapshots, records), `crates/aura-drivers` (the `Driver` trait, the three drivers, launch planning, `Session`) `crates/aura-server` (the local HTTP and WebSocket service) and `crates/aura` (the CLI). Manifests are `agents/<name>.toml`, embedded at build time.

```
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
cargo run -p aura -- doctor --json
```

`aura web` starts an authenticated loopback listener for the current process. `aura routes` gets the gateway catalogue from `rocco-agents catalog --json` (set `AURA_ROCCO_AGENTS` to point at a checkout), and patch state from `agent-patcher status` (`AURA_AGENT_PATCHER`). Probe sheets go to `~/.aura-ai/probe/<agent>.json` (`AURA_HOME` moves the directory).

## Headless host

```
aura run claude --route haiku-5.5 --prompt "Reply with exactly: pong" --json   # one turn, JSONL events
aura chat grok --json                                                           # JSON commands on stdin
aura sessions --json            # sessions, turns, snapshot refs
aura undo <session> 1           # restore the tree before turn 1 (itself undoable: `aura undo <session> undo-1`)
```

Events are flat JSON (`session`, `t`, `type`, ...); see `crates/aura-core/src/event.rs`. The session engine emits `user_prompt {text, steer}` for web, desktop and CLI turns. It saves the transcript, including prompt text, under `$AURA_HOME/sessions/<id>/events.jsonl`. Permissions default to bypass (aura answers `allow_once` and logs `permission_decided` by `policy`); `--ask` waits for `{"type":"permission","id":..,"option":..}` on stdin. aura records `~/.aura-ai/launches.jsonl` and `turns.jsonl` (0600, no conversation text) and keeps a git ref per turn under `refs/aura/<session>/`. Gateway routes launch through `rocco-agents exec`, which loads the gateway key itself. Step-2 notes: `docs/plans/2026-11-14-step-2-drivers.md`.

## Platforms: macOS, Linux, Windows

The engine builds and its tests run on all three (`.github/workflows/ci.yml`: fmt, clippy `-D warnings`, `cargo test`). macOS is the reference; Linux and Windows are held to the same tests except where a test is Unix-only by nature (signals, mode bits, `/bin/sh` fixtures), and those have a Windows counterpart where it matters.

- **Process trees.** Unix: each agent leads its own process group and is killed with `killpg`. Windows: each agent is created suspended (`CREATE_SUSPENDED`), assigned to its own Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, and only then resumed, so closing a session, a timeout, or aura dying (even killed outright) ends the whole tree and nothing an agent or its launcher starts can run outside the job; if the assignment fails the child is killed and the start fails (fail closed). No race is left in the assignment. Interrupt (`cancel`) is SIGINT on Unix and Ctrl-Break on Windows (best effort: it needs a shared console).
- **Undo and snapshots.** Unix: every directory is held by file descriptor and opened relative to it with `O_NOFOLLOW`. Windows has no equivalent, so every directory on the path (the work tree root included) is opened as itself with `FILE_FLAG_OPEN_REPARSE_POINT`, its attributes are inspected, and a symlink, junction, mount point or other reparse point is refused; the handle is then held for the whole operation with share mode `FILE_SHARE_READ` only (no `FILE_SHARE_WRITE`, no `FILE_SHARE_DELETE`), so no other process can open that directory for write or delete: it cannot be renamed, deleted or turned into a junction (`FSCTL_SET_REPARSE_POINT` needs a write handle) while aura works below it, and a process that already holds such a handle makes aura's own open fail, which refuses the operation. CI tries exactly that mid-operation (a junction via `FSCTL_SET_REPARSE_POINT`, a rename, a delete) and asserts it fails and nothing outside the tree is written. **Residual race (Windows):** only the final component (the file or link being removed or created) is not pinned; another process running as the same user can swap it between aura's own calls. Deletes never follow (a link is removed, not its target) and creates use `CREATE_NEW`, so nothing is written *through* a link outside the work tree, but aura can remove or create an entry of the wrong kind inside it. Directories above the work tree root are not pinned individually (NTFS does not rename a directory with an open descendant handle). Symlink entries are restored as plain files holding the target when Windows will not create a symlink (as git does with `core.symlinks=false`).
- **Binaries.** On Windows a binary is found by `%PATHEXT%` (`.com;.exe;.bat;.cmd`), on `PATH` and in the manifest candidates. A manifest lists `candidates` (every OS) plus `candidates_macos`, `candidates_linux`, `candidates_windows`; the Linux and Windows lists are inferred install locations, not proven ones.
- **State directory.** `~/.aura-ai` (`$AURA_HOME` overrides it) resolves on every OS: `$HOME` on Unix, `%USERPROFILE%` on Windows. Unix gets 0700 directories and 0600 files; Windows relies on the user profile's ACL and sets nothing.

## Desktop app (`apps/desktop`)

Tauri v2 shell, product **aura-ai** (`edu.wm.auralab.aura-ai`). It runs aura-server in-process on `127.0.0.1` (a free port) and opens one window at `http://127.0.0.1:<port>/?t=<token>`. No Tauri commands, no plugins, no capability file (the page gets no IPC); navigation or new windows to any other origin are refused; devtools are off in release. The real server is compiled in (feature `with-server`, on by default); without it (`--no-default-features`) the shell shows a static placeholder page. `tauri build` builds the web app first (`build.beforeBuildCommand`), so the bundle embeds the real UI. The page CSP names the WebSocket origins with the bound port (`connect-src 'self' ws://127.0.0.1:<port> ws://localhost:<port>`).

```sh
cd apps/desktop
tauri build                    # (cargo tauri build also works) .app + .dmg on macOS (.msi on Windows, .AppImage + .deb on Linux)
"target/release/bundle/macos/aura-ai.app/Contents/MacOS/aura-ai" --selftest   # headless: no window
```

**Menu bar (macOS).** The app keeps its window and Dock icon and adds a status item: a template glyph when nothing runs, green when sessions are live, orange when one waits on you, with the count as its title and `aura-ai · 2 live · 1 needs you` as its tooltip (the counts are read in process from the server, every 2 s). Left click toggles a 380x520 popover (a second webview on `/menubar`: what needs you with Allow once / Reject, the live sessions, Open aura-ai, New session, Quit); right click opens a menu (Open aura-ai, New session, Quit aura-ai). The popover has no IPC either: it navigates to exact same-origin paths (`/desktop/open`, `/desktop/open?session=<uuid>`, `/desktop/open?view=start`, `/desktop/quit`) that its `on_navigation` intercepts, accepts only from that window, and answers by doing the action without navigating. Closing the main window hides it (live sessions keep running); the Dock icon or "Open aura-ai" shows it, and Quit really quits. The icons are `apps/desktop/icons/tray/{idle-template,live,needs}.png` (44x44).

`--selftest` starts the server, GETs it over real HTTP (the API refuses without the token; the bootstrap with it answers 200; `/` is the real UI's `index.html` with the CSP; a script asset is served as JavaScript), also GETs `/menubar` (its own token exchange, then the app shell), prints the result and exits 0 without creating a window. `--selftest-tray` (macOS) builds the app with no window, creates the status item, cycles idle, live and needs-you, prints `tray ok: idle live needs` and exits 0; CI runs it on macOS. Bundles are unsigned; `.github/workflows/desktop.yml` builds them on all three OSes as workflow artifacts and publishes nothing.
