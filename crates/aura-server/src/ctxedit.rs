//! Context edits with versions (`docs/design/context-edit/DESIGN.md`): open any layer of a
//! session's context, change it between turns, keep every change as a version, bring any version
//! back.
//!
//! - `GET  /sessions/{id}/context/edit`: what this agent can change, the versions, the settings in
//!   force and (Claude) the folder's `disabledMcpServers` now.
//! - `GET  /sessions/{id}/context/item?kind=&name=`: one layer for its drawer.
//! - `POST /sessions/{id}/context/preview`: what a pending change does, from the agent's own
//!   latest breakdown (no turn, nothing switched).
//! - `POST /sessions/{id}/context/apply` and `/context/restore {n}`: a new version.
//!
//! Claude (phase 1): MCP servers go off and on live through Claude's own `mcp_toggle` (Claude
//! persists them as `projects[<folder>].disabledMcpServers` in its config; aura never writes that
//! file and reads only that key). Skills and the system prompt need the agent restarted on the
//! same conversation (`--resume <agent session id>`) with the version's flags; the aura session
//! goes on. Every other agent shows the same layers, and "not changeable for <Agent> yet".

use crate::live::{lock, Live, OPEN};
use crate::util::{bad, conflict, not_found, now_rfc3339, ApiResult};
use crate::AppState;
use aura_core::ctxversion::{self as cv, Changes, ContextVersion, FolderKey, Pending};
use aura_core::event::Body;
use aura_drivers::session::Session;
use aura_drivers::Command;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type St = State<Arc<AppState>>;

const CLAUDE: &str = "claude";
/// How long an edit waits for the agent's fresh breakdown.
const SNAPSHOT_WAIT: Duration = Duration::from_secs(15);
/// The largest file a drawer reads (a memory file, a skill's frontmatter).
const MAX_READ: u64 = 256 * 1024;

fn display(st: &AppState, agent: &str) -> String {
    st.reg
        .get(agent)
        .map(|m| m.display.clone())
        .unwrap_or_else(|| agent.to_string())
}

/// What an agent's context edits can do, per layer: `{ok, how}` or `{ok: false, why}`.
pub(crate) fn caps(st: &AppState, agent: &str) -> Value {
    if agent == CLAUDE {
        return json!({
            "mcp": {"ok": true, "how": "live, through Claude's mcp_toggle (no restart)"},
            "prompt": {"ok": true, "how": "restart on the same conversation with --append-system-prompt-file / --system-prompt-file"},
            "skills": {"ok": true, "per_item": false, "how": "restart with --disable-slash-commands (every skill and command; one at a time is not proven)"},
            "agents": {"ok": false, "why": "picking custom agents is not proven for Claude Code yet"},
            "memory": {"ok": false, "why": "switching memory files off is not proven for Claude Code yet"},
        });
    }
    let why = format!("not changeable for {} yet", display(st, agent));
    json!({
        "mcp": {"ok": false, "why": why}, "prompt": {"ok": false, "why": why},
        "skills": {"ok": false, "why": why}, "agents": {"ok": false, "why": why},
        "memory": {"ok": false, "why": why},
    })
}

fn config_file(st: &AppState) -> PathBuf {
    st.claude_home.join(".claude.json")
}

fn folder_of(cwd: &str) -> String {
    crate::statusline::claude_config_key(cwd, cfg!(windows))
}

/// Read the one scoped key (blocking).
pub(crate) fn read_key(st: &AppState, cwd: &str) -> Result<FolderKey, String> {
    cv::read_folder_key(&config_file(st), &folder_of(cwd))
}

/// The versions, with v1 (how the session started) made up when none was written yet.
fn versions_or_start(st: &AppState, lv: &Live) -> Vec<ContextVersion> {
    let v = cv::load(&st.home, &lv.meta.id);
    if !v.is_empty() {
        return v;
    }
    vec![start_version(lv)]
}

fn start_version(lv: &Live) -> ContextVersion {
    ContextVersion {
        n: 1,
        at_turn: 0,
        created_at: lv.meta.started_at.clone(),
        reason: "start".into(),
        restored_from: None,
        changes: Changes::default(),
        applied_via: "start".into(),
        claude_folder_key: lock(&lv.start_key).clone(),
        total_before: None,
        total_after: None,
    }
}

