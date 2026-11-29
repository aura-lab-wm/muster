// Types for the API contract in docs/plans/2026-11-14-step-3-web-desktop.md and the engine's
// normalized event model (crates/muster-core/src/event.rs).

export type Billing = "plan" | "metered" | "unpriced" | "free" | "gpu" | "local";
export type Health = "ok" | "cold" | "down";
export type SessionStatus = "starting" | "streaming" | "waiting" | "idle" | "done" | "error" | "exited";
export type PermOption = "allow_once" | "allow_always" | "reject_once" | "reject_always";
export type ToolKind = "read" | "edit" | "search" | "run" | "fetch" | "think" | "other";
export type ToolStatus = "pending" | "running" | "ok" | "failed";

export interface SavedProject {
  path: string;
  name: string;
  added_at: number;
}

export interface Bootstrap {
  version: string;
  platform: string;
  port: number;
  home: string;
  cwd_default: string;
  /** Where the most recent session ran, if that folder still exists, else home. */
  default_folder?: string;
  theme: string;
  branch?: string | null;
  projects?: SavedProject[];
}

export type Boot = Bootstrap;
export type BootInfo = Bootstrap;

export interface BuildInfo {
  name: string;
  /** One human line; `{version}` stands for the agent's version. */
  description?: string;
  exec?: string;
  present?: boolean;
  probe?: boolean;
  proof?: string;
  via?: string;
}

/** One entry of `muster agents --json` (`agents` array). */
export interface AgentInfo {
  name: string;
  display?: string;
  version: string | null;
  version_error?: string | null;
  driver: string;
  installed: boolean;
  path?: string | null;
  builds: BuildInfo[];
  patch: { state: string; detail?: string | null; drift?: unknown } | null;
}

export interface AgentsDoc {
  agent_patcher?: { error: string | null; path: string | null };
  agents: AgentInfo[];
  installed?: number;
  total?: number;
}

export interface Route {
  id: string;
  label: string;
  model: string;
  where: string;
  group: string | null;
  billing: Billing;
  price: { in_per_m: number; out_per_m: number } | null;
  plan_use: string | null;
  context: number | null;
  health: Health;
  note: string;
  /** Why this route cannot be picked (a limit, ...), or null. */
  disabled?: string | null;
  kind?: string;
  vision?: boolean | null;
  reasoning?: boolean | null;
  /** Second line of a route row: "Anthropic · your plan". */
  where_note?: string;
  /** A plan window at 100% that applies to this route; `resets_at` is epoch seconds. */
  limit?: { window: string; resets_at: number | null } | null;
}

/** An identity read from local files: public profile fields only, never a credential. `key` matches a plan window to it. */
export interface AccountId { key: string; label: string; email: string | null; name: string | null; org: string | null; plan: string | null }

/**
 * The account one launch of an agent build would use. `kind` is account, signed_in, api_key, none, or unknown: the
 * agent keeps its sign-in outside the files the server reads, so it is neither signed in nor not until a start says.
 */
export interface LaunchAccount {
  agent: string; build: string; provider: string; provider_label: string;
  kind: "account" | "signed_in" | "api_key" | "none" | "unknown";
  label: string; account: AccountId | null; source: string; note: string;
  /** From the local identity files, then the last real start error. */
  state?: "signed_in" | "not_signed_in" | "no_licence" | "unknown";
  state_reason?: string;
  /** What to do when the state is not signed_in, e.g. "Kimi Code is not signed in: run `kimi login`". */
  fix?: string | null;
}

export interface AccountsDoc {
  agents: { agent: string; display: string; provider: string; provider_label: string; default_build: string | null; builds: LaunchAccount[] }[];
  hub: {
    reachable: boolean; error: string | null; active: AccountId | null;
    accounts: { provider: string; signed_in: boolean; health: string | null; expired: boolean; active: boolean; account: AccountId | null }[];
    accounts_error: string | null;
  };
}

export interface ProviderConnection {
  id: string;
  name: string;
  brand: string;
  agents: string[];
  connected: boolean;
  /** `unknown`: the CLI keeps its sign-in outside the files the server reads (see `note`). */
  method: "oauth" | "api_key" | "env" | "none" | "unknown";
  identity: string | null;
  env_var: string;
  cli_command: string | null;
  supports_api_key: boolean;
  note: string | null;
}

