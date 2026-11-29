//! `GET /api/v1/sessions/{id}/statusline?cols=N`: the output of the user's own Claude Code status
//! line command, run for a Claude session.
//!
//! The threat model, in one place:
//! - the command comes ONLY from the `statusLine` setting (Claude Code's precedence:
//!   `<cwd>/.claude/settings.local.json` > `<cwd>/.claude/settings.json` > `~/.claude/settings.json`),
//!   and the two project files count only when Claude Code marked the folder trusted
//!   (`folder_trusted`), so a cloned repo cannot run a command by being opened;
//!   the request supplies one number, `cols` (clamped to 40..=400), and it only becomes `COLUMNS`;
//! - the JSON on the command's stdin is built from the session, never from the request;
//! - the command runs in its own process group with a deadline; on timeout (or when it floods stdout)
//!   the whole group is killed; stdout is capped; stderr is dropped;
//! - the output keeps SGR colour escapes and newlines only, so a hostile line cannot move the cursor,
//!   set a title, open a link or reach the clipboard when the page (or `muster sessions statusline`)
//!   renders it;
//! - one run per session is in flight; later callers wait for it and take its cached answer.
//!
//! The route sits behind `security::guard` like every other `/api` route (Host, Origin, cookie).

use crate::live::{lock, LState, Meta};
use crate::AppState;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// How long the command may run (Claude Code's own status line deadline is of this order).
pub const TIMEOUT: Duration = Duration::from_secs(3);
/// The most stdout kept.
pub const OUT_CAP: usize = 16 * 1024;
/// The shortest cache time (and so the shortest gap between two runs of the command).
pub const MIN_REFRESH_MS: u64 = 300;
const MAX_REFRESH_MS: u64 = 300_000;
const DEFAULT_REFRESH_MS: u64 = 3000;
const MAX_SETTINGS_BYTES: u64 = 1 << 20;
pub const UNTRUSTED: &str = "the status line runs only in folders Claude Code trusts";
const MAX_COMMAND_CHARS: usize = 4096;

/// The `statusLine` setting once read.
#[derive(Debug, Clone, PartialEq)]
pub struct Setting {
    pub command: String,
    pub refresh_ms: u64,
}

/// What the settings say about the status line.
#[derive(Debug, Clone, PartialEq)]
pub enum Found {
    None,
    /// The folder is not one Claude Code trusts: no status line runs there, whatever the settings say.
    Untrusted,
    /// A `statusLine` that is not a runnable command (another type, or empty).
    Unusable(String),
    Command(Setting),
}

fn read_settings(path: &FsPath) -> Option<Value> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SETTINGS_BYTES {
        return None;
    }
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn parse_setting(v: &Value) -> Found {
    let Some(o) = v.as_object() else {
        return Found::Unusable("statusLine is not an object".into());
    };
    if o.get("type").and_then(Value::as_str) != Some("command") {
        return Found::Unusable("statusLine is not of type command".into());
    }
    let cmd = o
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if cmd.is_empty() {
        return Found::Unusable("statusLine has no command".into());
    }
    if cmd.chars().count() > MAX_COMMAND_CHARS {
        return Found::Unusable("statusLine command is too long".into());
    }
    let refresh_ms = o
        .get("refreshInterval")
        .and_then(Value::as_f64)
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(|s| (s * 1000.0) as u64)
        .unwrap_or(DEFAULT_REFRESH_MS)
        .clamp(MIN_REFRESH_MS, MAX_REFRESH_MS);
    Found::Command(Setting {
        command: cmd.to_string(),
        refresh_ms,
    })
}

#[derive(Deserialize, Default)]
struct TrustFile {
    #[serde(default)]
    projects: HashMap<String, TrustEntry>,
}

#[derive(Deserialize, Default)]
struct TrustEntry {
    #[serde(default, rename = "hasTrustDialogAccepted")]
    accepted: serde_json::Value,
}

const MAX_TRUST_FILE: u64 = 64 << 20;

/// Has Claude Code marked this folder trusted? The rule is Claude Code's own (read from the
/// installed 2.1.325 binary): `~/.claude.json` -> `projects["<real path>"].hasTrustDialogAccepted`
/// is exactly `true` for the folder or for a folder above it (the walk goes up); the home folder's
/// own entry never counts (its trust is session-only). The upward search ends at the repository
/// root, as in Claude Code (proved from the binary: the walk is bounded by the git root). Only that one boolean is read: the typed
/// parse keeps nothing else of the file (it holds account data). A missing, unreadable, oversize
/// or malformed file, or a folder that cannot be resolved, is untrusted.
/// `CLAUDE_CODE_IGNORE_PERSISTED_TRUST` set also means untrusted, as for Claude Code itself.
/// (Not mirrored: Claude Code's special handling of git worktrees, which only makes it stricter
/// here: a linked worktree needs its own or a parent's entry.)
/// The key Claude Code files a folder under in `~/.claude.json` `projects`: its
/// `normalizePathForConfigKey` (2.1.325, read from the binary) is the normalised path, with every
/// `\` turned into `/` on Windows. Rust's canonical paths on Windows carry the verbatim prefix
/// (`\\?\C:\…`, `\\?\UNC\server\share\…`), which Claude Code never writes, so it is dropped first.
pub fn claude_config_key(canonical: &str, windows: bool) -> String {
    if !windows {
        return canonical.to_string();
    }
    let plain = if let Some(rest) = canonical.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = canonical.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        canonical.to_string()
    };
    plain.replace('\\', "/")
}