fn version_json(v: &ContextVersion) -> Value {
    let mut j = serde_json::to_value(v).unwrap_or(Value::Null);
    j["summary"] = json!(v.changes.summary());
    // the prompt file's name stays on disk; the page needs only its size
    if let Some(p) = j.pointer_mut("/changes/system_prompt") {
        if let Some(o) = p.as_object_mut() {
            o.remove("file");
        }
    }
    j
}

fn get_live(st: &AppState, id: &str) -> Result<Arc<Live>, Response> {
    st.live(id).ok_or_else(|| not_found("no such live session"))
}

pub async fn edit_state(State(st): St, Path(id): Path<String>) -> ApiResult {
    let Some(lv) = st.live(&id) else {
        // a recorded session: its versions, read-only
        let home = st.home.clone();
        let id2 = id.clone();
        let vs = crate::api::blocking(move || cv::load(&home, &id2)).await?;
        return Ok(Json(json!({
            "session": id, "live": false, "versions": vs.iter().map(version_json).collect::<Vec<_>>(),
            "caps": Value::Null,
        })));
    };
    let (st2, lv2) = (st.clone(), lv.clone());
    let doc = crate::api::blocking(move || {
        let vs = versions_or_start(&st2, &lv2);
        let key = (lv2.meta.agent == CLAUDE).then(|| read_key(&st2, &lv2.meta.cwd));
        (vs, key)
    })
    .await?;
    let (vs, key) = doc;
    let s = lock(&lv.state);
    let live = s.opened == OPEN && !s.closed && !s.exited;
    Ok(Json(json!({
        "session": id,
        "agent": lv.meta.agent,
        "display": display(&st, &lv.meta.agent),
        "live": live,
        "between_turns": live && !s.active && s.queued == 0,
        "caps": caps(&st, &lv.meta.agent),
        "current": vs.last().map(|v| v.n),
        "versions": vs.iter().map(version_json).collect::<Vec<_>>(),
        "folder_key": match key {
            Some(Ok(k)) => json!(k),
            Some(Err(e)) => json!({"error": e}),
            None => Value::Null,
        },
    })))
}