export interface SetupStateDoc {
  completed: boolean;
  default_cwd: string;
  default_agent: string | null;
  permission: "bypass" | "ask";
  providers: ProviderConnection[];
}

export interface UpdateStatusDoc {
  current_version: string;
  latest_version: string | null;
  update_available: boolean;
  channel: "stable" | "beta";
  auto_check: boolean;
  manifest_url: string;
  checked_at: string | null;
  notes: string | null;
  download_url: string | null;
  sha256: string | null;
  /** `downloaded`: checked and staged, not installed (nothing installs a staged macOS bundle or Windows installer);
   *  `ready_to_restart`: installed in place (the Linux AppImage), so a restart runs it. */
  status: "idle" | "checking" | "up_to_date" | "available" | "downloading" | "downloaded" | "ready_to_restart" | "error";
  error: string | null;
  /** Where the checked download is, while one is staged. */
  staged_path?: string | null;
  /** A restart runs the update: true only once it replaced the AppImage Muster runs from. */
  restart_applies?: boolean;
  /** Whether "download" can run here at all (false: a Linux Muster not started from an AppImage). */
  can_apply?: boolean;
  /** What happens with the update here, or what to do by hand (with the release page). */
  install_hint?: string | null;
  /** The release page. */
  release_url?: string;
}

export interface RoutesDoc {
  agent: string;
  /** The account a launch of this build would use; plan use is read for it. */
  account?: LaunchAccount | null;
  routes: Route[];
  installed?: boolean;
  display?: string;
  gateway?: { models: number; error: string | null } | null;
}

export interface DoctorAgent {
  name: string;
  display?: string;
  ready?: boolean;
  /** One short human line, and what to do when the fix is known. */
  headline?: string;
  fix?: string | null;
  driver: string;
  version: string | null;
  binary_found: boolean;
  headless_resolved: boolean;
  headless_command?: string[];
  start_allowed: boolean;
  drift: unknown;
  path: string | null;
  patch: { state: string; detail?: string | null } | null;
  /** The account a launch of its first build would use, with its sign-in state. */
  account?: LaunchAccount | null;
}

export interface DoctorDoc {
  /** `found` is false when agent-patcher is not installed: an optional tool, so no check is shown. */
  agent_patcher: { found?: boolean; path: string | null; error: string | null; drift: unknown[] };
  agents: DoctorAgent[];
  services: Record<string, { addr: string; reachable: boolean; healthy?: boolean; error?: string | null; http_status?: number; path?: string }>;
  summary: { agents_total: number; banned_ids: number; headless_resolved: number; start_refused: string[]; ready?: number; need_attention?: number };
  probes?: { agent: string; at?: string; sheet: Record<string, unknown> }[];
}

export interface FleetRow {
  agent: string;
  /** The account a launch of the agent's first build would use. */
  account?: LaunchAccount | null;
  display?: string;
  patch_drift?: unknown;
  last_started_at?: string | null;
  health_reason?: string | null;
  /** "Ready", "Blocked" or "Not installed", with one short reason. */
  health_label?: string;
  health_short?: string | null;
  last_route_label?: string | null;
  version: string | null;
  driver: string;
  builds: string[];
  patch_state: string | null;
  sessions_7d: number;
  last_route: string | null;
  health: Health;
}

export interface SessionSummary {
  recording_issues?: Record<string, number | null> | null;
  id: string;
  agent: string;
  build: string;
  route: string;
  label: string;
  billing: Billing;
  status: SessionStatus;
  needs_you: boolean;
  /** `compact_at`: where the session compacts (tokens), the same value the context view uses; `compact_origin`: who
   *  says so ("agent" = its own report, "muster" = its documented rule on the window). Absent from older servers; null when
   *  nobody knows. */
  context: { used: number; size: number; compact_at?: number | null; compact_origin?: "agent" | "muster" | null } | null;
  cost: { charged_usd: number; est_usd: number } | null;
  started_at: string;
  turns: number;
  /** Whether a message sent while a turn runs reaches that turn (Codex's `turn/steer`). Without it (Claude Code, the
   *  ACP agents, a session this server did not start) such a message is queued for the next turn. */
  native_steer?: boolean;
  /** The account the session launched with, captured when it started. Absent for a session whose
   *  start was not seen by this server (a recent one): its plan use is then not shown. */
  account?: LaunchAccount | null;
}

