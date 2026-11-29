//! Context edits with versions (`docs/design/context-edit/DESIGN.md`): open any layer of a
//! session's context, change it between turns, keep every change as a version, bring any version
//! back.
//!
//! - `GET  /sessions/{id}/context/edit`: what this agent can change, the versions, the settings in
//!   force, the folder's `disabledMcpServers` now (Claude) and whether edits are stopped.
//! - `GET  /sessions/{id}/context/item?kind=&name=`: one layer for its drawer.
//! - `POST /sessions/{id}/context/preview`: what a pending change does, from the agent's own
//!   latest breakdown (no turn, nothing switched).
//! - `POST /sessions/{id}/context/apply` and `/context/restore {n}`: a new version.
//! - `POST /sessions/{id}/context/reconcile`: after an edit whose outcome is not known, record
//!   what is really active and allow edits again.
//!
//! Claude (phase 1): MCP servers go off and on live through Claude's own `mcp_toggle` (Claude
//! persists them as `projects[<folder>].disabledMcpServers` in the config file its child uses;
//! muster never writes that file and reads only that key). Skills and the system prompt need the
//! agent restarted on the same conversation (`--resume <agent session id>`) with the version's
//! flags; the muster session goes on. Every other agent shows the same layers, and "not changeable
//! for <Agent> yet".
//!
//! An edit is a transaction: everything that can be checked is checked before anything changes
//! (the versions limit, the config read, the prompt file, the flags); the operation is written to
//! `context-op.json` (0600) before the first change; a restart counts only when the resumed agent
//! answers with the conversation's history; the result must be what was asked for. Any failure
//! after a change takes every change back (the switches in reverse, the previous flags); when
//! even that cannot be confirmed (an unanswered switch, an agent that lost the conversation),
//! edits stop until `reconcile` has recorded what is really active. The version in force is
//! always what runs.

use crate::live::{lock, Confirming, EditGate, Live, OPEN};
use crate::util::{bad, conflict, not_found, now_rfc3339, ApiResult};
use crate::AppState;
use axum::extract::{Path, Query, State};
use axum::response::Response;
use axum::Json;
use muster_core::ctxversion::{self as cv, Changes, ContextVersion, FolderKey, Pending};
use muster_core::event::Body;
use muster_drivers::session::Session;
use muster_drivers::Command;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type St = State<Arc<AppState>>;

const CLAUDE: &str = "claude";
/// How long an edit waits for the agent's fresh breakdown.
const SNAPSHOT_WAIT: Duration = Duration::from_secs(15);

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

fn folder_of(cwd: &str) -> String {
    crate::statusline::claude_config_key(cwd, cfg!(windows))
}

/// Read the one scoped key from the config file the session's child uses (blocking).
pub(crate) fn read_key(lv: &Live) -> Result<FolderKey, String> {
    let cfg = lv
        .claude_config
        .get()
        .ok_or("the session's config file is not known")?;
    cv::read_folder_key(cfg, &folder_of(&lv.meta.cwd))
}

/// The versions, with v1 (how the session started) made up when none was written yet.
fn versions_or_start(st: &AppState, lv: &Live) -> Vec<ContextVersion> {
    let v = cv::load(&st.home, &lv.meta.id);
    if !v.is_empty() {
        return v;
    }
    vec![start_version(lv)]
}