/// The breakdown's MCP servers: `(name, status)`.
fn servers_of(latest: &Value) -> Vec<(String, String)> {
    latest["mcp"]["servers"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|s| {
                    (
                        s["name"].as_str().unwrap_or("").to_string(),
                        s["status"].as_str().unwrap_or("").to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Tokens a server's tools hold in context now (loaded) and on demand (deferred), and its
/// instructions, from the agent's itemised list.
fn server_tokens(details: Option<&Value>, name: &str) -> (u64, u64, u64, u64) {
    let key = aura_drivers::claude_context::mcp_key(name);
    let (mut loaded, mut deferred, mut tools) = (0, 0, 0);
    let mut instr = 0;
    if let Some(d) = details {
        for t in d["mcp_tools"].as_array().into_iter().flatten() {
            if t["server"]
                .as_str()
                .map(aura_drivers::claude_context::mcp_key)
                == Some(key.clone())
            {
                tools += 1;
                let n = t["tokens"].as_u64().unwrap_or(0);
                if t["loaded"] == true {
                    loaded += n;
                } else {
                    deferred += n;
                }
            }
        }
        for i in d["mcp_instructions"].as_array().into_iter().flatten() {
            if i["name"]
                .as_str()
                .map(aura_drivers::claude_context::mcp_key)
                == Some(key.clone())
            {
                instr += i["tokens"].as_u64().unwrap_or(0);
            }
        }
    }
    (tools, loaded, deferred, instr)
}

pub async fn preview(State(st): St, Path(id): Path<String>, Json(p): Json<Pending>) -> ApiResult {
    let lv = get_live(&st, &id)?;
    p.check().map_err(bad)?;
    if lv.meta.agent != CLAUDE {
        return Err(conflict(format!(
            "not changeable for {} yet",
            display(&st, &lv.meta.agent)
        )));
    }
    let (latest, details) = {
        let s = lock(&lv.state);
        (s.ctx.latest().cloned(), s.ctx.details.clone())
    };
    let latest = latest.unwrap_or(Value::Null);
    let total = latest["total"].as_u64();
    let known: Vec<(String, String)> = servers_of(&latest);
    let mut rows = Vec::new();
    let mut drop_now = 0u64;
    for (name, on) in p
        .mcp_off
        .iter()
        .map(|n| (n, false))
        .chain(p.mcp_on.iter().map(|n| (n, true)))
    {
        let status = known
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, s)| s.clone());
        let (tools, loaded, deferred, instr) = server_tokens(details.as_ref(), name);
        if !on {
            drop_now += loaded + instr;
        }
        rows.push(json!({
            "name": name, "to": if on { "on" } else { "off" }, "status": status,
            "tools": tools, "tokens_loaded": loaded, "tokens_deferred": deferred,
            "tokens_instructions": instr,
            // a server switched on has no tools in the breakdown until it connects
            "known": !on,
        }));
    }
    let mut after_next_turn = Vec::new();
    if p.append_prompt.is_some() || p.replace_prompt.is_some() || p.clear_prompt {
        after_next_turn.push("system prompt");
    }
    if p.skills_off.is_some() {
        after_next_turn.push("skills and commands");
    }
    let tools_or_prompt =
        !p.mcp_off.is_empty() || !p.mcp_on.is_empty() || !after_next_turn.is_empty();
    let current = {
        let (st2, lv2) = (st.clone(), lv.clone());
        crate::api::blocking(move || versions_or_start(&st2, &lv2))
            .await?
            .last()
            .map(|v| v.changes.clone())
            .unwrap_or_default()
    };
    let restart = p.skills_off.is_some_and(|x| x != current.skills_off)
        || p.append_prompt.is_some()
        || p.replace_prompt.is_some()
        || (p.clear_prompt && current.system_prompt.is_some());
    Ok(Json(json!({
        "source": latest["source"],
        "total_now": total,
        "total_after": total.map(|t| t.saturating_sub(drop_now)),
        "mcp": rows,
        "after_next_turn": after_next_turn,
        "restart": restart,
        "cache_warning": tools_or_prompt.then(|| json!({"tokens": total})),
    })))
}

#[derive(Deserialize)]
pub struct RestoreBody {
    n: u32,
}

pub async fn apply(State(st): St, Path(id): Path<String>, Json(p): Json<Pending>) -> ApiResult {
    let lv = get_live(&st, &id)?;
    p.check().map_err(bad)?;
    run_edit(&st, &lv, Edit::Apply(p)).await
}

pub async fn restore(
    State(st): St,
    Path(id): Path<String>,
    Json(b): Json<RestoreBody>,
) -> ApiResult {
    let lv = get_live(&st, &id)?;
    run_edit(&st, &lv, Edit::Restore(b.n)).await
}

enum Edit {
    Apply(Pending),
    Restore(u32),
}

/// Ask the agent for its breakdown now and wait for it (no turn).
async fn fresh_snapshot(lv: &Live, sess: &mut Session) -> Option<Value> {
    let before = lock(&lv.state).ctx.snapshots;
    sess.send(Command::ContextUsage).await.ok()?;
    let until = tokio::time::Instant::now() + SNAPSHOT_WAIT;
    while tokio::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let s = lock(&lv.state);
        if s.ctx.snapshots > before {
            return s.ctx.latest().cloned();
        }
    }
    None
}

async fn toggle(sess: &mut Session, name: &str, enabled: bool) -> Result<(), String> {
    sess.control(json!({"subtype": "mcp_toggle", "serverName": name, "enabled": enabled}))
        .await
        .map(|_| ())
        .map_err(|e| format!("{name}: {e:#}"))
}

async fn run_edit(st: &Arc<AppState>, lv: &Arc<Live>, edit: Edit) -> ApiResult {
    lv.wait_open().await.map_err(conflict)?;
    if lv.meta.agent != CLAUDE {
        return Err(conflict(format!(
            "not changeable for {} yet",
            display(st, &lv.meta.agent)
        )));
    }
    // the session lock is held for the whole edit: no prompt can start meanwhile
    let mut g = lv.session.lock().await;
    let Some(sess) = g.as_mut() else {
        return Err(conflict("the session is closed"));
    };
    let turns = {
        let s = lock(&lv.state);
        if s.closed || s.exited {
            return Err(conflict("the session is not live"));
        }
        if s.active || s.queued > 0 {
            return Err(conflict("a turn is running; changes apply between turns"));
        }
        s.turns.len() as u32
    };
    let (st2, lv2) = (st.clone(), lv.clone());
    let (versions, key_now) = crate::api::blocking(move || {
        (versions_or_start(&st2, &lv2), read_key(&st2, &lv2.meta.cwd))
    })
    .await?;
    let key_now = key_now.map_err(conflict)?;
    let cur = versions
        .last()
        .cloned()
        .unwrap_or_else(|| start_version(lv));
    let n = cur.n + 1;
    let latest = lock(&lv.state).ctx.latest().cloned().unwrap_or(Value::Null);
    let servers = servers_of(&latest);
    let disabled_now = key_now.disabled();

    // what the new version runs with, and which servers to switch
    let (changes, off, on, reason, restored_from) = match edit {
        Edit::Apply(p) => {
            for name in &p.mcp_off {
                match servers.iter().find(|(k, _)| k == name) {
                    None => {
                        return Err(bad(format!("{name} is not an MCP server of this session")))
                    }
                    Some((_, s)) if s == "disabled" => {
                        return Err(bad(format!("{name} is already off")))
                    }
                    _ => {}
                }
            }
            for name in &p.mcp_on {
                let known = servers.iter().any(|(k, s)| k == name && s == "disabled")
                    || disabled_now.contains(name);
                if !known {
                    return Err(bad(format!("{name} is not an MCP server that is off")));
                }
            }
            let mut c = cur.changes.clone();
            c.mcp_off = p.mcp_after(&c.mcp_off);
            if let Some(x) = p.skills_off {
                c.skills_off = x;
            }
            if p.clear_prompt {
                c.system_prompt = None;
            }
            let text = p
                .append_prompt
                .as_ref()
                .map(|t| ("append", t.clone()))
                .or_else(|| p.replace_prompt.as_ref().map(|t| ("replace", t.clone())));
            if let Some((mode, t)) = text {
                let (home, sid) = (st.home.clone(), lv.meta.id.clone());
                let edit = crate::api::blocking(move || cv::store_prompt(&home, &sid, n, mode, &t))
                    .await?
                    .map_err(bad)?;
                c.system_prompt = Some(edit);
            }
            (c, p.mcp_off.clone(), p.mcp_on.clone(), "apply", None)
        }
        Edit::Restore(k) => {
            let Some(target) = versions.iter().find(|v| v.n == k).cloned() else {
                return Err(not_found(format!("no version {k}")));
            };
            // the folder's switched-off servers go back to vN's value
            let want = target
                .claude_folder_key
                .as_ref()
                .map(FolderKey::disabled)
                .unwrap_or_default();
            let off: Vec<String> = want
                .iter()
                .filter(|s| !disabled_now.contains(s))
                .cloned()
                .collect();
            let on: Vec<String> = disabled_now
                .iter()
                .filter(|s| !want.contains(s))
                .cloned()
                .collect();
            (target.changes.clone(), off, on, "restore", Some(k))
        }
    };
    let restart = changes.flags_differ(&cur.changes);
    if off.is_empty() && on.is_empty() && !restart {
        return Err(bad(
            "nothing changes: the session already runs with these settings",
        ));
    }
    let flags = {
        let (home, sid, c) = (st.home.clone(), lv.meta.id.clone(), changes.clone());
        crate::api::blocking(move || cv::claude_flags(&home, &sid, &c))
            .await?
            .map_err(conflict)?
    };

    // v1 is written before the first change, so the history starts with how the session began
    if cv::load(&st.home, &lv.meta.id).is_empty() {
        let (home, sid, v1) = (st.home.clone(), lv.meta.id.clone(), start_version(lv));
        crate::api::blocking(move || cv::append(&home, &sid, &v1))
            .await?
            .map_err(|e| conflict(format!("the versions file: {e}")))?;
    }

    let before = fresh_snapshot(lv, sess).await;
    let total_before = before
        .as_ref()
        .or(Some(&latest))
        .and_then(|v| v["total"].as_u64());

    // MCP, live: each server through Claude's own mcp_toggle; a failure switches back the ones
    // already switched, so the folder's key is what it was
    let mut done: Vec<(String, bool)> = Vec::new();
    for (name, enabled) in off
        .iter()
        .map(|n| (n, false))
        .chain(on.iter().map(|n| (n, true)))
    {
        if let Err(e) = toggle(sess, name, enabled).await {
            for (d, en) in done.iter().rev() {
                let _ = toggle(sess, d, !en).await;
            }
            return Err(conflict(format!("Claude refused the MCP switch: {e}")));
        }
        done.push((name.clone(), enabled));
    }
    let mut via = if done.is_empty() { "" } else { "live" }.to_string();
    if restart {
        sess.restart(flags)
            .await
            .map_err(|e| conflict(format!("the agent could not be restarted: {e:#}")))?;
        via = if via.is_empty() {
            "resume".into()
        } else {
            "live+resume".into()
        };
    }
    let after = fresh_snapshot(lv, sess).await;
    let (st3, cwd) = (st.clone(), lv.meta.cwd.clone());
    let key_after = crate::api::blocking(move || read_key(&st3, &cwd))
        .await?
        .ok();
    let v = ContextVersion {
        n,
        at_turn: turns,
        created_at: now_rfc3339(),
        reason: reason.into(),
        restored_from,
        changes,
        applied_via: via.clone(),
        claude_folder_key: key_after,
        total_before,
        total_after: after.as_ref().and_then(|v| v["total"].as_u64()),
    };
    {
        let (home, sid, v2) = (st.home.clone(), lv.meta.id.clone(), v.clone());
        crate::api::blocking(move || cv::append(&home, &sid, &v2))
            .await?
            .map_err(|e| conflict(format!("the versions file: {e}")))?;
    }
    sess.stream()
        .aura_event(
            &lv.meta.id,
            Body::ContextVersion {
                n,
                reason: reason.into(),
                restored_from,
                summary: v.changes.summary(),
                applied_via: via,
                total_before: v.total_before,
                total_after: v.total_after,
            },
        )
        .await;
    st.publish_sessions();
    Ok(Json(json!({"ok": true, "version": version_json(&v)})))
}

#[derive(Deserialize)]
pub struct ItemQ {
    kind: String,
    #[serde(default)]
    name: String,
}

/// A file a drawer may read: a regular file (not a link), Markdown, small, inside the user's home
/// or the session's folder, and not a credential file.
fn readable(path: &FsPath, roots: &[PathBuf]) -> Option<PathBuf> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_READ {
        return None;
    }
    let real = std::fs::canonicalize(path).ok()?;
    let name = real.file_name()?.to_string_lossy().to_lowercase();
    if !name.ends_with(".md") {
        return None;
    }
    const DENY: [&str; 8] = [
        "credential",
        "secret",
        "token",
        "password",
        ".env",
        "auth",
        "key",
        "cookie",
    ];
    if DENY.iter().any(|d| name.contains(d)) {
        return None;
    }
    roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .any(|r| real.starts_with(r))
        .then_some(real)
}