export interface TurnSummary {
  n: number;
  title: string;
  started_at: string;
  ended_at: string | null;
  usage: Record<string, number | null> | null;
  cost: { charged_usd: number; est_usd: number } | null;
}

export interface SessionDetail extends Omit<SessionSummary, "turns"> {
  cwd: string;
  branch?: string | null;
  /** null for a recent (non-live) session. */
  permission: "bypass" | "ask" | null;
  title?: string;
  turns: TurnSummary[];
  model_reported?: string | null;
  queued?: number;
  pending_permissions?: { id: string; tool: string; title: string; options: PermOption[] }[];
}

/** Another session's work in the same work tree that undoing a turn would revert too: undo puts the whole tree back,
 *  and that session ran a turn (or an undo) while this turn ran or after it (the work tree's turn log). */
export interface SharedWork {
  session: string;
  agent: string | null;
  /** Its turns that ran during or after the turn. */
  turns: number[];
  /** Its undos after the turn (each one's `undo-<k>`). */
  undos: string[];
  /** One of those turns ran while this turn ran (not only after it). */
  during: boolean;
  /** One of those turns has no recorded end. */
  unknown_end: boolean;
  /** The same, in words (`codex session 7f3a2b1c (turn 2, during this turn)`). */
  text?: string;
}

export interface ChangesTurn {
  n: number;
  snapshot: string;
  files: { path: string; added: number; removed: number }[];
  /** Present when undoing this turn would also revert other sessions' work (see `SharedWork`). */
  shared?: SharedWork[];
  /** What an undo that goes ahead anyway sends back: the server refuses one that would revert anything else. */
  confirm?: string[];
}

export interface ChangesDoc {
  turns: ChangesTurn[];
  session: { files: number; added: number; removed: number };
}

export interface MoneyDoc {
  charged: {
    total_usd: number;
    by_agent: Record<string, number>;
    by_provider: Record<string, number>;
    by_billing: Record<string, number>;
    /** Part of the period is not in the meter's ledger read: the total is a floor. */
    incomplete?: boolean;
    incomplete_note?: string | null;
  };
  est: { api_value_usd: number; estimate?: boolean; note?: string };
  since?: string;
  plan_windows: { provider: string; window: string; used_pct: number; resets_at: string | number | null; age_s: number; source?: string; account?: { key: string; label: string } | null }[];
  meter?: unknown;
  balances: { provider: string; usd: number; cap_usd: number | null; age_s: number }[];
  sources: string[];
}

export interface NewSession {
  agent: string;
  build: string;
  route: string;
  cwd: string;
  permission: "bypass" | "ask";
}

// ---- normalized events --------------------------------------------------------------------

export interface Diff {
  path: string;
  old: string | null;
  new: string;
  unified?: string;
}
export interface PlanEntry {
  text: string;
  status: "pending" | "running" | "done";
}

/** Mirrors muster_core::event::ContextSnapshot (crates/muster-core/src/event.rs). */
export interface ContextSnapshot {
  turn: number;
  source: string;
  model: string | null;
  total: number;
  max: number;
  autocompact_threshold: number | null;
  autocompact_enabled: boolean | null;
  categories: { id: string; name: string; tokens: number; kind: "used" | "deferred" | "buffer" | "free" | string }[];
  memory_files: { path: string; kind: string; tokens: number }[];
  mcp: {
    servers: { name: string; status: "connected" | "needs-auth" | "pending" | "failed" | "disabled" | string; tools: number; tokens: number }[];
    tokens_loaded: number;
    tokens_instructions: number;
    tokens_deferred: number;
  };
  agents: { count: number; tokens: number } | null;
  skills: { count: number; tokens: number } | null;
  slash_commands: { count: number; tokens: number } | null;
  messages: {
    tool_calls: number;
    tool_results: number;
    attachments: number;
    assistant: number;
    user: number;
    other: number;
    tools_by_type: { name: string; tokens: number }[];
    attachments_by_type: { name: string; tokens: number }[];
  };
  /** Calls per tool, counted by muster for every agent. `server`: the MCP server of an MCP tool. Where the agent reports no
   *  per-tool tokens, muster's estimates (chars / 4 of what the calls sent and got back), always with `est: true`. */
  tool_calls: { name: string; calls: number; server?: string; call_tokens?: number; result_tokens?: number; est?: boolean }[];
}

