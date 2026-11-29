//! "Switch model": the checks a move of a running session to another plan route must pass. One
//! code path for `POST /api/v1/sessions/{id}/model` and the `set_model` command of `muster chat`.
//!
//! The requested id is resolved with the real launch planner (nothing is spawned) as a route of
//! the session's agent and build. The switch is allowed only when that plan authenticates with the
//! same credential the session runs on and both are plan routes of an agent that can change its
//! model in place. A gateway route, a route of another agent, a banned id, DSH (its route is pinned
//! by an overlay) and the Default route are refused with a plain reason; nothing is sent.

use muster_core::accounts::AuthSource;
use muster_core::registry::Registry;
use muster_core::{denylist, routes, sanitize};
use muster_drivers::launch::{plan, PlanOpts, Planned};
use muster_drivers::session::SwitchTo;
use std::path::PathBuf;

/// The running session a switch is asked for.
#[derive(Clone)]
pub struct Running {
    pub agent: String,
    pub build: String,
    pub cwd: PathBuf,
    /// muster's session id.
    pub session: String,
    /// The route it runs now (`None` = the agent's default model).
    pub route: Option<String>,
    /// The credential it runs on.
    pub auth: AuthSource,
    /// Test hook: the command spawned instead of the agent's own.
    pub argv_override: Option<Vec<String>>,
}

/// What an accepted request resolves to.
pub enum Switch {
    /// The session already runs that route: nothing to send.
    Same,
    /// Send `value` to the agent; once it confirms, the session follows `to`.
    To {
        value: String,
        to: SwitchTo,
        planned: Box<Planned>,
    },
}

/// Why a switch is refused: a request that is not usable (HTTP 400) or one this session cannot
/// take (HTTP 409).
#[derive(Debug, PartialEq)]
pub enum Refusal {
    Bad(String),
    Conflict(String),
}

impl Refusal {
    pub fn message(&self) -> &str {
        match self {
            Refusal::Bad(m) | Refusal::Conflict(m) => m,
        }
    }
}

/// A route id the switch can even consider: in the route-id grammar and not banned.
pub fn usable_id(id: &str) -> bool {
    routes::valid_id(id) && !denylist::is_banned(id)
}

/// Check a switch of `cur` to route `id` and plan it. `gateway` is read only when the planner
/// needs the gateway catalogue.
pub fn plan_switch(
    reg: &Registry,
    cur: Running,
    id: &str,
    gateway: impl FnOnce() -> routes::Gateway,
) -> Result<Switch, Refusal> {
    if !usable_id(id) {
        return Err(Refusal::Bad("not a usable model id".into()));
    }
    let shown = sanitize::clean_trunc(id, 60);
    let Some(now) = cur.route.clone() else {
        return Err(Refusal::Conflict(format!(
            "this session runs the agent's default model, which cannot be switched; start a new session on {shown}"
        )));
    };
    let needs_new = |why: &str| Refusal::Conflict(format!("{why}; start a new session on {shown}"));
    let pinned = reg.get(&cur.agent).is_none_or(|m| m.route_required);
    if pinned || cur.auth != AuthSource::own(&cur.agent) {
        return Err(needs_new(
            "this session runs on a gateway key or its model is pinned, so its model cannot change",
        ));
    }
    let planned = plan(
        reg,
        &PlanOpts {
            argv_override: cur.argv_override,
            agent: cur.agent,
            build: Some(cur.build),
            route: Some(id.to_string()),
            cwd: cur.cwd,
            session: Some(cur.session),
            ..PlanOpts::default()
        },
        gateway,
    )
    .map_err(|e| Refusal::Bad(format!("{e:#}")))?;
    if planned.manifest.route_required || planned.auth != cur.auth {
        return Err(needs_new(
            "that route is a gateway route or runs on another credential",
        ));
    }
    let Some(value) = planned.switch_value() else {
        return Err(needs_new("that route cannot be switched to in place"));
    };
    if now == id {
        return Ok(Switch::Same);
    }
    Ok(Switch::To {
        value,
        to: SwitchTo {
            route: id.to_string(),
            billing: planned.billing.clone(),
            expected_model: planned.expected_model.clone(),
        },
        planned: Box::new(planned),
    })
}