pub fn folder_trusted(cwd: &FsPath, claude_home: &FsPath) -> bool {
    if std::env::var_os("CLAUDE_CODE_IGNORE_PERSISTED_TRUST").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    let Ok(real) = std::fs::canonicalize(cwd) else {
        return false;
    };
    let file = claude_home.join(".claude.json");
    let Ok(meta) = std::fs::metadata(&file) else {
        return false;
    };
    if !meta.is_file() || meta.len() > MAX_TRUST_FILE {
        return false;
    }
    let Ok(bytes) = std::fs::read(&file) else {
        return false;
    };
    let Ok(t) = serde_json::from_slice::<TrustFile>(&bytes) else {
        return false;
    };
    let home = std::fs::canonicalize(claude_home).unwrap_or_else(|_| claude_home.to_path_buf());
    let trusted = |a: &FsPath| {
        a != home
            && a.to_str()
                .map(|k| claude_config_key(k, cfg!(windows)))
                .and_then(|k| t.projects.get(&k))
                .is_some_and(|e| e.accepted == Value::Bool(true))
    };
    // Claude Code's search for a trusted folder stops at the repository root (the first folder
    // from the cwd up that holds `.git`, a directory or a file, not a link): trusting /work does
    // not trust a repository cloned into it. Outside a repository only the folder itself counts.
    match repo_root(&real) {
        Some(root) => real
            .ancestors()
            .take_while(|a| a.starts_with(&root))
            .any(trusted),
        None => trusted(&real),
    }
}

/// The first folder from `from` upward that holds `.git` as a directory or a file. A `.git` that
/// is a link ends the search with no root (Claude Code refuses to follow it).
fn repo_root(from: &FsPath) -> Option<PathBuf> {
    for a in from.ancestors() {
        match std::fs::symlink_metadata(a.join(".git")) {
            Ok(m) if m.is_dir() || m.is_file() => return Some(a.to_path_buf()),
            Ok(_) => return None,
            Err(_) => {}
        }
    }
    None
}

/// The status line setting with Claude Code's precedence. `claude_home` is the folder that holds
/// `.claude/` and `.claude.json` (the user's home). An untrusted folder (`folder_trusted`) runs no
/// status line at all.
pub fn find_setting(cwd: &FsPath, claude_home: &FsPath) -> Found {
    // Claude Code runs no status line before the workspace is trusted ("workspace trust required"),
    // so an untrusted folder runs nothing: not the project's command, and not the user's either
    // (a user command such as `node .claude/statusline.js` would run the clone's own script).
    if !folder_trusted(cwd, claude_home) {
        return Found::Untrusted;
    }
    let files = [
        cwd.join(".claude").join("settings.local.json"),
        cwd.join(".claude").join("settings.json"),
        claude_home.join(".claude").join("settings.json"),
    ];
    for f in &files {
        if let Some(v) = read_settings(f) {
            if let Some(s) = v.get("statusLine").filter(|s| !s.is_null()) {
                return parse_setting(s);
            }
        }
    }
    Found::None
}

/// `claude-opus-5-5[1m]` -> `Opus 5.5`; an id of another shape is kept as it is.
pub fn display_name(id: &str) -> String {
    let base = id.split('[').next().unwrap_or(id);
    let Some(rest) = base.strip_prefix("claude-") else {
        return id.to_string();
    };
    let parts: Vec<&str> = rest.split('-').collect();
    let family = parts.first().copied().unwrap_or("");
    let ver: Vec<&str> = parts[1..]
        .iter()
        .copied()
        .take_while(|p| p.len() <= 2 && p.chars().all(|c| c.is_ascii_digit()))
        .collect();
    if family.is_empty() || !family.chars().all(|c| c.is_ascii_alphabetic()) || ver.is_empty() {
        return id.to_string();
    }
    let mut f = family.to_string();
    f[..1].make_ascii_uppercase();
    format!("{f} {}", ver.join("."))
}