/** One point of the growth line: the context of one API call (from usage events, any agent; one per turn for an agent
 *  that reports once per turn). */
export interface ContextPoint {
  /** 1, 2, ... over the session (pushes replace points from a number on). */
  n?: number;
  turn: number;
  /** The API call inside its turn (1, 2, ...; 0 = before the first prompt). */
  call?: number;
  t: number;
  total: number;
  /** Of `total`, what the call read from the cache, wrote to it (and of that the 1-hour part), and its uncached input,
   *  as the agent reported them for the call; null: not reported (absent on points from before the fields). */
  cache_read: number | null;
  cache_write?: number | null;
  cache_write_1h?: number | null;
  uncached?: number | null;
  /** The total fell without a compaction (e.g. old tool results cleared). */
  trimmed: boolean;
  /** A compaction came between this point and the one before it. */
  compacted?: boolean;
  /** The turn's last point (its boundary). */
  end?: boolean;
}

/** GET /api/v1/sessions/{id}/context. The same shape for EVERY agent (the UI never branches on the agent). */
export interface ContextChange {
  seq?: number;
  id: number;
  turn: number;
  t: number;
  kind: "compaction" | "clearing" | "decrease";
  completion_unknown?: boolean;
  trigger: "auto" | "manual" | null;
  before: number | null;
  after: number | null;
  before_inventory?: string[];
  before_source: "reported" | "observed" | "estimate" | null;
  after_source: "reported" | "observed" | "estimate" | null;
  removed: string[];
  summarized: string[];
  retained: string[];
  sections: { id: string; before: number; after: number; estimated?: boolean }[];
}

export interface ContextChangesReport {
  session: string;
  events: ContextChange[];
  omitted: number;
  incomplete: boolean;
}

export interface ContextView {
  compactions_rev?: number;
  inventory_rev?: number;
  session: string;
  agent: string;
  live: boolean;
  /** Always true now: every agent gets a snapshot. Kept for older servers. */
  supported: boolean;
  /** Where `latest` comes from: "agent" (the agent's own breakdown, e.g. Claude's get_context_usage)
   *  or "muster" (muster built it from the session's own events and the agent's config). */
  origin: "agent" | "muster";
  /** Sections the agent does not report (e.g. ["system_prompt","memory_files","skills"]): the UI shows
   *  the same section with "not reported by <agent>", never a different layout. */
  not_reported: string[];
  /** Where each section's numbers come from (contract C2): "agent" (the agent reported it), "muster" (muster derived it
   *  from the agent's own conventions or estimated it from the session's events) or "none" (nobody knows). Sections:
   *  total, window, compaction, categories, memory, mcp, skills, agents, commands, tools, messages. Absent from older servers. */
  origins?: Record<string, "agent" | "muster" | "none">;
  reason: string | null;
  latest: ContextSnapshot | null;
  series: ContextPoint[];
  /** The latest breakdown was taken while a turn ran (Claude is asked during a turn too). */
  latest_in_turn?: boolean;
  /** The turn in progress: its API calls (points) and tool calls so far; null between turns. */
  running?: { turn: number; api_calls: number; tool_calls: number; mcp_calls: number } | null;
  /** Tool and MCP calls of each finished turn. */
  turn_tools?: { turn: number; calls: number; mcp_calls: number }[];
  /** The context versions the session's events announced (v2 on), for the markers on the over-time chart. */
  versions?: ContextVersionMark[];
  /** +1 on every change (live sessions); a push with a revision not above the view's is old. */
  rev?: number;
  /** When the view last changed (unix ms; live sessions only). */
  changed_at?: number | null;
}

/** A context version as the session's events announced it (`context_version`). */
export interface ContextVersionMark {
  n: number;
  reason: string;
  summary: string;
  applied_via: string;
  restored_from?: number | null;
  total_before?: number | null;
  total_after?: number | null;
  /** Turns finished when it was made, and the over-time point it follows. */
  turn: number;
  at_point: number;
}