fn untilde(p: &str, home: &FsPath) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home.join(rest),
        None => PathBuf::from(p),
    }
}

/// `description:` of a Markdown file's frontmatter.
fn description_of(text: &str) -> Option<String> {
    let body = text.strip_prefix("---")?;
    let end = body.find("\n---")?;
    for line in body[..end].lines() {
        if let Some(d) = line.trim().strip_prefix("description:") {
            let d = d.trim().trim_matches(['"', '\'']);
            return (!d.is_empty()).then(|| aura_core::sanitize::mask_trunc(d, 600));
        }
    }
    None
}

/// The system prompt Claude sent, as it recorded the request in its own transcript
/// (`api-request-shape` rows: `shape.system[{type, text}]`; seen in claude 2.1.326 transcripts).
fn recorded_system_prompt(
    claude_home: &FsPath,
    cwd: &str,
    agent_sid: &str,
) -> Option<(String, String)> {
    let p = crate::statusline::transcript_path(claude_home, cwd, agent_sid)?;
    let f = std::fs::File::open(&p).ok()?;
    let mut last: Option<String> = None;
    for line in std::io::BufRead::lines(std::io::BufReader::new(f)).map_while(Result::ok) {
        if !line.contains("\"api-request-shape\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if v["type"] != "api-request-shape" {
            continue;
        }
        let text: Vec<&str> = v["shape"]["system"]
            .as_array()
            .map(|a| a.iter().filter_map(|b| b["text"].as_str()).collect())
            .unwrap_or_default();
        if !text.is_empty() {
            last = Some(text.join("\n\n"));
        }
    }
    last.map(|t| {
        (
            aura_core::sanitize::mask_secrets(&t),
            "Claude's transcript (api-request-shape, the last request recorded)".to_string(),
        )
    })
}