/// v1: how the session started; its key as observed when the session opened, or unknown.
fn start_version(lv: &Live) -> ContextVersion {
    let (key, key_error) = match lock(&lv.start_key).clone() {
        Some(Ok(k)) => (Some(k), None),
        Some(Err(e)) => (None, Some(e)),
        None => (None, Some("not read when the session started".into())),
    };
    ContextVersion {
        n: 1,
        at_turn: 0,
        created_at: lv.meta.started_at.clone(),
        reason: "start".into(),
        restored_from: None,
        changes: Changes::default(),
        applied_via: "start".into(),
        claude_folder_key: key,
        key_error,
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
            "caps": Value::Null, "blocked": Value::Null,
        })));
    };
    let (st2, lv2) = (st.clone(), lv.clone());
    let (vs, key) = crate::api::blocking(move || {
        let vs = versions_or_start(&st2, &lv2);
        let key = (lv2.meta.agent == CLAUDE).then(|| read_key(&lv2));
        (vs, key)
    })
    .await?;
    let (gate, blocked, confirming) = match gate_now(&st, &lv) {
        GateNow::Ready => ("ready", None, None),
        GateNow::Applying => ("applying", None, None),
        GateNow::Confirming(n) => ("confirming", None, Some(n)),
        GateNow::Stopped(w) => ("stopped", Some(w), None),
    };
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
        "gate": gate,
        "blocked": blocked,
        "confirming": confirming,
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
    let key = muster_drivers::claude_context::mcp_key(name);
    let (mut loaded, mut deferred, mut tools) = (0, 0, 0);
    let mut instr = 0;
    if let Some(d) = details {
        for t in d["mcp_tools"].as_array().into_iter().flatten() {
            if t["server"]
                .as_str()
                .map(muster_drivers::claude_context::mcp_key)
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
                .map(muster_drivers::claude_context::mcp_key)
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
        let (tools, loaded, deferred, instr) = server_tokens(details.as_deref(), name);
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
    // a total only when every part of the change has a known cost: a server switched on, a
    // prompt or skills change all cost what nobody knows before the agent runs with them
    let total_after = (p.mcp_on.is_empty() && after_next_turn.is_empty())
        .then(|| total.map(|t| t.saturating_sub(drop_now)))
        .flatten();
    Ok(Json(json!({
        "source": latest["source"],
        "total_now": total,
        "total_after": total_after,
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

/// Requests asked by id (`Command::ContextRequest`), numbered for the whole server.
static REQUESTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Ask the session's CURRENT agent process for its breakdown, by id, and wait for the answer to
/// THAT request: an answer the agent gave to anything else, or a breakdown a retired process still
/// had on its way (its relay drops everything once it is retired), is never taken for it.
async fn fresh_snapshot(lv: &Live, sess: &mut Session) -> Option<Value> {
    let id = format!(
        "muster-edit-{}",
        REQUESTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    );
    sess.send(Command::ContextRequest { id: id.clone() })
        .await
        .ok()?;
    let until = tokio::time::Instant::now() + SNAPSHOT_WAIT;
    while tokio::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if let Some(v) = lock(&lv.state).ctx.answer(&id) {
            return Some(v.clone());
        }
    }
    None
}

fn category(v: &Value, id: &str) -> Option<u64> {
    v["categories"]
        .as_array()?
        .iter()
        .find(|c| c["id"] == id)
        .and_then(|c| c["tokens"].as_u64())
}

async fn toggle(sess: &mut Session, name: &str, enabled: bool) -> Result<(), String> {
    sess.control(json!({"subtype": "mcp_toggle", "serverName": name, "enabled": enabled}))
        .await
        .map(|_| ())
        .map_err(|e| {
            if e.downcast_ref::<muster_drivers::proto::ControlUncertain>()
                .is_some()
            {
                format!(
                    "{name}: Claude did not answer the switch in time (its outcome is uncertain)"
                )
            } else {
                format!("{name}: {e:#}")
            }
        })
}

/// The statuses Claude's `mcp_status` gives a server (2.1.326); anything else is not understood.
const KNOWN_STATUS: [&str; 5] = ["connected", "disabled", "needs-auth", "pending", "failed"];

/// Every MCP server the running agent reports agrees with the version: switched off exactly when
/// the version has it off. Only a COMPLETE successful `mcp_status` answer counts (the breakdown
/// says so, `mcp_answered`), and every status must be one Claude gives: a missing answer or an
/// unknown status is not agreement. A server the version names but the agent does not list
/// cannot run.
pub(crate) fn mcp_agrees(latest: &Value, want_off: &[String]) -> Result<(), String> {
    if latest["mcp_answered"] != true {
        return Err("the agent did not answer its MCP status completely".into());
    }
    let servers = latest["mcp"]["servers"]
        .as_array()
        .ok_or("the agent reported no MCP state")?;
    let mut wrong = Vec::new();
    for s in servers {
        let name = s["name"].as_str().unwrap_or("");
        let status = s["status"].as_str().unwrap_or("");
        if name.is_empty() || !KNOWN_STATUS.contains(&status) {
            return Err(format!(
                "the agent reported an MCP server it did not describe ({} is {:?})",
                if name.is_empty() { "a server" } else { name },
                status
            ));
        }
        if s["observed"] != true {
            return Err(format!(
                "the agent's MCP status did not include {name} (only inferred from its tools)"
            ));
        }
        let off = status == "disabled";
        if off != want_off.iter().any(|w| w == name) {
            wrong.push(format!("{name} is {}", if off { "off" } else { "on" }));
        }
    }
    for w in want_off {
        if !servers.iter().any(|s| s["name"] == w.as_str()) {
            wrong.push(format!("{w} was not reported"));
        }
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "the running agent does not match the version: {}",
            wrong.join(", ")
        ))
    }
}

/// What edits may do now: the gate in memory, and the durable operation record (a record left
/// behind, or a partial one, stops edits as surely as the gate does).
pub(crate) enum GateNow {
    Ready,
    /// An edit or a reconcile runs now.
    Applying,
    Confirming(u32),
    Stopped(String),
}

/// Marks the session's edit as running until it is dropped (whatever way the edit ends).
struct Applying<'a>(&'a std::sync::atomic::AtomicBool);
impl<'a> Applying<'a> {
    fn set(f: &'a std::sync::atomic::AtomicBool) -> Self {
        f.store(true, std::sync::atomic::Ordering::SeqCst);
        Applying(f)
    }
}
impl Drop for Applying<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

pub(crate) fn gate_now(st: &AppState, lv: &Live) -> GateNow {
    match &*lock(&lv.edit_gate) {
        EditGate::Stopped(w) => return GateNow::Stopped(w.clone()),
        EditGate::Confirming(c) => return GateNow::Confirming(c.version.n),
        EditGate::Ready => {}
    }
    if lv.applying.load(std::sync::atomic::Ordering::SeqCst) {
        return GateNow::Applying;
    }
    match cv::read_op(&st.home, &lv.meta.id) {
        cv::OpRecord::None => GateNow::Ready,
        cv::OpRecord::Some(_) => {
            GateNow::Stopped("an earlier change did not finish (its record is still there)".into())
        }
        cv::OpRecord::Partial(e) => {
            GateNow::Stopped(format!("an earlier change left a partial record ({e})"))
        }
    }
}

/// Why a prompt or a steer is refused now: the context is uncertain (not what the version in
/// force says), so no turn may run on it until it is reconciled.
pub(crate) fn prompt_refusal(st: &AppState, lv: &Live) -> Option<String> {
    if lv.meta.agent != CLAUDE {
        return None;
    }
    match gate_now(st, lv) {
        GateNow::Stopped(w) => Some(format!(
            "the context is uncertain ({w}); reconcile it first (the Reconcile button, or `muster sessions context reconcile`)"
        )),
        _ => None,
    }
}

/// How long a version waits, after the first turn reached the agent, for the init that confirms
/// it.
/// `MUSTER_CONFIRM_WAIT_MS` shortens it for tests with fixture agents.
fn confirm_wait() -> Duration {
    muster_core::env::var("MUSTER_CONFIRM_WAIT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(120))
}

/// THE failure primitive: kill and reap the agent's process generation (nothing it still does can
/// land, nothing it still sends arrives), cancel its running turn and every queued prompt (a
/// notice in the transcript says so and why), and stop: no edit and no turn until Reconcile.
/// Every failure after a change goes through here.
async fn hard_stop(st: &AppState, lv: &Live, sess: &mut Session, why: String) -> String {
    lock(&lv.state).note_cancel();
    // stopped whatever the kill does (it is bounded; a kill not confirmed is said)
    *lock(&lv.edit_gate) = EditGate::Stopped(why.clone());
    let why = match kill_bounded(sess, &why).await {
        Ok(()) => why,
        Err(e) => format!("{why}; the agent could not be confirmed stopped ({e})"),
    };
    *lock(&lv.edit_gate) = EditGate::Stopped(why.clone());
    // the cancelled turn's end travels through the forwarder: once it is in, the stopped
    // session is idle (Reconcile can run at once)
    for _ in 0..250 {
        if !lock(&lv.state).active {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    st.publish_sessions();
    why
}

/// Kill and reap the agent, within a bounded time (the session's own bound, and a margin here).
async fn kill_bounded(sess: &mut Session, why: &str) -> Result<(), String> {
    match tokio::time::timeout(Duration::from_secs(30), sess.kill_agent(why.to_string())).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(format!("{e:#}")),
        Err(_) => Err("the kill did not return".into()),
    }
}

/// Bring the running agent to `want_off` (and, with `restart`, start it again with the flags
/// first: `hard` kills and reaps the running one), then verify it: a restarted agent answers with
/// the conversation it had (its history, the `messages` category, at least half the floor; its
/// conversation id is confirmed at its first init), every MCP server it reports agrees (a complete
/// `mcp_status` answer), and the folder's key is `want_off`. The breakdown and the key, or why not.
async fn establish(
    lv: &Live,
    sess: &mut Session,
    restart: Option<(Vec<String>, bool)>,
    want_off: &[String],
) -> Result<(Value, FolderKey), String> {
    let restarted = restart.is_some();
    if let Some((flags, hard)) = restart {
        sess.restart_how(flags, hard)
            .await
            .map_err(|e| format!("the agent could not be restarted: {e:#}"))?;
    }
    let mut snap = fresh_snapshot(lv, sess).await.ok_or(
        "the agent did not answer with its breakdown (it may have refused its flags, stopped or exited)",
    )?;
    if restarted {
        let now = category(&snap, "messages").unwrap_or(0);
        if let Some(floor) = (*lock(&lv.history)).filter(|f| *f > 0) {
            if now * 2 < floor {
                return Err(format!(
                    "the restarted agent does not hold the conversation ({now} tokens of messages, {floor} before)"
                ));
            }
        }
    }
    if snap["mcp_answered"] != true {
        return Err("the agent did not answer its MCP status completely".into());
    }
    let mut switched = false;
    for s in snap["mcp"]["servers"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let name = s["name"].as_str().unwrap_or("").to_string();
        let off = s["status"] == "disabled";
        let want = want_off.contains(&name);
        if off != want {
            toggle(sess, &name, !want).await?;
            switched = true;
        }
    }
    if switched {
        snap = fresh_snapshot(lv, sess)
            .await
            .ok_or("the agent gave no breakdown after the MCP switches")?;
    }
    mcp_agrees(&snap, want_off)?;
    let key = read_key(lv).map_err(|e| format!("Claude's config could not be read: {e}"))?;
    if key.disabled() != want_off {
        return Err(format!(
            "the folder's switched-off servers are {:?}, not {:?}",
            key.disabled(),
            want_off
        ));
    }
    Ok((snap, key))
}

/// The version waits for the next init, durably (the operation record says so too), and a watch
/// fails it when the agent ends first or the init does not come in time after the first prompt.
async fn await_confirmation(
    st: &Arc<AppState>,
    lv: &Arc<Live>,
    sess: &mut Session,
    v: ContextVersion,
) -> Result<(), String> {
    let sid = sess
        .agent_session_id()
        .ok_or("the agent's conversation id is not known")?;
    let op = json!({"state": "confirming", "sid": sid, "version": v});
    let (home, id) = (st.home.clone(), lv.meta.id.clone());
    crate::api::blocking(move || cv::write_op(&home, &id, &op))
        .await
        .map_err(|_| "the record could not be written".to_string())?
        .map_err(|e| format!("the record could not be written: {e}"))?;
    let mut agent = sess.agent_state();
    let (gen, delivered) = {
        let a = agent.borrow();
        (a.gen, a.delivered)
    };
    let n = v.n;
    *lock(&lv.edit_gate) = EditGate::Confirming(Box::new(Confirming {
        sid,
        version: v,
        stream: sess.stream(),
        gen,
        agent: agent.clone(),
        prompt_at: None,
        committing: false,
    }));
    let (st, lv) = (st.clone(), lv.clone());
    tokio::spawn(async move {
        loop {
            // the confirming init came: its commit decides from here
            let waiting = matches!(&*lock(&lv.edit_gate),
                EditGate::Confirming(c) if c.version.n == n && !c.committing);
            if !waiting {
                return;
            }
            let ended = {
                let a = agent.borrow();
                (a.gen == gen && a.ended).then(|| a.why.clone())
            };
            if let Some(why) = ended {
                let why = format!(
                    "the restarted agent ended before Claude confirmed the conversation{}",
                    why.map(|w| format!(" ({w})")).unwrap_or_default()
                );
                return fail_confirmation(&st, &lv, n, gen, false, why).await;
            }
            // the wait starts when a turn reached the agent (a prompt or a steer), not before
            if agent.borrow().delivered > delivered {
                if let EditGate::Confirming(c) = &mut *lock(&lv.edit_gate) {
                    c.prompt_at.get_or_insert_with(std::time::Instant::now);
                }
            }
            let late = match &*lock(&lv.edit_gate) {
                EditGate::Confirming(c) => {
                    c.prompt_at.is_some_and(|t| t.elapsed() > confirm_wait())
                }
                _ => false,
            };
            if late {
                let why = format!(
                    "Claude did not confirm the conversation within {} s of the prompt",
                    confirm_wait().as_secs()
                );
                return fail_confirmation(&st, &lv, n, gen, false, why).await;
            }
            tokio::select! {
                r = agent.changed() => if r.is_err() { return },
                _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            }
        }
    });
    Ok(())
}

/// A version waiting for confirmation failed: the hard stop (when it is still that version).
/// `committing`: the failure is the commit's own (the init came); otherwise it is the wait's (an
/// exit, a timeout), which loses to an init that came meanwhile. Both are checked again under the
/// session lock, with the agent generation that must confirm it.
async fn fail_confirmation(
    st: &Arc<AppState>,
    lv: &Arc<Live>,
    n: u32,
    gen: u64,
    committing: bool,
    why: String,
) {
    let mut g = lv.session.lock().await;
    let same_gen = g
        .as_ref()
        .is_none_or(|sess| sess.agent_state().borrow().gen == gen);
    {
        // decided and turned into the stop in ONE step, under the gate's lock (the lock an init
        // takes to start its commit): an init after this finds the session stopping, never a
        // confirmation it could still commit
        let mut eg = lock(&lv.edit_gate);
        let still = matches!(&*eg,
            EditGate::Confirming(c) if c.version.n == n && c.gen == gen && c.committing == committing);
        if !still || !same_gen {
            return;
        }
        *eg = EditGate::Stopped(why.clone());
    }
    muster_drivers::hooks::delay(muster_drivers::hooks::Hook::FailPause).await;
    match g.as_mut() {
        Some(sess) => {
            hard_stop(st, lv, sess, why).await;
        }
        None => *lock(&lv.edit_gate) = EditGate::Stopped(why),
    }
}

/// Whatever went wrong after a change: FIRST kill and reap the agent (nothing it still does can
/// land), then start it again on its conversation with the LAST DURABLE version's settings, set
/// its MCP servers to that version's (through Claude's own switch) and verify it. Verified: that
/// version is in force again, committed (as a "recover" version) once Claude confirms the
/// conversation at its next init. Anything that fails on the way is the hard stop. Returns what
/// to tell the caller.
async fn recover(st: &Arc<AppState>, lv: &Arc<Live>, sess: &mut Session, why: String) -> String {
    lock(&lv.state).note_cancel();
    if let Err(e) = kill_bounded(sess, &why).await {
        // nothing is started next to an agent that may still run
        let why = format!("{why}; the agent could not be confirmed stopped ({e})");
        *lock(&lv.edit_gate) = EditGate::Stopped(why.clone());
        st.publish_sessions();
        return why;
    }
    let (st2, lv2) = (st.clone(), lv.clone());
    let durable = match crate::api::blocking(move || durable_versions(&st2, &lv2)).await {
        Ok(Ok(v)) => v.last().cloned().unwrap_or_else(|| start_version(lv)),
        Ok(Err(e)) => return hard_stop(st, lv, sess, format!("{why}; {e}")).await,
        Err(_) => {
            return hard_stop(
                st,
                lv,
                sess,
                format!("{why}; the versions could not be read"),
            )
            .await
        }
    };
    let Some(want) = durable.claude_folder_key.as_ref().map(FolderKey::disabled) else {
        return hard_stop(
            st,
            lv,
            sess,
            format!(
                "{why}; v{}'s MCP servers were never observed, so it cannot be brought back",
                durable.n
            ),
        )
        .await;
    };
    let (home, sid, c) = (st.home.clone(), lv.meta.id.clone(), durable.changes.clone());
    let flags = match crate::api::blocking(move || cv::claude_flags(&home, &sid, &c)).await {
        Ok(Ok(f)) => f,
        Ok(Err(e)) => return hard_stop(st, lv, sess, format!("{why}; v{}: {e}", durable.n)).await,
        Err(_) => {
            return hard_stop(st, lv, sess, format!("{why}; the flags could not be read")).await
        }
    };
    let op = json!({"state": "recovering", "to": durable.n, "why": why});
    let (home, id) = (st.home.clone(), lv.meta.id.clone());
    match crate::api::blocking(move || cv::write_op(&home, &id, &op)).await {
        Ok(Ok(())) => {}
        _ => {
            return hard_stop(
                st,
                lv,
                sess,
                format!("{why}; the record could not be written"),
            )
            .await
        }
    }
    match establish(lv, sess, Some((flags, true)), &want).await {
        Ok((snap, key)) => {
            let v = ContextVersion {
                n: durable.n + 1,
                at_turn: lock(&lv.state).turns.len() as u32,
                created_at: now_rfc3339(),
                reason: "recover".into(),
                restored_from: Some(durable.n),
                changes: durable.changes.clone(),
                applied_via: "resume".into(),
                claude_folder_key: Some(key),
                key_error: None,
                total_before: None,
                total_after: snap["total"].as_u64(),
            };
            match await_confirmation(st, lv, sess, v).await {
                Ok(()) => format!(
                    "{why}; nothing of the change is in force: the agent was killed, restarted with v{}'s settings, checked, and Claude confirms the conversation at the next turn",
                    durable.n
                ),
                Err(e) => hard_stop(st, lv, sess, format!("{why}; {e}")).await,
            }
        }
        Err(e) => {
            hard_stop(
                st,
                lv,
                sess,
                format!("{why}; bringing v{} back: {e}", durable.n),
            )
            .await
        }
    }
}

/// The durable history: the versions file as written, v1 (how the session started) when nothing
/// is written yet, or why it cannot be established (nothing is changed then).
fn durable_versions(st: &AppState, lv: &Live) -> Result<Vec<ContextVersion>, String> {
    let v = cv::load_checked(&st.home, &lv.meta.id)?;
    if v.is_empty() {
        return Ok(vec![start_version(lv)]);
    }
    Ok(v)
}

/// Commit a version and announce it (the versions file written as a whole, then the record
/// removed: a removal that fails is a failure).
async fn commit(
    st: &Arc<AppState>,
    lv: &Arc<Live>,
    stream: &muster_drivers::session::Stream,
    v: &ContextVersion,
) -> Result<(), String> {
    muster_drivers::hooks::delay(muster_drivers::hooks::Hook::CommitDelay).await;
    let (home, sid, v2, v1) = (
        st.home.clone(),
        lv.meta.id.clone(),
        v.clone(),
        start_version(lv),
    );
    crate::api::blocking(move || {
        // the history starts with how the session began; a history that cannot be read is never
        // written over
        if cv::load_checked(&home, &sid)?.is_empty() && v2.n > 1 {
            cv::append(&home, &sid, &v1).map_err(|e| format!("the versions file: {e}"))?;
        }
        cv::append(&home, &sid, &v2).map_err(|e| format!("the versions file: {e}"))?;
        cv::clear_op(&home, &sid).map_err(|e| format!("the record could not be removed: {e}"))
    })
    .await
    .map_err(|_| "the versions file could not be written".to_string())??;
    stream
        .muster_event(
            &lv.meta.id,
            Body::ContextVersion {
                n: v.n,
                reason: v.reason.clone(),
                restored_from: v.restored_from,
                summary: v.changes.summary(),
                applied_via: v.applied_via.clone(),
                total_before: v.total_before,
                total_after: v.total_after,
            },
        )
        .await;
    st.publish_sessions();
    Ok(())
}

/// An event of a live session, after it is folded in: the first init after a restart confirms
/// (or refutes) the conversation the restart resumed, and a version waiting for it is committed;
/// a commit that fails, or a wrong conversation, is the hard stop (the turn and its queue end).
pub(crate) fn on_event(st: &Arc<AppState>, lv: &Arc<Live>, ev: &muster_core::event::Event) {
    let Body::SessionStarted {
        agent_session_id, ..
    } = &ev.body
    else {
        return;
    };
    let (sid, version, stream, gen) = {
        let mut g = lock(&lv.edit_gate);
        match &mut *g {
            // an init of the generation that must confirm it (never of one replaced since)
            EditGate::Confirming(c) if !c.committing && c.agent.borrow().gen == c.gen => {
                c.committing = true;
                (c.sid.clone(), c.version.clone(), c.stream.clone(), c.gen)
            }
            _ => return,
        }
    };
    // The replacement's init on the conversation it resumed: an error the session holds came
    // from before it (the replaced generation; a retired generation's later events never arrive),
    // so it is cleared HERE, at this event's place in the stream. The replacement's own errors
    // come after it and are kept. (The error stays in the transcript.)
    if agent_session_id.as_deref() == Some(sid.as_str()) {
        lock(&lv.state).fatal = false;
    }
    let (st, lv) = (st.clone(), lv.clone());
    let got = agent_session_id.clone();
    let n = version.n;
    tokio::spawn(async move {
        let failed = if got.as_deref() != Some(sid.as_str()) {
            Some(format!(
                "Claude started conversation {} instead of resuming {}",
                got.as_deref().unwrap_or("?"),
                sid
            ))
        } else {
            commit(&st, &lv, &stream, &version).await.err()
        };
        match failed {
            Some(why) => fail_confirmation(&st, &lv, n, gen, true, why).await,
            None => {
                {
                    let mut g = lock(&lv.edit_gate);
                    if matches!(&*g, EditGate::Confirming(c) if c.version.n == n) {
                        *g = EditGate::Ready;
                    }
                }
                // the restarted agent is the session's from here (its exit is the session's end)
                if let Some(sess) = lv.session.lock().await.as_mut() {
                    sess.confirm_restart().await;
                }
                st.publish_sessions();
            }
        }
    });
}

/// An edit runs to its end in a task of its own: a caller that stops waiting (a closed tab, a CLI
/// whose request timed out) never cuts a change or its recovery in half.
async fn run_edit(st: &Arc<AppState>, lv: &Arc<Live>, edit: Edit) -> ApiResult {
    let (st, lv) = (st.clone(), lv.clone());
    tokio::spawn(async move { run_edit_here(&st, &lv, edit).await })
        .await
        .unwrap_or_else(|e| Err(conflict(format!("the change stopped: {e}"))))
}

async fn run_edit_here(st: &Arc<AppState>, lv: &Arc<Live>, edit: Edit) -> ApiResult {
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
    match gate_now(st, lv) {
        GateNow::Ready => {}
        GateNow::Applying => return Err(conflict("another change is being applied")),
        GateNow::Confirming(n) => {
            return Err(conflict(format!(
                "v{n} waits for Claude to confirm the conversation: send a prompt first"
            )))
        }
        GateNow::Stopped(why) => {
            return Err(conflict(format!(
                "edits are stopped until the session is reconciled: {why}"
            )))
        }
    }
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
    let _applying = Applying::set(&lv.applying);

    // ---- preflight: everything that can fail before a change ----
    let (st2, lv2) = (st.clone(), lv.clone());
    let (versions, key_now) =
        crate::api::blocking(move || (durable_versions(&st2, &lv2), read_key(&lv2))).await?;
    let versions = versions.map_err(|e| conflict(format!("{e}; nothing was changed")))?;
    let key_now = key_now.map_err(|e| {
        conflict(format!(
            "Claude's config could not be read ({e}); nothing was changed"
        ))
    })?;
    let written = cv::load_checked(&st.home, &lv.meta.id)
        .map_err(|e| conflict(format!("{e}; nothing was changed")))?
        .len();
    // v1 (when not yet written) and the new version must both fit
    if written + if written == 0 { 2 } else { 1 } > cv::MAX_VERSIONS {
        return Err(conflict(format!(
            "this session has {written} versions, the most it keeps; nothing was changed"
        )));
    }
    let cur = versions
        .last()
        .cloned()
        .unwrap_or_else(|| start_version(lv));
    let n = cur.n + 1;
    let latest = lock(&lv.state).ctx.latest().cloned().unwrap_or(Value::Null);
    let servers = servers_of(&latest);
    let disabled_now = key_now.disabled();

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
            // the folder's switched-off servers go back to vN's value: only a value observed
            let Some(want) = target.claude_folder_key.as_ref().map(FolderKey::disabled) else {
                return Err(conflict(format!(
                    "v{k}'s MCP servers were not observed ({}), so it cannot be brought back",
                    target.key_error.as_deref().unwrap_or("unknown")
                )));
            };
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
    // the key the change must leave
    let mut want_off: Vec<String> = disabled_now
        .iter()
        .filter(|s| !on.contains(s))
        .cloned()
        .chain(off.iter().cloned())
        .collect();
    want_off.sort();
    want_off.dedup();
    // v1 is written before the first change, so the history starts with how the session began
    if written == 0 {
        let (home, sid, v1) = (st.home.clone(), lv.meta.id.clone(), start_version(lv));
        crate::api::blocking(move || cv::append(&home, &sid, &v1))
            .await?
            .map_err(|e| conflict(format!("the versions file: {e}; nothing was changed")))?;
    }
    let op = json!({"state": "applying", "n": n, "from": cur.n, "reason": reason,
                    "off": off, "on": on, "restart": restart, "started_at": now_rfc3339()});
    {
        let (home, id) = (st.home.clone(), lv.meta.id.clone());
        crate::api::blocking(move || cv::write_op(&home, &id, &op))
            .await?
            .map_err(|e| {
                conflict(format!(
                    "the record could not be written ({e}); nothing was changed"
                ))
            })?;
    }

    // ---- the change ----
    // the agent is on probation from here: if it dies meanwhile, its exit is the change's to
    // recover from (killed, restarted on its conversation, verified), not the session's end
    sess.hold_exit().await;
    let before = fresh_snapshot(lv, sess).await;
    let total_before = before
        .as_ref()
        .or(Some(&latest))
        .and_then(|v| v["total"].as_u64());
    *lock(&lv.history) = before
        .as_ref()
        .or(Some(&latest))
        .and_then(|v| category(v, "messages"));
    let done = establish(lv, sess, restart.then_some((flags, false)), &want_off).await;
    let (after, key_after) = match done {
        Ok(x) => x,
        Err(why) => return Err(conflict(recover(st, lv, sess, why).await)),
    };
    let v = ContextVersion {
        n,
        at_turn: turns,
        created_at: now_rfc3339(),
        reason: reason.into(),
        restored_from,
        changes,
        applied_via: match (off.is_empty() && on.is_empty(), restart) {
            (false, true) => "live+resume",
            (true, true) => "resume",
            _ => "live",
        }
        .into(),
        claude_folder_key: Some(key_after),
        key_error: None,
        total_before,
        total_after: after["total"].as_u64(),
    };
    if restart {
        // committed when Claude confirms the conversation at its next init
        if let Err(e) = await_confirmation(st, lv, sess, v.clone()).await {
            return Err(conflict(recover(st, lv, sess, e).await));
        }
        return Ok(Json(
            json!({"ok": true, "confirming": true, "version": version_json(&v)}),
        ));
    }
    if let Err(e) = commit(st, lv, &sess.stream(), &v).await {
        return Err(conflict(recover(st, lv, sess, e).await));
    }
    // verified and committed: the agent's exit is the session's again
    sess.confirm_restart().await;
    Ok(Json(json!({"ok": true, "version": version_json(&v)})))
}

/// From a stopped session: bring the last durable version back, verified ([`recover`]), between
/// turns. It is committed when Claude confirms the conversation at the next init; until then
/// turns may run (that confirms it) and edits wait.
pub async fn reconcile(State(st): St, Path(id): Path<String>) -> ApiResult {
    let lv = get_live(&st, &id)?;
    // to its end in a task of its own, like an edit
    tokio::spawn(async move { reconcile_here(st, lv).await })
        .await
        .unwrap_or_else(|e| Err(conflict(format!("the reconcile stopped: {e}"))))
}

async fn reconcile_here(st: Arc<AppState>, lv: Arc<Live>) -> ApiResult {
    lv.wait_open().await.map_err(conflict)?;
    let mut g = lv.session.lock().await;
    let Some(sess) = g.as_mut() else {
        return Err(conflict("the session is closed"));
    };
    let why = match gate_now(&st, &lv) {
        GateNow::Stopped(w) => w,
        GateNow::Confirming(n) => {
            return Err(conflict(format!(
                "v{n} waits for Claude to confirm the conversation: send a prompt"
            )))
        }
        GateNow::Ready => {
            return Err(bad(
                "nothing to reconcile: the version in force is what runs",
            ))
        }
        GateNow::Applying => return Err(conflict("a change is being applied")),
    };
    let _applying = Applying::set(&lv.applying);
    {
        let s = lock(&lv.state);
        if s.closed || s.exited {
            return Err(conflict(
                "the session's agent has ended; start a new session",
            ));
        }
        if s.active || s.queued > 0 {
            return Err(conflict("a turn is running; reconcile between turns"));
        }
    }
    let msg = recover(&st, &lv, sess, format!("reconciling ({why})")).await;
    let waiting = match &*lock(&lv.edit_gate) {
        EditGate::Confirming(c) => Some(version_json(&c.version)),
        _ => None,
    };
    match waiting {
        Some(v) => Ok(Json(
            json!({"ok": true, "confirming": true, "version": v, "message": msg}),
        )),
        None => Err(conflict(msg)),
    }
}

#[derive(Deserialize)]
pub struct ItemQ {
    kind: String,
    #[serde(default)]
    name: String,
}

/// The largest file a drawer reads (a memory file, a skill's frontmatter), and what it shows of it.
const MAX_READ: u64 = 256 * 1024;
const MAX_SHOWN: usize = 64 * 1024;
const MAX_LINES: usize = 2000;
/// A transcript line longer than this is skipped; the scan stops after `MAX_SCAN` bytes.
const MAX_LINE: usize = 4 << 20;
const MAX_SCAN: u64 = 256 << 20;

/// A root's identity as examined now (Unix): the open must find the same folder there.
fn root_identity(root: &FsPath) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        muster_core::fsx::dir_identity(root).ok()
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        None
    }
}

/// A drawer's text: what fits the budget (bytes and lines), with a note when cut.
fn budget(text: &str) -> String {
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        if i >= MAX_LINES || out.len() + line.len() + 1 > MAX_SHOWN {
            out.push_str("\n… (cut: the drawer shows the first 64 KB or 2000 lines)");
            return out;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// A Markdown file a drawer may read: not a link, inside the user's home or the session's folder
/// (checked on the resolved path), not a credential file by name; opened once, and the OPENED
/// handle must be that same regular file, at most [`MAX_READ`] bytes. Masked, within budget.
fn read_markdown(path: &FsPath, roots: &[PathBuf]) -> Result<String, String> {
    read_layer_file(path, roots, &["md"])
}

fn read_layer_file(
    path: &FsPath,
    roots: &[PathBuf],
    extensions: &[&str],
) -> Result<String, String> {
    let no = |why: &str| Err(why.to_string());
    let lmeta = std::fs::symlink_metadata(path).map_err(|_| "the file is not there".to_string())?;
    if lmeta.file_type().is_symlink() {
        return no("the file is a link");
    }
    let real = std::fs::canonicalize(path).map_err(|_| "the file is not there".to_string())?;
    let name = real
        .file_name()
        .map(|n| n.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    if !extensions.contains(&name.rsplit_once('.').map_or("", |(_, ext)| ext)) {
        return no("not a Markdown file");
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
        return no("a credential file by its name");
    }
    // the root the file is under, and the names down to it from there
    let Some((root, names)) = roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .find_map(|r| {
            let rest = real.strip_prefix(&r).ok()?;
            let names: Vec<String> = rest
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect();
            (!names.is_empty()).then_some((r, names))
        })
    else {
        return no("outside your home and the session's folder");
    };
    // opened by going down from the root one folder at a time, never through a link: a folder
    // replaced after the checks above cannot redirect the open (Unix openat + O_NOFOLLOW;
    // Windows: each folder opened as itself and pinned)
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let f = muster_core::fsx::open_read_beneath(&root, root_identity(&root), &names)
        .map_err(|e| format!("the file could not be opened safely ({e})"))?;
    let meta = f.metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return no("not a regular file");
    }
    if meta.len() > MAX_READ {
        return no("larger than 256 KB");
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(f, MAX_READ + 1), &mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_READ {
        return no("larger than 256 KB");
    }
    Ok(muster_core::sanitize::mask_secrets(&budget(
        &String::from_utf8_lossy(&bytes),
    )))
}

fn layer_description(text: &str, ext: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Metadata {
        description: String,
    }
    let metadata: Metadata = match ext {
        "toml" => toml::from_str(text).ok()?,
        "yaml" | "yml" => serde_yaml::from_str(text).ok()?,
        _ => {
            let mut lines = text.lines();
            if lines.next()?.trim_end() != "---" {
                return None;
            }
            let mut header = String::new();
            loop {
                let line = lines.next()?;
                if line.trim_end() == "---" {
                    break;
                }
                header.push_str(line);
                header.push('\n');
            }
            serde_yaml::from_str(&header).ok()?
        }
    };
    let description = muster_core::sanitize::mask_trunc(metadata.description.trim(), 600);
    (!description.is_empty()).then_some(description)
}

/// Every line of `r` up to [`MAX_SCAN`] bytes, a line longer than [`MAX_LINE`] skipped (never
/// held whole in memory).
fn scan_lines(r: impl std::io::Read, mut each: impl FnMut(&[u8])) -> std::io::Result<()> {
    use std::io::BufRead;
    let mut r = std::io::BufReader::new(std::io::Read::take(r, MAX_SCAN));
    let mut line: Vec<u8> = Vec::new();
    let mut skipping = false;
    loop {
        let (done, used) = {
            let buf = r.fill_buf()?;
            if buf.is_empty() {
                break;
            }
            match buf.iter().position(|b| *b == b'\n') {
                Some(i) => {
                    if !skipping && line.len() + i <= MAX_LINE {
                        line.extend_from_slice(&buf[..i]);
                    } else {
                        skipping = true;
                    }
                    (true, i + 1)
                }
                None => {
                    if !skipping && line.len() + buf.len() <= MAX_LINE {
                        line.extend_from_slice(buf);
                    } else {
                        skipping = true;
                        line.clear();
                    }
                    (false, buf.len())
                }
            }
        };
        r.consume(used);
        if done {
            if !skipping {
                each(&line);
            }
            line.clear();
            skipping = false;
        }
    }
    if !skipping && !line.is_empty() {
        each(&line);
    }
    Ok(())
}

/// The system prompt Claude sent, as it recorded the request in its own transcript
/// (`api-request-shape` rows: `shape.system[{type, text}]`; seen in claude 2.1.326 transcripts).
/// The scan is bounded ([`scan_lines`]) and the text within the drawer's budget.
fn recorded_system_prompt(
    claude_home: &FsPath,
    cwd: &str,
    agent_sid: &str,
) -> Option<(String, String)> {
    let p = crate::statusline::transcript_path(claude_home, cwd, agent_sid)?;
    let projects = std::fs::canonicalize(claude_home.join(".claude").join("projects")).ok()?;
    let dir = p.parent()?.file_name()?.to_string_lossy().into_owned();
    let file = p.file_name()?.to_string_lossy().into_owned();
    let f =
        muster_core::fsx::open_read_beneath(&projects, root_identity(&projects), &[&dir, &file])
            .ok()?;
    let mut last: Option<String> = None;
    let _ = scan_lines(f, |line| {
        if !line.windows(19).any(|w| w == b"\"api-request-shape\"") {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        if v["type"] != "api-request-shape" {
            return;
        }
        let text: Vec<&str> = v["shape"]["system"]
            .as_array()
            .map(|a| a.iter().filter_map(|b| b["text"].as_str()).collect())
            .unwrap_or_default();
        if !text.is_empty() {
            last = Some(text.join("\n\n"));
        }
    });
    last.map(|t| {
        (
            muster_core::sanitize::mask_secrets(&budget(&t)),
            "Claude's transcript (api-request-shape, the last request recorded)".to_string(),
        )
    })
}

pub async fn item(State(st): St, Path(id): Path<String>, Query(q): Query<ItemQ>) -> ApiResult {
    crate::api::blocking(move || {
        if let Some(lv) = st.live(&id) {
            let source = ItemSource::Live(&lv);
            return item_doc(&st, source, &lv.meta.agent, &lv.meta.build, &lv.meta.cwd, q);
        }
        let rec = crate::recent::load(&st.home);
        let launch = &rec
            .get(&id)
            .ok_or_else(|| not_found("no such session"))?
            .launch;
        let field = |key: &str| launch[key].as_str().unwrap_or("");
        let archive = crate::context::archived_aggregate(&st.home, &id);
        item_doc(
            &st,
            ItemSource::Archive(&archive),
            field("agent"),
            field("build"),
            field("cwd"),
            q,
        )
    })
    .await?
}

enum ItemSource<'a> {
    Live(&'a Live),
    Archive(&'a crate::context::ContextAgg),
}

impl ItemSource<'_> {
    fn with_context<T>(&self, f: impl FnOnce(&crate::context::ContextAgg) -> T) -> T {
        match self {
            Self::Live(lv) => f(&lock(&lv.state).ctx),
            Self::Archive(ctx) => f(ctx),
        }
    }
}

/// Keep file reads and inventory formatting off the async worker and outside the session lock.
fn item_doc(
    st: &AppState,
    source: ItemSource<'_>,
    agent: &str,
    build: &str,
    cwd: &str,
    q: ItemQ,
) -> ApiResult {
    let name = q.name;
    let caps = caps(st, agent);
    let list = match q.kind.as_str() {
        "agent" | "agents" => "agents",
        "command" | "commands" => "commands",
        _ => "skills",
    };
    let single = matches!(q.kind.as_str(), "skill" | "agent" | "command");
    let count_key = if list == "commands" {
        "slash_commands"
    } else {
        list
    };
    let (details, count) = source.with_context(|ctx| {
        (
            ctx.details.clone(),
            ctx.latest().and_then(|s| s[count_key]["count"].as_u64()),
        )
    });
    let reported = details
        .as_ref()
        .and_then(|d| d[list].as_array())
        .filter(|rows| !rows.is_empty() || count == Some(0));
    let derived = if agent != CLAUDE && !(single && reported.is_some()) {
        crate::context_derive::derived(
            &st.reg,
            agent,
            build,
            FsPath::new(cwd),
            &st.claude_home,
            &st.home,
        )
    } else {
        Default::default()
    };
    let agent_sid = match &source {
        ItemSource::Live(lv) if q.kind == "system_prompt" && agent == CLAUDE => lock(&lv.state)
            .log
            .iter()
            .rev()
            .find(|r| r["type"] == "session_started")
            .and_then(|r| r["agent_session_id"].as_str().map(str::to_string)),
        _ => None,
    };
    let (latest, origins, calls_by_tool) = if single {
        (Value::Null, Value::Null, Vec::new())
    } else {
        source.with_context(|ctx| {
            let (latest, origins, _) = crate::context::breakdown(ctx, agent, &derived);
            let calls: Vec<(String, u64)> = if q.kind == "mcp" {
                ctx.calls()
                    .into_iter()
                    .map(|(n, c)| (n.to_string(), c))
                    .collect()
            } else {
                Vec::new()
            };
            (latest, origins, calls)
        })
    };
    let local = match list {
        "agents" => derived.agents.as_ref().map(|_| &derived.agent_items),
        "commands" => derived.commands.as_ref().map(|_| &derived.command_items),
        _ => derived.skills.as_ref().map(|_| &derived.skill_items),
    };
    let doc = match q.kind.as_str() {
        "mcp" => {
            let key = muster_drivers::claude_context::mcp_key(&name);
            let server = latest["mcp"]["servers"]
                .as_array()
                .and_then(|a| a.iter().find(|s| s["name"] == name.as_str()).cloned())
                .ok_or_else(|| not_found("no such MCP server in the breakdown"))?;
            let tools: Vec<Value> = details
                .as_ref()
                .and_then(|d| d["mcp_tools"].as_array())
                .into_iter()
                .flatten()
                .filter(|t| {
                    t["server"]
                        .as_str()
                        .map(muster_drivers::claude_context::mcp_key)
                        == Some(key.clone())
                })
                .cloned()
                .collect();
            let prefix = format!("mcp__{key}__");
            let calls: u64 = calls_by_tool
                .iter()
                .filter(|(n, _)| n.starts_with(&prefix))
                .map(|(_, c)| c)
                .sum();
            let (_, _, _, instr) = server_tokens(details.as_deref(), &name);
            json!({"kind": "mcp", "name": name, "server": server, "tools": tools,
                   "tools_known": details.as_ref().is_some_and(|d| d["mcp_tools"].is_array()), "instructions_tokens": instr, "calls": server["calls"].as_u64().unwrap_or(calls),
                   "change": caps["mcp"]})
        }
        "skill" | "agent" | "command" => {
            let (mut it, home, path) = if let Some(rows) = reported {
                let it = rows
                    .iter()
                    .find(|x| x["name"] == name.as_str())
                    .ok_or_else(|| not_found("not in the agent's list"))?;
                (
                    it.clone(),
                    muster_core::paths::home(),
                    muster_core::paths::expand(it["path"].as_str().unwrap_or("")),
                )
            } else {
                let it = local
                    .and_then(|rows| rows.iter().find(|it| it.display_name() == name))
                    .ok_or_else(|| not_found("no such item in this session's list"))?;
                let home = st.claude_home.clone();
                let path = muster_core::paths::expand_in(&it.path, &home);
                (
                    json!({"name": it.display_name(), "path": it.path, "source": it.source, "tokens": it.tokens}),
                    home,
                    path,
                )
            };
            if let Some(path) = it["path"].as_str() {
                it["path"] = json!(muster_core::sanitize::mask_trunc(path, 4096));
            }
            let cwd = PathBuf::from(cwd);
            let from_disk = reported.is_none();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            let roots = [home, cwd];
            let text = if from_disk && matches!(ext, "toml" | "yaml" | "yml") {
                read_layer_file(&path, &roots, &["toml", "yaml", "yml"])
            } else {
                read_markdown(&path, &roots)
            };
            let desc = text.ok().and_then(|text| layer_description(&text, ext));
            json!({"kind": q.kind, "item": it, "description": desc,
                   "change": if list == "agents" { &caps["agents"] } else { &caps["skills"] }})
        }
        "memory" => {
            let f = latest["memory_files"]
                .as_array()
                .and_then(|a| a.iter().find(|x| x["path"] == name.as_str()).cloned())
                .ok_or_else(|| not_found("not a memory file the agent loads"))?;
            let home = st.claude_home.clone();
            let cwd = PathBuf::from(cwd);
            let source = match derived.memory_paths.get(&name) {
                Some(path) => path.clone(),
                None => Some(muster_core::paths::expand_in(&name, &home)),
            };
            let content = source
                .ok_or_else(|| "multiple files have the same masked path".to_string())
                .and_then(|path| read_markdown(&path, &[home, cwd]));
            let (content, why) = match content {
                Ok(t) => (Some(t), None),
                Err(e) => (None, Some(e)),
            };
            json!({"kind": "memory", "file": f, "content": content,
                   "content_note": why.map(|w| format!("not shown: {w} (Muster reads only Markdown files under your home or the session's folder, up to 256 KB, never credential files)")),
                   "change": caps["memory"]})
        }
        "skills" | "agents" | "commands" => {
            let (items, list_origin): (Vec<Value>, _) = if let Some(rows) = reported {
                (rows.iter().map(|x| json!({"name": x["name"], "source": x["source"], "tokens": x["tokens"], "loaded": x["loaded"], "tokens_estimated": x["tokens_estimated"], "path": x["path"].as_str().map(|p| muster_core::sanitize::mask_trunc(p,4096))})).collect(), "agent")
            } else if let Some(rows) = local {
                (
                    rows.iter()
                        .map(|x| json!({"name": x.display_name(), "source": x.source, "tokens": x.tokens, "path": muster_core::sanitize::mask_trunc(&x.path,4096)}))
                        .collect(),
                    "muster",
                )
            } else {
                (Vec::new(), "none")
            };
            json!({"kind": list, "items": items, "listed": list_origin != "none", "list_origin": list_origin,
                   "count_origin": origins[list], "count": latest[count_key],
                   "change": if list == "agents" { &caps["agents"] } else { &caps["skills"] }})
        }
        "system_prompt" => {
            let tokens = latest["categories"]
                .as_array()
                .and_then(|a| a.iter().find(|c| c["id"] == "system_prompt"))
                .map(|c| c["tokens"].clone());
            let rec = match (&agent_sid, agent) {
                (Some(sid), CLAUDE) => recorded_system_prompt(&st.claude_home, cwd, sid),
                _ => None,
            };
            let (text, from) = rec.map_or((None, None), |(t, f)| (Some(t), Some(f)));
            json!({"kind": "system_prompt", "tokens": tokens, "text": text, "from": from,
                   "missing": text.is_none().then(|| format!(
                       "Muster cannot read {}'s system prompt yet{}", display(st, agent),
                       if agent == CLAUDE { " (Claude records it after the first request)" } else { "" })),
                   "change": caps["prompt"]})
        }
        _ => return Err(bad("unknown context item kind")),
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
        let t = read_markdown(&ok, std::slice::from_ref(&root)).unwrap();
        assert_eq!(layer_description(&t, "md").as_deref(), Some("Does a thing"));
        let creds = root.join("credentials.md");
        std::fs::write(&creds, "x").unwrap();
        assert!(read_markdown(&creds, std::slice::from_ref(&root)).is_err());
        let json = root.join("auth.json");
        std::fs::write(&json, "{}").unwrap();
        assert!(read_markdown(&json, std::slice::from_ref(&root)).is_err());
        let outside = d.path().join("other.md");
        std::fs::write(&outside, "x").unwrap();
        assert!(read_markdown(&outside, std::slice::from_ref(&root)).is_err());
        let big = root.join("big.md");
        std::fs::write(&big, vec![b'a'; (MAX_READ + 1) as usize]).unwrap();
        assert!(read_markdown(&big, std::slice::from_ref(&root)).is_err());
        #[cfg(unix)]
        {
            let link = root.join("link.md");
            std::os::unix::fs::symlink(&outside, &link).unwrap();
            assert!(
                read_markdown(&link, std::slice::from_ref(&root)).is_err(),
                "no links"
            );
            // a FIFO named like Markdown is refused at once (never waited on)
            let fifo = root.join("pipe.md");
            let c = std::ffi::CString::new(fifo.to_string_lossy().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
            let t0 = std::time::Instant::now();
            assert!(read_markdown(&fifo, std::slice::from_ref(&root)).is_err());
            assert!(t0.elapsed() < std::time::Duration::from_secs(1));
        }
    }

    #[test]
    fn the_running_agent_must_agree_with_the_version_server_by_server() {
        // through the real conversion of Claude's raw answers (get_context_usage + mcp_status)
        let ctx = json!({"categories": [], "mcpTools": [
            {"serverName": "a", "name": "mcp__a__x", "tokens": 5, "isLoaded": true}]});
        let seen = |status: Option<Value>| {
            serde_json::to_value(muster_drivers::claude_context::snapshot(
                &ctx,
                status.as_ref(),
                1,
                "/home/u",
            ))
            .unwrap()
        };
        let v = seen(Some(json!({"mcpServers": [
            {"name": "a", "status": "connected"}, {"name": "b", "status": "disabled"},
            {"name": "c", "status": "needs-auth"}]})));
        assert!(mcp_agrees(&v, &["b".into()]).is_ok());
        let e = mcp_agrees(&v, &[]).unwrap_err();
        assert!(e.contains("b is off"), "{e}");
        let e = mcp_agrees(&v, &["a".into(), "b".into()]).unwrap_err();
        assert!(e.contains("a is on"), "{e}");
        let e = mcp_agrees(&v, &["b".into(), "z".into()]).unwrap_err();
        assert!(e.contains("z was not reported"), "{e}");
        // a server listed without a status, an empty list while tools are listed, no answer:
        // nothing is inferred "connected" for verification
        for status in [
            Some(json!({"mcpServers": [{"name": "a"}]})),
            Some(json!({"mcpServers": []})),
            Some(json!({"mcpServers": [{"name": "b", "status": "disabled"}]})),
            None,
        ] {
            let v = seen(status.clone());
            assert!(mcp_agrees(&v, &[]).is_err(), "{status:?}: {v}");
            assert!(mcp_agrees(&v, &["b".into()]).is_err(), "{status:?}");
        }
        assert!(
            mcp_agrees(&json!({}), &[]).is_err(),
            "no MCP state: not agreed"
        );
    }

    #[test]
    fn a_long_file_is_cut_to_the_drawer_s_budget() {
        let long: String = (0..5000).map(|i| format!("line {i}\n")).collect();
        let b = budget(&long);
        assert!(b.lines().count() <= MAX_LINES + 2 && b.len() <= MAX_SHOWN + 200);
        assert!(b.contains("cut:"));
        let wide = "x".repeat(MAX_SHOWN * 2);
        assert!(budget(&wide).len() < MAX_SHOWN + 200);
    }

    #[test]
    fn the_transcript_scan_skips_a_huge_line_and_finds_the_shape() {
        let mut t = Vec::new();
        t.extend_from_slice(&vec![b'a'; MAX_LINE + 10]);
        t.push(b'\n');
        t.extend_from_slice(
            br#"{"type":"api-request-shape","shape":{"system":[{"type":"text","text":"hello"}]}}"#,
        );
        t.push(b'\n');
        let mut seen = Vec::new();
        scan_lines(&t[..], |l| seen.push(l.len())).unwrap();
        assert_eq!(seen.len(), 1, "the huge line is skipped, never held");
        assert!(seen[0] < 200);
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
