# Step 3: web UI, local server, cross-platform desktop app (2026-11-14)

The operator chose the web UI over the TUI, signed off the G design (canvas https://claude.ai/artifact/61rPBNuiHBtTD25cLeZ6ch, renders in `docs/design/web/directions/G-*.png`, `H.png`, `I.png`; sources `G-session.dc.html`, `H-routes.dc.html`, `I-start.dc.html` beside them), asked for H and I to be mixed, and asked for the tool to be finished as a cross-platform laptop app. This step builds on the merged step-2 engine (`muster-core`, `muster-drivers`, `muster run/chat/undo/sessions`).

## Shape

```
crates/muster-core      engine model, records, snapshots (exists; W3 makes it portable)
crates/muster-drivers   ACP, Claude stream, Codex app-server (exists; W3 makes it portable)
crates/muster-server    NEW (W1): axum HTTP + WebSocket over the engine; serves the embedded web build
crates/muster           CLI; gains `muster web` (W1)
web/                  NEW (W2): React + TypeScript + Vite app, the G design; built to web/dist
apps/desktop          NEW (W3): Tauri v2 shell, product "muster v1"; starts muster-server in-process
```

One transport for both front doors: the browser (`muster web`) and the desktop app both load the UI from the same local muster-server over HTTP and stream over one WebSocket. No Tauri IPC commands are exposed.

## Security model (W1 implements, everyone respects)

- Bind 127.0.0.1 only. Port 3108 (reserved in `~/.claude/PORTS.md`), override `MUSTER_WEB_PORT`; the desktop app picks a free port if 3108 is taken.
- A random 256-bit token per launch. `muster web` prints `http://127.0.0.1:<port>/?t=<token>` (it never opens a browser). `GET /?t=<token>` sets cookie `muster_session` (HttpOnly, SameSite=Strict, Path=/) and redirects to `/`. Without the cookie: `/api/*` and `/ws` return 401, `/` returns a plain "open the link muster printed" page.
- Host header must be `127.0.0.1:<port>` or `localhost:<port>` (DNS-rebinding defence) → else 403.
- Any request carrying an `Origin` that is not exactly `http://127.0.0.1:<port>` or `http://localhost:<port>` → 403, GET included. State-changing requests (POST/PUT/DELETE) additionally require `Origin` present and matching AND header `X-Muster: 1`.
- WebSocket upgrade: cookie + exact Origin, else 403.
- No CORS headers, ever. No `Access-Control-Allow-Private-Network`.
- CSP on every HTML response: `default-src 'self'; connect-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; font-src 'self'; frame-ancestors 'none'; base-uri 'none'`.
- muster reads no credential; agent text in events is already sanitised and masked by the engine.
- Proof required (tests): hostile Origin → 403 on GET, POST and WS; missing token → 401; wrong Host → 403; no `Access-Control-*` header in any response.

## API contract (W1 serves, W2 consumes; JSON, all under `/api/v1`)

Shapes reuse the engine's existing JSON (`muster agents/routes/doctor --json`, the normalized events of `muster run --json`). Field names below are the contract; extra fields are allowed, missing ones are not.

### REST
| Method | Path | Body | Returns |
|---|---|---|---|
| GET | `/bootstrap` | | `{version, platform, port, home, cwd_default, theme: "system"}` |
| GET | `/agents` | | the `muster agents --json` array |
| GET | `/routes?agent=<name>` | | `{agent, routes:[{id, label, model, where, group, billing: "plan"|"metered"|"unpriced"|"free"|"gpu"|"local", price:{in_per_m, out_per_m}|null, plan_use: string|null, context: int|null, health: "ok"|"cold"|"down", note}]}` |
| GET | `/doctor` | | the `muster doctor --json` object |
| GET | `/fleet` | | `[{agent, version, driver, builds:[...], patch_state, sessions_7d, last_route, health}]` |
| GET | `/sessions` | | `[{id, agent, build, route, label, billing, status: "starting"|"streaming"|"waiting"|"idle"|"done"|"error"|"exited", needs_you: bool, context:{used, size}|null, cost:{charged_usd, est_usd}|null, started_at, turns}]` |
| GET | `/sessions/:id` | | the summary above plus `{cwd, permission, turns:[{n, title, started_at, ended_at, usage, cost}]}` |
| GET | `/sessions/:id/events?since=<seq>` | | `{events:[{seq, type, t, ...normalized event fields}], next, live}` (flat rows: the normalized event with its per-session `seq` added, NOT wrapped in `{seq, event}`; at most 5000 per page, so a client pages with `since=<last seq>` until a page is empty). `user_prompt {text, steer}` is one of the event types |
| POST | `/sessions` | `{agent, build, route, cwd, permission: "bypass"|"ask"}` | `{id}` (DSH and banned routes refused with 400 and a message) |
| POST | `/sessions/:id/prompt` | `{text}` | `{turn: int|null}` (null = queued) |
| POST | `/sessions/:id/steer` | `{text}` | `{ok}` |
| POST | `/sessions/:id/cancel` | | `{ok}` |
| POST | `/sessions/:id/permission` | `{request_id, option: "allow_once"|"allow_always"|"reject_once"|"reject_always"}` | `{ok}` |
| POST | `/sessions/:id/model` | `{model}` | `{ok}` or 409 with reason |
| POST | `/sessions/:id/close` | | `{ok}` |
| GET | `/sessions/:id/changes` | | `{turns:[{n, snapshot, files:[{path, added, removed}]}], session:{files, added, removed}}` |
| GET | `/sessions/:id/diff?turn=<n>&path=<p>` | | `{unified}` |
| POST | `/sessions/:id/undo` | `{turn}` | `{ok, redo_ref}` |
| GET | `/money?since=today|7d` | | `{charged:{total_usd, by_agent:{}, by_provider:{}, by_billing:{}}, est:{api_value_usd}, plan_windows:[{provider, window, used_pct, resets_at, age_s}], balances:[{provider, usd, cap_usd|null, age_s}], sources:[...]}` (charged = ledgers only; estimates flagged) |

### WebSocket `/ws` (server → client only; commands go through REST)
Messages: `{"type":"event","session":id,"seq":n,"event":{...normalized event}}` for every live session, and `{"type":"sessions","sessions":[...summary]}` whenever a summary changes. Clients replay missed events with `/sessions/:id/events?since=`.

## Screens (W2) — follow the G sources exactly for look, tokens and type

- Theme tokens from `G-session.dc.html` (`.g` and `.g.t-dark` blocks) as CSS variables; light/dark switch persisted in localStorage (per viewer convenience only); accent Muster green.
- Fonts bundled, no network: Archivo (variable, wdth) and Martian Mono, from `@fontsource-variable/*` (OFL); keep their licence notices.
- Logo: the Muster mark SVGs (light and on-chrome) from the lab design system, copied into `web/src/assets/` byte-for-byte; never recoloured or redrawn. Chrome bar uses the on-chrome mark.
1. **Sessions** (G): needs-you inbox from pending `permission_request` events (Allow once / Always allow / Reject → POST permission); sessions rail with mini dashed context rings; route circuit; context tape built from per-turn usage; transcript from events (user prompts, chunks, a timed trace table from tool_call/tool_update with gantt bars, unified diffs, streaming cursor); composer (route chip, queue/steer/stop, "1 queued"); inspector tabs Overview / Changes / Plan / Events.
2. **Start a session** = H mixed into I: agent and build columns (I), the route MAP for the selected agent (H's circuit: models → where it runs, with billing chips, prices, health) with a list toggle (I's table), the chrome summary bar and Start session. Disabled agents (DSH) and down routes shown with the reason.
3. **Routes** (H): live sessions as paths across all agents, filters by billing and health, selected-route panel with "switch this session to…".
4. **Fleet**: agents table (version, driver, builds, patch state, sessions 7d, last route, health).
5. **Money**: charged today/7d by agent, provider, billing; plan windows with age; balances with age; every estimate marked `~`.
6. **Doctor**: doctor checks and probe sheets.
- Every screen fills the window edge to edge; no side gutters. Keyboard: ⌘K palette (search sessions, switch route, start), ⌘T new session, ⌘⏎ steer, Esc stop, ⌘Z undo turn.
- Accessibility: real buttons/links/inputs, visible focus (2px live orange), contrast ≥ 4.5:1, no colour-only signals.

## Cross-platform (W3)

- Process management: `cfg(unix)` keeps setsid + process-group kill; `cfg(windows)` uses a Job Object with KILL_ON_JOB_CLOSE (windows-sys) so closing a session or muster kills the whole tree. Ctrl-C/close via tokio::signal on both.
- Snapshot/undo file operations: Unix keeps the fd-based `O_NOFOLLOW` path; Windows refuses symlink/junction/reparse-point ancestors checked immediately before each operation (open with FILE_FLAG_OPEN_REPARSE_POINT), with the residual race documented. Tests on all three OSes.
- Binary resolution honours PATHEXT on Windows; manifests get per-OS candidate paths; `~/.muster` via the home dir on each OS (0700/0600 on Unix).
- CI matrix: macos-latest, ubuntu-latest, windows-latest running fmt, clippy -D warnings, cargo test, and the web build + unit tests.
- Desktop app `apps/desktop` (Tauri v2): product name **muster v1**, identifier `edu.wm.auralab.muster.v1`; starts muster-server in-process on 127.0.0.1, opens one window at `http://127.0.0.1:<port>/?t=<token>`; no Tauri commands or plugins beyond what the window needs; CSP as above. Icons generated from the Muster mark. `muster --selftest` starts the server, calls `/api/v1/bootstrap` with the token, prints the result and exits 0 without creating a window (headless proof).
- Bundles: `.app`/`.dmg` (macOS), `.msi` (Windows), `.AppImage`/`.deb` (Linux) built in CI as artifacts (not published). Unsigned for now.

## Build order and live checks

1. W1: muster-server + `muster web` + security tests. Live: start a session over the API on a fake agent and on `claude --route haiku-5.5` (prompt "Reply with exactly: pong"), events arrive over `/ws`; hostile-origin requests return 403 (show the curl output).
2. W2: the app against a mock server fed with the engine's golden event files; vitest for the event → transcript/usage reducers; Playwright (headless) screenshots of every screen in light and dark at 1440×900 and 1280×800.
3. W3: portability + CI matrix + desktop shell + `--selftest`, built on macOS locally (do not launch the window).
4. Integration: web/dist embedded in the muster binary (rust-embed), served by `muster web` and the desktop app. End-to-end, headless: `muster web` + Playwright starts a session on a fake agent from the Start screen, sees streaming, approves a permission, undoes a turn.
5. Review by Astra (codex gpt-6-astra xhigh) over the whole diff, one fix pass, merge, CI on all three OSes.