/** What one layer of the context can do: change it (`ok`, `how`) or why not. */
export interface EditCap { ok: boolean; how?: string; why?: string; per_item?: boolean }

/** The settings a context version runs with (no prompt text: only its size). */
export interface ContextChanges {
  mcp_off?: string[];
  skills_off?: boolean;
  system_prompt?: { mode: "append" | "replace" | string; chars: number; lines: number } | null;
}

export interface ContextVersionRow {
  n: number;
  at_turn: number;
  created_at: string;
  reason: "start" | "apply" | "restore" | string;
  restored_from?: number | null;
  changes: ContextChanges;
  applied_via: string;
  claude_folder_key?: { path: string; disabledMcpServers: string[] | null } | null;
  /** Why the folder's key was not observed (such a version's MCP state is never brought back). */
  key_error?: string | null;
  total_before?: number | null;
  total_after?: number | null;
  summary: string;
}

/** GET /api/v1/sessions/{id}/context/edit */
export interface ContextEditDoc {
  session: string;
  agent?: string;
  display?: string;
  live: boolean;
  between_turns?: boolean;
  caps: Record<"mcp" | "prompt" | "skills" | "agents" | "memory", EditCap> | null;
  current?: number | null;
  versions: ContextVersionRow[];
  folder_key?: { path: string; disabledMcpServers: string[] | null } | { error: string } | null;
  /** "ready", "confirming" (a version waits for Claude's next init to name the conversation it
   *  resumed) or "stopped" (the context was uncertain: the agent was killed; edits and turns wait for Reconcile). */
  gate?: "ready" | "applying" | "confirming" | "stopped";
  /** Edits and turns are stopped until the context is reconciled: why. */
  blocked?: string | null;
  /** The version waiting for Claude to confirm the conversation. */
  confirming?: number | null;
}

/** A pending change set (POST .../context/preview and .../context/apply). */
export interface ContextPending {
  mcp_off: string[];
  mcp_on: string[];
  skills_off?: boolean | null;
  append_prompt?: string | null;
  replace_prompt?: string | null;
  clear_prompt?: boolean;
}

export interface ContextPreview {
  source: string | null;
  total_now: number | null;
  total_after: number | null;
  mcp: { name: string; to: "on" | "off"; status: string | null; tools: number; tokens_loaded: number; tokens_deferred: number; tokens_instructions: number; known: boolean }[];
  after_next_turn: string[];
  restart: boolean;
  cache_warning: { tokens: number | null } | null;
}

/** GET .../context/item: one layer for its drawer (the shape depends on `kind`). */
export type ContextItemDoc =
  | { kind: "mcp"; name: string; server: { name: string; status: string; tools: number; tokens: number }; tools: { server: string; name: string; tokens: number; loaded: boolean }[]; tools_known: boolean; instructions_tokens: number; calls: number; change: EditCap }
  | { kind: "skill" | "agent" | "command"; item: { name: string; source: string; path?: string | null; tokens?: number | null; loaded?: boolean | null; tokens_estimated?: boolean | null }; description: string | null; change: EditCap }
  | { kind: "skills" | "agents" | "commands"; items: { name: string; source: string; tokens?: number | null; path?: string | null; loaded?: boolean | null; tokens_estimated?: boolean | null }[]; listed: boolean; list_origin?: "agent" | "muster" | "none"; count_origin?: "agent" | "muster" | "none"; count: { count: number; tokens: number } | null; change: EditCap }
  | { kind: "memory"; file: { path: string; kind: string; tokens: number }; content: string | null; content_note: string | null; change: EditCap }
  | { kind: "system_prompt"; tokens: number | null; text: string | null; from: string | null; missing: string | null; change: EditCap };

/** WS `context`: a live session's view changed. `view` is the document without its series, and without `latest` or
 *  `turn_tools` when unchanged since the previous push (keep the ones held); `points` are the series points numbered
 *  `from` and up (new or changed since the last push). */
export interface ContextPush {
  type: "context";
  session: string;
  rev: number;
  from: number;
  view: Omit<ContextView, "series" | "latest" | "turn_tools"> & { latest?: ContextView["latest"]; turn_tools?: ContextView["turn_tools"] };
  points: ContextPoint[];
}