/// The latest COMPLETE per-API-call usage: one record with input, output, cache read and cache
/// creation together. Claude also emits output-only deltas (skipped) and, at the end of a turn,
/// the turn's aggregate `result` usage (the last `usage` row before `turn_end`, summed over every
/// call of the turn, so it is not what the context holds now): that one is skipped too.
fn last_usage(log: &VecDeque<Value>) -> Option<&Value> {
    let complete = |r: &Value| {
        ["input", "output", "cache_read", "cache_write"]
            .iter()
            .all(|k| r[*k].is_u64())
    };
    let (mut best, mut pend): (Option<&Value>, Option<&Value>) = (None, None);
    for r in log {
        match r["type"].as_str() {
            Some("usage") => {
                if let Some(p) = pend.replace(r).filter(|p| complete(p)) {
                    best = Some(p);
                }
            }
            Some("turn_end") => pend = None,
            _ => {}
        }
    }
    pend.filter(|p| complete(p)).or(best)
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

/// The transcript file of Claude's own session, only when it is safe to name: the id is a
/// canonical UUID (the agent supplies it; it never becomes a path otherwise), the file is a
/// regular file and not a link, and its real path lies inside `~/.claude/projects`.
pub(crate) fn transcript_path(
    claude_home: &FsPath,
    cwd: &str,
    claude_session: &str,
) -> Option<PathBuf> {
    if !is_uuid(claude_session) {
        return None;
    }
    let dir: String = cwd
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let projects = claude_home.join(".claude").join("projects");
    let p = projects.join(dir).join(format!("{claude_session}.jsonl"));
    if !std::fs::symlink_metadata(&p).ok()?.is_file() {
        return None;
    }
    let real = std::fs::canonicalize(&p).ok()?;
    real.starts_with(std::fs::canonicalize(&projects).ok()?)
        .then_some(p)
}

/// Claude Code's status line input for this session. The field set is the one the installed
/// Claude Code 2.1.325 builds (read from its binary): `session_id`, `transcript_path`, `cwd`,
/// `model`, `workspace`, `output_style`, `cost`, `context_window`, `exceeds_200k_tokens`, and
/// `rate_limits` when it knows them. `hook_event_name` is NOT sent: that build does not put it in
/// this payload. `version` is not sent either (the session does not know the build's version).
pub fn build_input(meta: &Meta, st: &LState, claude_home: &FsPath) -> Value {
    let started = st
        .log
        .iter()
        .find(|r| r["type"] == "session_started")
        .cloned()
        .unwrap_or(Value::Null);
    let session_id = started["agent_session_id"]
        .as_str()
        .unwrap_or(&meta.id)
        .to_string();
    let model_id = st
        .model_reported
        .clone()
        .or_else(|| started["model_reported"].as_str().map(str::to_string))
        .unwrap_or_default();
    let usage = last_usage(&st.log);
    let get = |k: &str| usage.and_then(|u| u[k].as_u64());
    let (input, output) = (get("input"), get("output"));
    let (cache_read, cache_write) = (get("cache_read"), get("cache_write"));
    // every context_window field comes from this one record; only the window size is the model's
    let size = st
        .context
        .and_then(|c| c.1)
        .filter(|s| *s > 0)
        .unwrap_or(200_000);
    let total_in = input.unwrap_or(0) + cache_read.unwrap_or(0) + cache_write.unwrap_or(0);
    let (pct, remaining, current) = if usage.is_some() {
        let p = ((total_in as f64 / size as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0);
        (
            json!(p as u64),
            json!(100 - p as u64),
            json!({
                "input_tokens": input.unwrap_or(0),
                "output_tokens": output.unwrap_or(0),
                "cache_creation_input_tokens": cache_write.unwrap_or(0),
                "cache_read_input_tokens": cache_read.unwrap_or(0),
            }),
        )
    } else {
        (Value::Null, Value::Null, Value::Null)
    };
    let cost = st.cost(st.cur.billing).map(|(a, b)| a + b).unwrap_or(0.0);
    let started_ms = st
        .turns
        .first()
        .map(|_| meta.opened.elapsed().as_millis() as u64)
        .unwrap_or(0);
    let mut v = Map::new();
    v.insert("session_id".into(), json!(session_id));
    if let Some(p) = transcript_path(claude_home, &meta.cwd, &session_id) {
        v.insert("transcript_path".into(), json!(p.to_string_lossy()));
    }
    v.insert("cwd".into(), json!(meta.cwd));
    v.insert(
        "model".into(),
        json!({"id": model_id, "display_name": display_name(&model_id)}),
    );
    v.insert(
        "workspace".into(),
        json!({"current_dir": meta.cwd, "project_dir": meta.cwd, "added_dirs": []}),
    );
    v.insert("output_style".into(), json!({"name": "default"}));
    v.insert(
        "cost".into(),
        json!({
            "total_cost_usd": cost,
            "total_duration_ms": started_ms,
            "total_api_duration_ms": 0,
            "total_lines_added": 0,
            "total_lines_removed": 0,
        }),
    );
    v.insert(
        "context_window".into(),
        json!({
            "total_input_tokens": total_in,
            "total_output_tokens": output.unwrap_or(0),
            "context_window_size": size,
            "current_usage": current,
            "used_percentage": pct,
            "remaining_percentage": remaining,
        }),
    );
    v.insert("exceeds_200k_tokens".into(), json!(total_in > 200_000));
    let mut limits = Map::new();
    for w in ["five_hour", "seven_day"] {
        if let Some(r) = st.rate.get(w) {
            let mut o = Map::new();
            o.insert("used_percentage".into(), json!(r.used_pct));
            if let Some(t) = r.resets_at {
                o.insert("resets_at".into(), json!(t));
            }
            limits.insert(w.into(), Value::Object(o));
        }
    }
    if !limits.is_empty() {
        v.insert("rate_limits".into(), Value::Object(limits));
    }
    Value::Object(v)
}

/// Keep SGR escapes (`ESC [ digits ; : m`) and `\n`; drop every other escape sequence and control
/// character (OSC, DCS, APC, cursor moves, CR, BEL, C1 controls, bidi overrides). A tab becomes a space.
pub fn sanitize(raw: &str) -> String {
    let cs: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        match c {
            '\u{1b}' => {
                i += 1;
                match cs.get(i) {
                    Some('[') => {
                        // CSI: parameter bytes 0x30-0x3F, intermediates 0x20-0x2F, one final 0x40-0x7E.
                        let start = i + 1;
                        let mut j = start;
                        while j < cs.len() && ('\u{30}'..='\u{3f}').contains(&cs[j]) {
                            j += 1;
                        }
                        let params_end = j;
                        while j < cs.len() && ('\u{20}'..='\u{2f}').contains(&cs[j]) {
                            j += 1;
                        }
                        let fin = cs.get(j).copied();
                        let sgr = fin == Some('m')
                            && j == params_end
                            && params_end - start <= 64
                            && cs[start..params_end]
                                .iter()
                                .all(|c| c.is_ascii_digit() || *c == ';' || *c == ':');
                        if sgr {
                            out.push('\u{1b}');
                            out.push('[');
                            out.extend(&cs[start..params_end]);
                            out.push('m');
                        }
                        i = if fin.is_some_and(|f| ('\u{40}'..='\u{7e}').contains(&f)) {
                            j + 1
                        } else {
                            j
                        };
                    }
                    // OSC, DCS, SOS, PM, APC: a string that ends at BEL or ST (ESC \).
                    Some(']' | 'P' | 'X' | '^' | '_') => {
                        i += 1;
                        while i < cs.len() {
                            if cs[i] == '\u{7}' {
                                i += 1;
                                break;
                            }
                            if cs[i] == '\u{1b}' && cs.get(i + 1) == Some(&'\\') {
                                i += 2;
                                break;
                            }
                            i += 1;
                        }
                    }
                    // nF escapes (ESC, intermediates, final) and two-character escapes.
                    Some(c2) if ('\u{20}'..='\u{2f}').contains(c2) => {
                        while i < cs.len() && ('\u{20}'..='\u{2f}').contains(&cs[i]) {
                            i += 1;
                        }
                        i += 1;
                    }
                    Some(_) => i += 1,
                    None => {}
                }
            }
            '\n' => {
                out.push('\n');
                i += 1;
            }
            '\t' => {
                out.push(' ');
                i += 1;
            }
            c if c.is_control()
                || ('\u{202a}'..='\u{202e}').contains(&c)
                || ('\u{2066}'..='\u{2069}').contains(&c)
                || ('\u{200e}'..='\u{200f}').contains(&c) =>
            {
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    // Claude Code drops blank lines and trailing blanks; the left padding stays (it aligns the rows).
    out.lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(unix)]
fn kill_group(pid: u32) {
    // SAFETY: kill(2) on the group the command was started as the leader of.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
}

#[cfg(windows)]
fn kill_group(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

/// Run `command` the way Claude Code does (`sh -c` on Unix, `cmd.exe /d /s /c "…"` on Windows) in `cwd`, with
/// `stdin` on its standard input and `COLUMNS` set. At most `OUT_CAP` bytes of stdout come back.
pub async fn run_command(
    command: &str,
    cwd: &FsPath,
    stdin: &str,
    cols: u16,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    // Windows: run it the way Claude Code's runtime (Node) does, `cmd.exe /d /s /c "<command>"`
    // with the command passed verbatim. Rust's own argument quoting would escape the command's
    // inner quotes as \", which cmd.exe does not understand: a quoted path reached the program
    // mangled (python exited 2, "can't open file"; seen on the Windows CI runner).
    #[cfg(windows)]
    let mut c = {
        let mut c = tokio::process::Command::new("cmd.exe");
        c.raw_arg("/d /s /c").raw_arg(format!("\"{command}\""));
        c
    };
    #[cfg(not(windows))]
    let mut c = {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    c.current_dir(cwd)
        .env("COLUMNS", cols.to_string())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    c.process_group(0);
    let mut child = c.spawn().map_err(|e| format!("cannot start: {e}"))?;
    let pid = child.id().unwrap_or(0);
    let deadline = tokio::time::Instant::now() + timeout;
    if let Some(mut si) = child.stdin.take() {
        let data = stdin.as_bytes().to_vec();
        tokio::spawn(async move {
            let _ = si.write_all(&data).await;
            let _ = si.write_all(b"\n").await;
            let _ = si.shutdown().await;
        });
    }
    let Some(so) = child.stdout.take() else {
        return Err("no stdout".into());
    };
    let mut buf = Vec::new();
    let mut lim = so.take(OUT_CAP as u64 + 1);
    match tokio::time::timeout_at(deadline, lim.read_to_end(&mut buf)).await {
        Err(_) => {
            if pid != 0 {
                kill_group(pid);
            }
            let _ = child.wait().await;
            return Err(format!("timed out after {} s", timeout.as_secs_f32()));
        }
        Ok(Err(e)) => {
            if pid != 0 {
                kill_group(pid);
            }
            let _ = child.wait().await;
            return Err(format!("read failed: {e}"));
        }
        Ok(Ok(_)) => {}
    }
    let capped = buf.len() > OUT_CAP;
    if capped {
        buf.truncate(OUT_CAP);
        if pid != 0 {
            kill_group(pid);
        }
    }
    match tokio::time::timeout_at(deadline, child.wait()).await {
        Err(_) => {
            if pid != 0 {
                kill_group(pid);
            }
            let _ = child.wait().await;
            Err(format!("timed out after {} s", timeout.as_secs_f32()))
        }
        Ok(Err(e)) => Err(format!("wait failed: {e}")),
        Ok(Ok(status)) if capped || status.success() => Ok(buf),
        Ok(Ok(status)) => Err(match status.code() {
            Some(n) => format!("exited with status {n}"),
            None => "killed by a signal".to_string(),
        }),
    }
}

struct Cached {
    at: Instant,
    command: String,
    cols: u16,
    view: Value,
}

/// Per-session cache and single flight for the status line.
pub struct Runner {
    slots: Mutex<HashMap<String, Arc<tokio::sync::Mutex<Option<Cached>>>>>,
    timeout: Duration,
}

impl Default for Runner {
    fn default() -> Self {
        Runner::with_timeout(TIMEOUT)
    }
}

impl Runner {
    pub fn with_timeout(timeout: Duration) -> Runner {
        Runner {
            slots: Mutex::new(HashMap::new()),
            timeout,
        }
    }

    fn slot(
        &self,
        id: &str,
        keep: impl Fn(&str) -> bool,
    ) -> Arc<tokio::sync::Mutex<Option<Cached>>> {
        let mut m = lock(&self.slots);
        if m.len() > 64 {
            m.retain(|k, v| keep(k) || Arc::strong_count(v) > 1);
        }
        m.entry(id.to_string()).or_default().clone()
    }

    /// The view for one session: the cached one while it is younger than `refresh_ms`, else a
    /// new run. The session's slot is held across the run, so concurrent callers share it.
    #[allow(clippy::too_many_arguments)]
    async fn view(
        &self,
        id: &str,
        keep: impl Fn(&str) -> bool,
        setting: &Setting,
        cwd: &FsPath,
        input: &Value,
        cols: u16,
    ) -> Value {
        let slot = self.slot(id, keep);
        let mut g = slot.lock().await;
        if let Some(c) = g.as_ref() {
            if c.command == setting.command
                && c.cols == cols
                && c.at.elapsed() < Duration::from_millis(setting.refresh_ms)
            {
                return c.view.clone();
            }
        }
        let view = compute(setting, cwd, input, cols, self.timeout).await;
        *g = Some(Cached {
            at: Instant::now(),
            command: setting.command.clone(),
            cols,
            view: view.clone(),
        });
        view
    }
}

/// Redact the denylisted family from the visible rows, keeping the SGR colours of every row that
/// does not name it. A row that does is rebuilt from its plain text (the colour of that row goes:
/// a codes-in-the-middle spelling must not slip past the check).
pub fn redact_output(s: &str) -> String {
    let plain = |l: &str| {
        let mut out = String::new();
        let mut it = l.chars().peekable();
        while let Some(c) = it.next() {
            if c == '\u{1b}' && it.peek() == Some(&'[') {
                for d in it.by_ref() {
                    if d == 'm' {
                        break;
                    }
                }
            } else {
                out.push(c);
            }
        }
        out
    };
    s.lines()
        .map(|l| {
            let p = plain(l);
            if muster_core::denylist::is_banned(&p) {
                muster_core::denylist::redact(&p)
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Run the command once and make the view of it. Never fails: an error is the view's `error`.
async fn compute(
    setting: &Setting,
    cwd: &FsPath,
    input: &Value,
    cols: u16,
    timeout: Duration,
) -> Value {
    let res = run_command(&setting.command, cwd, &input.to_string(), cols, timeout).await;
    let (ansi, error) = match res {
        Ok(b) => (
            redact_output(&sanitize(&String::from_utf8_lossy(&b))),
            Value::Null,
        ),
        Err(e) => (String::new(), json!(muster_core::denylist::redact(&e))),
    };
    json!({
        "supported": true, "reason": null, "command": muster_core::denylist::redact(&setting.command),
        "refresh_ms": setting.refresh_ms, "ansi": ansi, "error": error, "t": now_ms(),
    })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn unsupported(reason: &str, command: Option<&str>) -> Value {
    json!({"supported": false, "reason": reason, "command": command, "refresh_ms": 0,
           "ansi": "", "error": null, "t": now_ms()})
}

/// The status line view of a RECORDED session (`muster sessions statusline`): the session is rebuilt
/// from its transcript (the same fold the live log uses), then the same setting, input and runner
/// code as the endpoint. The CLI process has no live session, so nothing is cached.
pub fn recorded_view(
    muster_home: &FsPath,
    claude_home: &FsPath,
    id: &str,
    cols: u32,
) -> Result<Value, String> {
    let rec = crate::recent::load(muster_home)
        .remove(id)
        .ok_or("no such session")?;
    let agent = rec.launch["agent"].as_str().unwrap_or("").to_string();
    if agent != "claude" {
        return Ok(unsupported("only Claude Code has a status line", None));
    }
    let cwd = rec.launch["cwd"].as_str().unwrap_or("").to_string();
    let setting = match find_setting(FsPath::new(&cwd), claude_home) {
        Found::Command(s) => s,
        Found::None => {
            return Ok(unsupported(
                "no statusLine command in your Claude settings",
                None,
            ))
        }
        Found::Untrusted => return Ok(unsupported(UNTRUSTED, None)),
        Found::Unusable(why) => return Ok(unsupported(&why, None)),
    };
    let meta = Meta {
        id: id.to_string(),
        agent,
        build: rec.launch["build"].as_str().unwrap_or("").to_string(),
        cwd: cwd.clone(),
        permission: String::new(),
        started_at: String::new(),
        native_steer: false,
        opened: Instant::now(),
        launch: None,
        auth: muster_core::accounts::AuthSource::own("claude"),
        compaction: None,
    };
    let mut st = LState::default();
    let mut from = 0;
    while let Some(page) = muster_core::transcript::read(muster_home, id, from, 5000) {
        if page.events.is_empty() {
            break;
        }
        for row in &page.events {
            if let Ok(e) = serde_json::from_value::<muster_core::event::Event>(row.clone()) {
                let r = st.apply(&e);
                st.push_log(r);
            }
        }
        from = page.next;
    }
    let input = build_input(&meta, &st, claude_home);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    Ok(rt.block_on(compute(
        &setting,
        FsPath::new(&cwd),
        &input,
        cols.clamp(40, 400) as u16,
        TIMEOUT,
    )))
}

#[derive(Deserialize)]
pub struct Q {
    cols: Option<u32>,
}

/// `GET /api/v1/sessions/{id}/statusline?cols=N`. The only request input is `cols`.
pub async fn handler(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<Q>,
) -> Response {
    let cols = q.cols.unwrap_or(120).clamp(40, 400) as u16;
    let Some(l) = st.live(&id) else {
        let known = crate::recent::load(&st.home).contains_key(&id);
        return if known {
            Json(unsupported("the session has ended", None)).into_response()
        } else {
            (
                axum::http::StatusCode::NOT_FOUND,
                Json(json!({"error": "no such session"})),
            )
                .into_response()
        };
    };
    if l.meta.agent != "claude" {
        return Json(unsupported("only Claude Code has a status line", None)).into_response();
    }
    let (input, ended) = {
        let s = lock(&l.state);
        (
            build_input(&l.meta, &s, &st.claude_home),
            s.closed || s.exited,
        )
    };
    if ended {
        return Json(unsupported("the session has ended", None)).into_response();
    }
    let cwd = PathBuf::from(&l.meta.cwd);
    let home = st.claude_home.clone();
    let cwd2 = cwd.clone();
    let found = tokio::task::spawn_blocking(move || find_setting(&cwd2, &home))
        .await
        .unwrap_or(Found::None);
    let setting = match found {
        Found::Command(s) => s,
        Found::None => {
            return Json(unsupported(
                "no statusLine command in your Claude settings",
                None,
            ))
            .into_response()
        }
        Found::Untrusted => return Json(unsupported(UNTRUSTED, None)).into_response(),
        Found::Unusable(why) => return Json(unsupported(&why, None)).into_response(),
    };
    let v = st
        .statusline
        .view(&id, |k| st.live(k).is_some(), &setting, &cwd, &input, cols)
        .await;
    Json(v).into_response()
}

#[cfg(test)]
mod tests {
    /// The key Claude Code writes for a (canonical) folder on this OS.
    fn cc_key(p: &FsPath) -> String {
        claude_config_key(&p.to_string_lossy(), cfg!(windows))
    }

    #[test]
    fn the_trust_key_is_claude_codes_config_key() {
        // Unix keys are the path as is
        assert_eq!(claude_config_key("/work/repo", false), "/work/repo");
        // Windows: Claude Code writes forward slashes and no verbatim prefix
        assert_eq!(
            claude_config_key(r"\\?\C:\Users\me\repo", true),
            "C:/Users/me/repo"
        );
        assert_eq!(
            claude_config_key(r"C:\Users\me\repo", true),
            "C:/Users/me/repo"
        );
        assert_eq!(
            claude_config_key(r"\\?\UNC\server\share\repo", true),
            "//server/share/repo"
        );
    }

    use super::*;

    #[test]
    fn display_names() {
        assert_eq!(display_name("claude-opus-5-5"), "Opus 5.5");
        assert_eq!(display_name("claude-haiku-5-5[1m]"), "Haiku 5.5");
        assert_eq!(display_name("claude-sonnet-5"), "Sonnet 5");
        assert_eq!(display_name("gpt-x"), "gpt-x");
        assert_eq!(display_name("claude-fake-1"), "Fake 1");
        assert_eq!(display_name(""), "");
    }

    #[test]
    fn sanitize_keeps_sgr_and_newlines_only() {
        let kept = "\u{1b}[1m\u{1b}[38;2;1;2;3mhi\u{1b}[0m\n  second\u{1b}[38:5:71m!\u{1b}[0m";
        assert_eq!(sanitize(kept), kept);
        // OSC (title, hyperlink, clipboard), BEL- and ST-terminated
        assert_eq!(sanitize("a\u{1b}]0;pwned\u{7}b"), "ab");
        assert_eq!(
            sanitize("a\u{1b}]8;;http://evil\u{1b}\\link\u{1b}]8;;\u{1b}\\b"),
            "alinkb"
        );
        assert_eq!(sanitize("a\u{1b}]52;c;ZXZpbA==\u{7}b"), "ab");
        // cursor moves, erase, private modes, a CSI with an intermediate byte
        assert_eq!(
            sanitize("a\u{1b}[2J\u{1b}[H\u{1b}[10;5Hb\u{1b}[?25l\u{1b}[1 qc"),
            "abc"
        );
        // DCS, APC, two-character escapes, a lone trailing ESC
        assert_eq!(
            sanitize("a\u{1b}Pq data\u{1b}\\b\u{1b}_x\u{7}c\u{1b}7d\u{1b}"),
            "abcd"
        );
        // CR, BEL, backspace, NUL, a C1 CSI, bidi overrides
        assert_eq!(
            sanitize("a\rb\u{7}c\u{8}d\u{0}e\u{9b}2Jf\u{202e}g"),
            "abcde2Jfg"
        );
        // a CSI whose final byte is not `m` is dropped (the trailing `m` is plain text)
        assert_eq!(sanitize("\u{1b}[1xm"), "m");
        // a very long parameter list is dropped
        assert_eq!(sanitize(&format!("\u{1b}[{}mx", "1;".repeat(80))), "x");
        // tabs and blank lines
        assert_eq!(sanitize("a\tb\n\n  \nc  \n"), "a b\nc");
    }

    #[test]
    fn setting_precedence_and_shape() {
        let d = tempfile::tempdir().unwrap();
        let (cwd, home) = (d.path().join("proj"), d.path().join("home"));
        std::fs::create_dir_all(cwd.join(".claude")).unwrap();
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        let w = |p: PathBuf, s: &str| std::fs::write(p, s).unwrap();
        let key = cc_key(&std::fs::canonicalize(&cwd).unwrap());
        w(
            home.join(".claude.json"),
            &json!({"projects": {key: {"hasTrustDialogAccepted": true}}}).to_string(),
        );
        assert_eq!(find_setting(&cwd, &home), Found::None);
        w(
            home.join(".claude/settings.json"),
            r#"{"statusLine":{"type":"command","command":"echo user","refreshInterval":1}}"#,
        );
        assert_eq!(
            find_setting(&cwd, &home),
            Found::Command(Setting {
                command: "echo user".into(),
                refresh_ms: 1000
            })
        );
        w(
            cwd.join(".claude/settings.json"),
            r#"{"statusLine":{"type":"command","command":"echo project"}}"#,
        );
        assert_eq!(
            find_setting(&cwd, &home),
            Found::Command(Setting {
                command: "echo project".into(),
                refresh_ms: DEFAULT_REFRESH_MS
            })
        );
        w(
            cwd.join(".claude/settings.local.json"),
            r#"{"statusLine":{"type":"command","command":"echo local","refreshInterval":0.05}}"#,
        );
        assert_eq!(
            find_setting(&cwd, &home),
            Found::Command(Setting {
                command: "echo local".into(),
                refresh_ms: MIN_REFRESH_MS
            })
        );
        // another type, or no command, is unusable and does NOT fall through to a lower file
        w(
            cwd.join(".claude/settings.local.json"),
            r#"{"statusLine":{"type":"static","text":"x"}}"#,
        );
        assert!(matches!(find_setting(&cwd, &home), Found::Unusable(_)));
        w(
            cwd.join(".claude/settings.local.json"),
            r#"{"statusLine":{"type":"command","command":"  "}}"#,
        );
        assert!(matches!(find_setting(&cwd, &home), Found::Unusable(_)));
        // a file with other keys only, or broken JSON, is skipped
        w(cwd.join(".claude/settings.local.json"), r#"{"model":"x"}"#);
        w(cwd.join(".claude/settings.json"), "{ not json");
        assert_eq!(
            find_setting(&cwd, &home),
            Found::Command(Setting {
                command: "echo user".into(),
                refresh_ms: 1000
            })
        );
        // an oversize interval is clamped
        w(
            home.join(".claude/settings.json"),
            r#"{"statusLine":{"type":"command","command":"x","refreshInterval":999999}}"#,
        );
        assert_eq!(
            find_setting(&cwd, &home),
            Found::Command(Setting {
                command: "x".into(),
                refresh_ms: MAX_REFRESH_MS
            })
        );
    }

    #[test]
    fn trust_stops_at_the_repository_root() {
        let d = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(d.path()).unwrap().join("home");
        let work = home.join("work");
        let clone = work.join("clone");
        let sub = clone.join("src").join("deep");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(clone.join(".git")).unwrap();
        let plain = work.join("plain").join("inner");
        std::fs::create_dir_all(&plain).unwrap();
        let file = home.join(".claude.json");
        let set = |paths: &[&FsPath]| {
            let projects: Map<String, Value> = paths
                .iter()
                .map(|p| (cc_key(p), json!({"hasTrustDialogAccepted": true})))
                .collect();
            std::fs::write(&file, json!({ "projects": projects }).to_string()).unwrap();
        };
        // trusting /work does not trust a repository cloned into it, nor anything inside it
        set(&[&work]);
        assert!(!folder_trusted(&clone, &home));
        assert!(!folder_trusted(&sub, &home));
        // the repository root's own entry trusts it and the folders below it
        set(&[&clone]);
        assert!(folder_trusted(&clone, &home));
        assert!(folder_trusted(&sub, &home));
        // a folder between the cwd and the root counts too
        set(&[&clone.join("src")]);
        assert!(folder_trusted(&sub, &home));
        assert!(!folder_trusted(&clone, &home));
        // outside a repository only the exact folder counts, not its parent
        set(&[&work]);
        assert!(!folder_trusted(&plain, &home));
        set(&[&plain]);
        assert!(folder_trusted(&plain, &home));
        // a `.git` FILE (a linked worktree or submodule) is a repository root as well
        let wt = work.join("wt");
        std::fs::create_dir_all(wt.join("pkg")).unwrap();
        std::fs::write(wt.join(".git"), "gitdir: /elsewhere").unwrap();
        set(&[&work]);
        assert!(!folder_trusted(&wt.join("pkg"), &home));
        set(&[&wt]);
        assert!(folder_trusted(&wt.join("pkg"), &home));
    }

    #[cfg(unix)]
    #[test]
    fn the_transcript_path_needs_a_uuid_and_a_regular_file_inside_projects() {
        let d = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(d.path()).unwrap();
        let cwd = "/tmp/x";
        let dir = home.join(".claude/projects/-tmp-x");
        std::fs::create_dir_all(&dir).unwrap();
        let id = "11111111-2222-3333-4444-555555555555";
        std::fs::write(dir.join(format!("{id}.jsonl")), "{}").unwrap();
        assert_eq!(
            transcript_path(&home, cwd, id),
            Some(dir.join(format!("{id}.jsonl")))
        );
        // not a canonical UUID: an absolute path, traversal, a short id, upper case
        let outside = home.join("secret.jsonl");
        std::fs::write(&outside, "{}").unwrap();
        for bad in [
            outside.with_extension("").to_string_lossy().to_string(),
            "../../../secret".to_string(),
            "x".to_string(),
            "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE".to_string(),
            format!("{id}/../{id}"),
        ] {
            assert_eq!(transcript_path(&home, cwd, &bad), None, "{bad}");
        }
        // a symlink named like a transcript, pointing outside
        let id2 = "22222222-2222-3333-4444-555555555555";
        std::os::unix::fs::symlink(&outside, dir.join(format!("{id2}.jsonl"))).unwrap();
        assert_eq!(transcript_path(&home, cwd, id2), None);
        // a projects folder that is itself a link to somewhere else
        let other = home.join("elsewhere");
        std::fs::create_dir_all(other.join("-tmp-y")).unwrap();
        let id3 = "33333333-2222-3333-4444-555555555555";
        std::fs::write(other.join("-tmp-y").join(format!("{id3}.jsonl")), "{}").unwrap();
        std::os::unix::fs::symlink(other.join("-tmp-y"), home.join(".claude/projects/-tmp-y"))
            .unwrap();
        assert_eq!(transcript_path(&home, "/tmp/y", id3), None);
    }

    #[test]
    fn partial_usage_rows_and_the_result_aggregate_do_not_make_current_usage() {
        use muster_core::event::{Body, Event, UsageSource};
        let (meta, mut s) = state_with_usage();
        let ev = |b| Event {
            session: "muster-1".into(),
            t: 1,
            seq: 0,
            body: b,
        };
        let usage = |i, o, cr, cw| Body::Usage {
            input: i,
            output: o,
            thought: None,
            cache_read: cr,
            cache_write: cw,
            cache_write_1h: None,
            context_used: None,
            context_input: None,
            context_cache_read: None,
            context_cache_write: None,
            context_cache_write_1h: None,
            context_size: None,
            cost_usd: None,
            source: UsageSource::Stream,
        };
        for b in [
            // an output-only delta after the complete per-call usage
            usage(None, Some(77), None, None),
            // the turn's aggregate (the last usage before turn_end), larger than any one call
            usage(Some(900), Some(900), Some(9000), Some(900)),
            Body::TurnEnd {
                stop_reason: "end_turn".into(),
                duration_ms: 1,
            },
        ] {
            let row = s.apply(&ev(b));
            s.push_log(row);
        }
        let v = build_input(&meta, &s, FsPath::new("/nonexistent-home"));
        let cw = &v["context_window"];
        assert_eq!(cw["current_usage"]["input_tokens"], 100);
        assert_eq!(cw["current_usage"]["output_tokens"], 50);
        assert_eq!(cw["current_usage"]["cache_read_input_tokens"], 1000);
        assert_eq!(cw["current_usage"]["cache_creation_input_tokens"], 200);
        assert_eq!(cw["total_input_tokens"], 1300);
        assert_eq!(cw["total_output_tokens"], 50);
    }

    #[test]
    fn trust_follows_claude_codes_rule() {
        let d = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(d.path()).unwrap().join("home");
        let proj = home.join("work").join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        // `work` is a repository, so a trusted folder above `proj` counts (up to this root)
        std::fs::create_dir_all(home.join("work").join(".git")).unwrap();
        let file = home.join(".claude.json");
        let set = |v: Value| std::fs::write(&file, v.to_string()).unwrap();
        let key = |p: &FsPath| cc_key(p);
        // missing file
        assert!(!folder_trusted(&proj, &home));
        // malformed, a directory, wrong shapes
        std::fs::write(&file, "{ nope").unwrap();
        assert!(!folder_trusted(&proj, &home));
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        assert!(!folder_trusted(&proj, &home));
        std::fs::remove_dir(&file).unwrap();
        for v in [
            json!([]),
            json!({"projects": []}),
            json!({"projects": {key(&proj): {"hasTrustDialogAccepted": false}}}),
            json!({"projects": {key(&proj): {"hasTrustDialogAccepted": "true"}}}),
            json!({"projects": {key(&proj): {"hasTrustDialogAccepted": 1}}}),
            json!({"projects": {key(&proj): {}}}),
            json!({"projects": {"/elsewhere": {"hasTrustDialogAccepted": true}}}),
        ] {
            set(v.clone());
            assert!(!folder_trusted(&proj, &home), "{v}");
        }
        // exact entry; a parent; not a sibling, not a child's entry
        set(json!({"projects": {key(&proj): {"hasTrustDialogAccepted": true}}}));
        assert!(folder_trusted(&proj, &home));
        set(json!({"projects": {key(&home.join("work")): {"hasTrustDialogAccepted": true}}}));
        assert!(folder_trusted(&proj, &home));
        assert!(!folder_trusted(&home.join("other"), &home) || home.join("other").exists());
        set(json!({"projects": {key(&proj.join("sub")): {"hasTrustDialogAccepted": true}}}));
        assert!(!folder_trusted(&proj, &home));
        // the home folder's own entry never counts
        set(json!({"projects": {key(&home): {"hasTrustDialogAccepted": true}}}));
        assert!(!folder_trusted(&proj, &home));
        // a folder that does not exist cannot be trusted
        set(json!({"projects": {key(&home.join("gone")): {"hasTrustDialogAccepted": true}}}));
        assert!(!folder_trusted(&home.join("gone"), &home));
    }

    #[cfg(unix)]
    fn alive(pid: i32) -> bool {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_timeout_kills_the_whole_process_group() {
        let d = tempfile::tempdir().unwrap();
        let pidfile = d.path().join("child.pid");
        // a background grandchild that outlives the shell unless the group is killed
        let cmd = format!("sleep 60 & echo $! > '{}'; wait", pidfile.display());
        let t0 = Instant::now();
        let r = run_command(&cmd, d.path(), "{}", 80, Duration::from_millis(600)).await;
        assert!(r.unwrap_err().contains("timed out"));
        assert!(t0.elapsed() < Duration::from_secs(3));
        let pid: i32 = std::fs::read_to_string(&pidfile)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // the kill is delivered before run_command returns; the reaper needs a moment
        let mut gone = false;
        for _ in 0..50 {
            if !alive(pid) {
                gone = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(gone, "the grandchild {pid} survived the timeout");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdout_is_capped_and_the_flood_is_stopped() {
        let d = tempfile::tempdir().unwrap();
        let t0 = Instant::now();
        let out = run_command(
            "yes aaaaaaaaaaaaaaaaaaaa",
            d.path(),
            "{}",
            80,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(out.len(), OUT_CAP);
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "yes was not stopped at the cap"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stdin_cols_and_exit_status() {
        let d = tempfile::tempdir().unwrap();
        let out = run_command(
            "cat; echo cols=$COLUMNS",
            d.path(),
            r#"{"a":1}"#,
            99,
            Duration::from_secs(3),
        )
        .await
        .unwrap();
        assert_eq!(String::from_utf8_lossy(&out), "{\"a\":1}\ncols=99\n");
        let e = run_command(
            "echo hi; exit 3",
            d.path(),
            "{}",
            80,
            Duration::from_secs(3),
        )
        .await;
        assert_eq!(e.unwrap_err(), "exited with status 3");
        let e = run_command(
            "true",
            &d.path().join("missing"),
            "{}",
            80,
            Duration::from_secs(3),
        )
        .await;
        assert!(e.unwrap_err().starts_with("cannot start"));
    }

    fn state_with_usage() -> (Meta, LState) {
        use muster_core::event::{Body, Event, UsageSource};
        let meta = Meta {
            id: "muster-1".into(),
            agent: "claude".into(),
            build: "stock".into(),
            cwd: "/tmp/x".into(),
            permission: "ask".into(),
            started_at: String::new(),
            native_steer: false,
            opened: Instant::now(),
            launch: None,
            auth: muster_core::accounts::AuthSource::own("claude"),
            compaction: None,
        };
        let mut s = LState::default();
        let ev = |b| Event {
            session: "muster-1".into(),
            t: 1,
            seq: 0,
            body: b,
        };
        for b in [
            Body::SessionStarted {
                agent: "claude".into(),
                build: "stock".into(),
                route: None,
                model_reported: Some("claude-opus-5-5".into()),
                agent_session_id: Some("claude-sid".into()),
                capabilities: Value::Null,
            },
            Body::Usage {
                input: Some(100),
                output: Some(50),
                thought: None,
                cache_read: Some(1000),
                cache_write: Some(200),
                cache_write_1h: None,
                context_used: Some(1300),
                context_input: None,
                context_cache_read: Some(1000),
                context_cache_write: None,
                context_cache_write_1h: None,
                context_size: Some(10_000),
                cost_usd: Some(0.5),
                source: UsageSource::Stream,
            },
        ] {
            let row = s.apply(&ev(b));
            s.push_log(row);
        }
        (meta, s)
    }

    #[test]
    fn input_carries_the_session_not_the_request() {
        let (meta, s) = state_with_usage();
        let v = build_input(&meta, &s, FsPath::new("/nonexistent-home"));
        assert_eq!(v["session_id"], "claude-sid");
        assert_eq!(
            v["model"],
            json!({"id": "claude-opus-5-5", "display_name": "Opus 5.5"})
        );
        assert_eq!(v["workspace"]["current_dir"], "/tmp/x");
        assert_eq!(v["context_window"]["context_window_size"], 10_000);
        assert_eq!(v["context_window"]["total_input_tokens"], 1300);
        assert_eq!(v["context_window"]["used_percentage"], 13);
        assert_eq!(v["context_window"]["remaining_percentage"], 87);
        assert_eq!(
            v["context_window"]["current_usage"]["cache_read_input_tokens"],
            1000
        );
        assert_eq!(
            v["context_window"]["current_usage"]["cache_creation_input_tokens"],
            200
        );
        assert_eq!(v["exceeds_200k_tokens"], false);
        assert_eq!(v["cost"]["total_cost_usd"], 0.5);
        assert!(v.get("hook_event_name").is_none());
        assert!(v.get("transcript_path").is_none());
        // before any usage: nulls, as Claude Code sends
        let (meta, _) = state_with_usage();
        let v = build_input(&meta, &LState::default(), FsPath::new("/nonexistent-home"));
        assert_eq!(v["session_id"], "muster-1");
        assert!(v["context_window"]["used_percentage"].is_null());
        assert!(v["context_window"]["current_usage"].is_null());
    }
}