pub async fn item(State(st): St, Path(id): Path<String>, Query(q): Query<ItemQ>) -> ApiResult {
    let lv = get_live(&st, &id)?;
    let (latest, details, agent_sid, tool_calls) = {
        let s = lock(&lv.state);
        let sid = s
            .log
            .iter()
            .rev()
            .find(|r| r["type"] == "session_started")
            .and_then(|r| r["agent_session_id"].as_str().map(str::to_string));
        let latest = s.ctx.latest().cloned().unwrap_or(Value::Null);
        let calls = latest["tool_calls"].clone();
        (latest, s.ctx.details.clone(), sid, calls)
    };
    let agent = lv.meta.agent.clone();
    let name = q.name.clone();
    let caps = caps(&st, &agent);
    let doc = match q.kind.as_str() {
        "mcp" => {
            let key = aura_drivers::claude_context::mcp_key(&name);
            let server = latest["mcp"]["servers"]
                .as_array()
                .and_then(|a| a.iter().find(|s| s["name"] == name.as_str()).cloned())
                .ok_or_else(|| not_found("no such MCP server in the breakdown"))?;
            let tools: Vec<Value> = details
                .as_ref()
                .and_then(|d| d["mcp_tools"].as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .filter(|t| {
                    t["server"]
                        .as_str()
                        .map(aura_drivers::claude_context::mcp_key)
                        == Some(key.clone())
                })
                .collect();
            let prefix = format!("mcp__{key}__");
            let calls: u64 = tool_calls
                .as_array()
                .into_iter()
                .flatten()
                .filter(|t| t["name"].as_str().is_some_and(|n| n.starts_with(&prefix)))
                .map(|t| t["calls"].as_u64().unwrap_or(0))
                .sum();
            let (_, _, _, instr) = server_tokens(details.as_ref(), &name);
            json!({"kind": "mcp", "name": name, "server": server, "tools": tools,
                   "tools_known": details.is_some(), "instructions_tokens": instr, "calls": calls,
                   "change": caps["mcp"]})
        }
        "skill" | "agent" => {
            let list = if q.kind == "skill" {
                "skills"
            } else {
                "agents"
            };
            let it = details
                .as_ref()
                .and_then(|d| d[list].as_array())
                .and_then(|a| a.iter().find(|x| x["name"] == name.as_str()).cloned())
                .ok_or_else(|| not_found("not in the agent's list"))?;
            let (home, cwd) = (aura_core::paths::home(), PathBuf::from(&lv.meta.cwd));
            let path = it["path"].as_str().unwrap_or("").to_string();
            let desc = crate::api::blocking(move || {
                let p = untilde(&path, &home);
                readable(&p, &[home.clone(), cwd])
                    .and_then(|r| std::fs::read_to_string(r).ok())
                    .and_then(|t| description_of(&t))
            })
            .await?;
            json!({"kind": q.kind, "item": it, "description": desc,
                   "change": if q.kind == "skill" { caps["skills"].clone() } else { caps["agents"].clone() }})
        }
        "memory" => {
            let f = latest["memory_files"]
                .as_array()
                .and_then(|a| a.iter().find(|x| x["path"] == name.as_str()).cloned())
                .ok_or_else(|| not_found("not a memory file the agent loads"))?;
            let (home, cwd) = (aura_core::paths::home(), PathBuf::from(&lv.meta.cwd));
            let path = name.clone();
            let content = crate::api::blocking(move || {
                let p = untilde(&path, &home);
                readable(&p, &[home.clone(), cwd])
                    .and_then(|r| std::fs::read_to_string(r).ok())
                    .map(|t| aura_core::sanitize::mask_secrets(&t))
            })
            .await?;
            json!({"kind": "memory", "file": f, "content": content,
                   "content_note": if content.is_none() { Some("aura reads only Markdown files under your home or the session's folder, up to 256 KB, never credential files") } else { None },
                   "change": caps["memory"]})
        }
        "skills" | "agents" => {
            let items: Vec<Value> = details
                .as_ref()
                .and_then(|d| d[q.kind.as_str()].as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .map(|x| json!({"name": x["name"], "source": x["source"], "tokens": x["tokens"]}))
                .collect();
            let count = if q.kind == "skills" {
                latest["skills"].clone()
            } else {
                latest["agents"].clone()
            };
            json!({"kind": q.kind, "items": items, "listed": details.is_some(), "count": count,
                   "change": if q.kind == "skills" { caps["skills"].clone() } else { caps["agents"].clone() }})
        }
        "commands" => json!({"kind": "commands", "count": latest["slash_commands"],
                             "note": "the agent reports only how many commands load and their tokens",
                             "change": caps["skills"]}),
        "system_prompt" => {
            let tokens = latest["categories"]
                .as_array()
                .and_then(|a| a.iter().find(|c| c["id"] == "system_prompt"))
                .map(|c| c["tokens"].clone());
            let rec = match (&agent_sid, agent.as_str()) {
                (Some(sid), CLAUDE) => {
                    let (ch, cwd, sid) = (st.claude_home.clone(), lv.meta.cwd.clone(), sid.clone());
                    crate::api::blocking(move || recorded_system_prompt(&ch, &cwd, &sid)).await?
                }
                _ => None,
            };
            let (text, from) = rec.map_or((None, None), |(t, f)| (Some(t), Some(f)));
            json!({"kind": "system_prompt", "tokens": tokens, "text": text, "from": from,
                   "missing": text.is_none().then(|| format!(
                       "aura cannot read {}'s system prompt yet{}", display(&st, &agent),
                       if agent == CLAUDE { " (Claude records it after the first request)" } else { "" })),
                   "change": caps["prompt"]})
        }
        _ => {
            return Err(bad(
                "kind is mcp, skill, agent, memory, commands or system_prompt",
            ))
        }
    };
    Ok(Json(doc))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drawer_reads_only_small_markdown_inside_its_roots() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("home");
        std::fs::create_dir_all(&root).unwrap();
        let ok = root.join("CLAUDE.md");
        std::fs::write(&ok, "---\ndescription: Does a thing\n---\nbody").unwrap();
        assert!(readable(&ok, std::slice::from_ref(&root)).is_some());
        assert_eq!(
            description_of(&std::fs::read_to_string(&ok).unwrap()).as_deref(),
            Some("Does a thing")
        );
        let creds = root.join("credentials.md");
        std::fs::write(&creds, "x").unwrap();
        assert!(readable(&creds, std::slice::from_ref(&root)).is_none());
        let json = root.join("auth.json");
        std::fs::write(&json, "{}").unwrap();
        assert!(readable(&json, std::slice::from_ref(&root)).is_none());
        let outside = d.path().join("other.md");
        std::fs::write(&outside, "x").unwrap();
        assert!(readable(&outside, std::slice::from_ref(&root)).is_none());
        #[cfg(unix)]
        {
            let link = root.join("link.md");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(
                readable(&link, std::slice::from_ref(&root)).is_none(),
                "no links"
            );
        }
        let big = root.join("big.md");
        std::fs::write(&big, vec![b'a'; (MAX_READ + 1) as usize]).unwrap();
        assert!(readable(&big, &[root]).is_none());
    }

    #[test]
    fn server_tokens_join_on_claude_s_normalised_name() {
        let d = json!({"mcp_tools": [
            {"server": "claude_ai_Gmail", "name": "mcp__claude_ai_Gmail__a", "tokens": 10, "loaded": true},
            {"server": "claude_ai_Gmail", "name": "mcp__claude_ai_Gmail__b", "tokens": 5, "loaded": false},
            {"server": "openalex", "name": "mcp__openalex__x", "tokens": 7, "loaded": false}],
            "mcp_instructions": [{"name": "claude.ai Gmail", "tokens": 3}]});
        assert_eq!(server_tokens(Some(&d), "claude.ai Gmail"), (2, 10, 5, 3));
        assert_eq!(server_tokens(Some(&d), "openalex"), (1, 0, 7, 0));
        assert_eq!(server_tokens(None, "openalex"), (0, 0, 0, 0));
    }
}