/** GET /api/v1/sessions/{id}/statusline */
export interface StatusLineView {
  supported: boolean;
  reason: string | null;
  /** The command as configured (display only; never sent back to the server). */
  command: string | null;
  refresh_ms: number;
  /** The command's stdout, ANSI SGR colours kept, everything else stripped by the server. */
  ansi: string;
  error: string | null;
  t: number;
}

interface Base {
  session: string;
  t: number;
}

export type MusterEvent = Base &
  (
    | { type: "session_started"; agent: string; build: string; route: string | null; model_reported: string | null; agent_session_id: string | null; capabilities: unknown }
    | { type: "chunk"; role: "agent" | "thought"; text: string }
    | { type: "message_end"; role: "agent" | "thought" }
    | { type: "tool_call"; id: string; kind: ToolKind; title: string; status: ToolStatus; locations: string[]; /** the agent's own tool name, when it gives one */ tool?: string | null }
    | { type: "tool_update"; id: string; status: ToolStatus; output_delta: string | null; diff: Diff | null }
    /** Bytes of a tool call's input streamed so far (Claude), no text: only the live token estimate reads it. */
    | { type: "tool_input"; bytes: number }
    | { type: "plan"; entries: PlanEntry[] }
    | {
        type: "usage";
        /** The UNCACHED input (neither read from nor written to the cache), for every agent; null: not reported. */
        input: number | null;
        output: number | null;
        thought: number | null;
        cache_read: number | null;
        cache_write: number | null;
        /** Of cache_write, the part written with the 1-hour TTL (the rest: 5 minutes); null: the split is not reported. */
        cache_write_1h?: number | null;
        context_used: number | null;
        /** That one API call's own uncached input; null: no per-call figure. */
        context_input?: number | null;
        /** Of context_used, what that one API call read from the cache; null: no per-call figure (cache_read may then
         *  be a turn's or a thread's sum). Absent on rows recorded before the field existed. */
        context_cache_read?: number | null;
        /** Of context_used, what that one API call wrote to the cache, and of that the 1-hour part; null: no per-call
         *  figure. Absent on rows recorded before the fields existed. */
        context_cache_write?: number | null;
        context_cache_write_1h?: number | null;
        context_size: number | null;
        cost_usd: number | null;
        source: "stream" | "estimate";
      }
    | { type: "rate_limit"; window: string; used_pct: number; resets_at: number | null }
    | { type: "permission_request"; id: string; tool: string; title: string; options: PermOption[] }
    | { type: "permission_decided"; id: string; option: PermOption; by: "policy" | "user" }
    | { type: "compaction"; before: number | null; after: number | null }
    /** The agent's own account of its context window (Claude: get_context_usage + mcp_status). */
    | { type: "context_usage"; snapshot: ContextSnapshot }
    | { type: "turn_end"; stop_reason: string; duration_ms: number }
    | { type: "error"; kind: string; message: string; retryable: boolean }
    | { type: "exited"; code: number | null; signal: number | null }
    | { type: "recording_issue"; store: string; turn: number | null; message: string }
    | { type: "log_gap"; from?: number; to?: number; dropped: number }
    | { type: "notice"; level: string; message: string }
    /** muster changed what the agent's context holds: version `n` is in force from here (no prompt text). */
    | { type: "context_version"; n: number; reason: string; restored_from?: number | null; summary: string; applied_via: string; total_before: number | null; total_after: number | null }
    | { type: "raw"; payload: unknown }
    /** Not in the engine's event table: the prompt text the user sent. The plan's WS contract does not
     *  list it; the UI assumes the server emits it in the session's event log when a prompt starts a
     *  turn (so replays show it) and when a steer is accepted (`steer: true`). `queued`: it waited for the running turn
     *  to end (a prompt sent meanwhile, or a steer to an agent that cannot be steered mid-turn) and opens the next turn. */
    | { type: "user_prompt"; text: string; steer?: boolean; queued?: boolean }
  );

export interface SeqEvent {
  seq: number;
  event: MusterEvent;
}

export type WsMessage =
  | { type: "event"; session: string; seq: number; event: MusterEvent }
  /** A live session's context view changed (see ContextPush). */
  | ContextPush
  | { type: "sessions"; sessions: SessionSummary[] }
  | { type: "projects_changed"; projects?: SavedProject[] }
  /** The server lagged: expect a fresh snapshot, then replay each live session from its last seq. */
  | { type: "resync" };

// ---- Live Cache Manipulation Inspector & agent-patcher Bridge ------------------------------

export type CacheEventKind =
  | "cache_hit"
  | "cache_warm"
  | "prefix_bust"
  | "ttl_expired"
  | "mcp_toggle"
  | "prompt_patch"
  | "compaction_trim"
  /** The agent reported no cache read for the call. */
  | "unreported";

/** GET /api/v1/sessions/{id}/context/cache: the server's one analysis (muster_core::cache_analysis). Every count the agent
 *  did not report is null, never 0; a cost that needs an unknown is null; `cost_estimated` marks an assumed lifetime. */
export interface CacheTimelineEvent {
  seq: number;
  turn: number;
  ts_ms: number | null;
  kind: CacheEventKind;
  label: string;
  detail: string;
  total_tokens: number;
  cache_read: number | null;
  cache_write: number | null;
  cache_write_1h: number | null;
  uncached_input: number | null;
  hit_ratio: number | null;
  delta_cached: number | null;
  /** The lifetime of the cache entries after the call (from the reported 5-minute / 1-hour split); null: not reported. */
  ttl_seconds: number | null;
  version: number | null;
  /** An edit horizon: the layers the context version edited (a compaction: the layers it trimmed). */
  shifted_layers: string[];
  /** An edit horizon only: the call still read the whole prefix the previous call left cached, so the edit did not
   *  reach the cached prefix. null or absent: another kind of call, or a count it needs was not reported. */
  prefix_kept?: boolean | null;
  /** The call's cache writes at the full write price; null: its writes or the model's prices are unknown. */
  write_cost_usd: number | null;
  cost_estimated: boolean;
}

export interface CacheLayerBreakpoint {
  id: string;
  label: string;
  tokens: number;
  share_pct: number;
  mutable: boolean;
  /** Only where the latest call's totals decide it: `partial` = part of the prefix was read, which layers is unknown. */
  status: "cached" | "uncached" | "partial" | "changed" | "volatile" | "deferred" | "unmeasured";
  source: "measured" | "estimated";
  /** Part of the cacheable prefix (deferred tools and the conversation are not). */
  in_prefix: boolean;
}

/** The prices an analysis used (muster_core::cache_prices, the one table), in $ per million tokens. */
export interface PriceInfo {
  model: string | null;
  priced_as: string | null;
  provider: "anthropic" | "openai" | "google" | "xai" | null;
  input_per_mtok: number | null;
  cache_read_per_mtok: number | null;
  write_short_per_mtok: number | null;
  write_long_per_mtok: number | null;
  short_ttl_seconds: number | null;
  long_ttl_seconds: number | null;
  sources: string[];
  accessed: string | null;
  note: string | null;
}

export interface CacheSummary {
  total_calls: number;
  calls_with_reads: number;
  calls_with_writes: number;
  /** Token-weighted: cached tokens read over all context tokens of the calls that reported a read. */
  hit_ratio: number | null;
  latest_hit_ratio: number | null;
  total_cache_read: number | null;
  total_cache_write: number | null;
  total_cache_write_1h: number | null;
  bust_count: number;
  ttl_expiry_count: number;
  edit_horizon_count: number;
  /** reads x (input price - read price) */
  read_savings_usd: number | null;
  /** writes x (write price - input price) */
  write_premium_usd: number | null;
  /** read savings - write premium */
  net_benefit_usd: number | null;
  /** the full write price of the writes right after a disruption */
  rewrite_cost_usd: number | null;
  costs_estimated: boolean;
  ttl_seconds: number | null;
  prefix_tokens: number;
  deferred_tokens: number;
  pricing: PriceInfo;
  definitions: string[];
}

export interface CacheInspectorDoc {
  session_id: string;
  agent: string;
  model: string | null;
  summary: CacheSummary;
  breakpoints: CacheLayerBreakpoint[];
  events: CacheTimelineEvent[];
}

export interface CacheSimRequest {
  delta_prefix_tokens: number;
  turns_ahead?: number;
  label?: string;
  /** The layer the change is in; absent: the start of the request (all of it written again). */
  layer?: string;
}

export interface CacheSimTurn {
  turn: number;
  baseline_cost_usd: number;
  modified_cost_usd: number;
  cumulative_delta_usd: number;
  cache_read: number;
  cache_write: number;
}

/** POST /api/v1/sessions/{id}/context/cache/simulate (422 when the model is not in the price table). */
export interface CacheSimDoc {
  label: string;
  layer: string | null;
  group: string;
  current_prefix_tokens: number;
  new_prefix_tokens: number;
  delta_prefix_tokens: number;
  conversation_tokens: number;
  kept_cached_tokens: number;
  rewritten_tokens: number;
  priced_as: string;
  input_price_per_m: number;
  read_price_per_m: number;
  write_price_per_m: number;
  write_ttl_seconds: number;
  one_turn_bust_cost_usd: number;
  per_turn_steady_savings_usd: number;
  break_even_turns: number | null;
  net_savings_over_horizon_usd: number;
  turns: CacheSimTurn[];
  assumptions: string[];
  estimated: boolean;
}

export interface PatcherAgentSummary {
  agent: string;
  state: string;
  detail: string;
  drift: string | null;
  blocks_total: number | null;
  blocks_active: number | null;
  blocks_suppressed: number | null;
  blocks_edited: number | null;
  tokens_live: number | null;
  tokens_stock: number | null;
  tokens_saved: number | null;
  saved_pct: number | null;
  bytes_live: number | null;
  bytes_cap: number | null;
  cap_ok: boolean | null;
}

export interface PatcherOverviewDoc {
  installed: boolean;
  binary: string | null;
  error: string | null;
  agents: PatcherAgentSummary[];
}

export interface PatcherPromptBlock {
  id: string;
  title: string;
  category: string;
  status: "active" | "suppressed" | "edited";
  tokens: number;
  delta_tokens: number;
}

export interface PatcherPromptsDoc {
  agent: string;
  summary: PatcherAgentSummary | null;
  blocks: PatcherPromptBlock[];
  error: string | null;
}

export type PatcherActionKind =
  | "toggle"
  | "suppress"
  | "enable"
  | "apply"
  | "depatch"
  | "macro"
  | "snapshot"
  | "restore";

export type PatcherMacroKind = "strip-caps" | "strip-hedging" | "compact-whitespace";

export interface PatcherActionReq {
  agent: string;
  action: PatcherActionKind;
  target?: string;
  macro?: PatcherMacroKind;
}

export type PatcherActionRequest = PatcherActionReq;

export interface PatcherDiffDoc {
  agent: string;
  id: string;
  title: string;
  status: string;
  stock: string;
  base: string;
  live: string;
  unified_diff: string;
  placeholders: string[];
  missing_vars: string[];
}

export interface PatcherAuditIssue {
  severity: string;
  code: string;
  block_id: string | null;
  message: string;
}

export interface PatcherAuditDoc {
  agent: string;
  ok: boolean;
  bytes_live: number;
  byte_cap: number;
  over_cap: boolean;
  poison_count: number;
  issues: PatcherAuditIssue[];
}

export interface PatcherSnapshotRow {
  id: string;
  created_at: string;
  note: string;
  bytes: number;
}

export interface PatcherSnapshotsDoc {
  agent: string;
  snapshots: PatcherSnapshotRow[];
}

export interface PerfBenchCase {
  name: string;
  p50_ms: number;
  p95_ms: number;
  min_ms: number;
  ok: boolean;
}

export interface PerfBenchRun {
  id: string;
  ts_ms: number;
  iso_time: string;
  git_sha: string;
  label: string;
  source: string;
  p50_ms: number;
  p95_ms: number;
  mean_ms: number;
  cases: PerfBenchCase[];
}

export interface PerfBenchDoc {
  history: PerfBenchRun[];
  latest: PerfBenchRun | null;
  baseline: PerfBenchRun | null;
}

export interface PerfBenchRunResponse {
  ok: boolean;
  run: PerfBenchRun;
}

export interface PerfLiveRoute {
  route: string;
  count: number;
  p50_ms: number;
  p95_ms: number;
  min_ms: number;
  max_ms: number;
  last_ms: number;
}

export interface PerfLiveDoc {
  routes: PerfLiveRoute[];
  uptime_s: number;
  cache_hits: number;
  cache_misses: number;
}
