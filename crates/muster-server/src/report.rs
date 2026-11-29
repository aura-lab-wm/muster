//! The documents the `muster` CLI prints, built by the same functions the `/api/v1` handlers call,
//! so a command and its endpoint cannot disagree.
//!
//! The CLI is its own process with no live sessions: what the server adds from live sessions (their
//! summaries, their `rate_limit` plan windows) is absent here, and everything else is the same.
//! The reports read the hub's status for its identity; they never call the meter.

use crate::api;
use crate::money::Tools;
use muster_core::registry::Registry;
use muster_core::{doctor, paths, plan_windows, routes};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;

/// The tool documents the reports read: the hub's status (its identity). The meter is not called.
/// The hub and Codex's own reading for its signed-in account: the sources the server's
/// `/routes` and `/money` use for plan windows (no live session in a CLI process).
fn hub_tools() -> Tools {
    let mut t = Tools::default();
    let (hub, codex) = std::thread::scope(|s| {
        let codex = s.spawn(|| plan_windows::codex_live_cached(plan_windows::CODEX_LIVE_TTL));
        (
            plan_windows::load_hub(),
            codex
                .join()
                .unwrap_or_else(|_| Err("the read stopped".into())),
        )
    });
    match hub {
        Ok(v) => t.hub = Some(v),
        Err(e) => t.hub_error = Some(e),
    }
    match codex {
        Ok(c) => t.codex_live = Some(c),
        Err(e) => t.codex_live_error = Some(e),
    }
    t
}

/// The inventory (the saved one where it still holds, see `invcache`) and the hub tools, read
/// side by side.
fn inventory_and_tools(reg: &Registry, muster_home: &Path) -> (doctor::Inventory, Tools) {
    std::thread::scope(|s| {
        let tools = s.spawn(hub_tools);
        let inv = doctor::inventory_saved(reg, muster_home);
        (inv, tools.join().unwrap_or_default())
    })
}

/// `GET /api/v1/doctor`: the checks, the saved probe sheets and each agent's sign-in state.
pub fn doctor_report(reg: &Registry, muster_home: &Path) -> Value {
    let (inv, tools) = inventory_and_tools(reg, muster_home);
    api::doctor_doc(reg, &inv, muster_home, &tools)
}

/// `GET /api/v1/fleet`: one row per agent. The gateway catalogue is read at most once, and only
/// when a last route is not one of the agent's plan routes.
pub fn fleet_report(reg: &Registry, muster_home: &Path) -> Value {
    let gw = std::cell::OnceCell::new();
    let (inv, tools) = inventory_and_tools(reg, muster_home);
    api::fleet_doc(
        reg,
        &inv,
        muster_home,
        &tools,
        &crate::recent::load(muster_home),
        &|| gw.get_or_init(routes::load_gateway).clone(),
    )
}

/// What `muster routes` lists: the gateway catalogue, the plan windows, and per agent the
/// `GET /api/v1/routes?agent=<name>&build=<build>` document.
pub struct RoutesReport {
    pub gateway: routes::Gateway,
    pub plan_windows: plan_windows::Collected,
    /// One document per agent, in registry order.
    pub agents: Vec<Value>,
}

/// `GET /api/v1/routes` for each agent (`only` = just that one). Each row is the endpoint's row;
/// the catalogue fields the endpoint leaves out (`api_base`, `cost_per_token`, `ctx`,
/// `price_note`, `source`, `upstream`, the raw `billing` as `billing_raw`) are added beside it,
/// and each agent document gets its route counts.
pub fn routes_report(
    reg: &Registry,
    only: Option<&str>,
    build: Option<&str>,
    muster_home: &Path,
) -> RoutesReport {
    let (gw, (inv, tools)) = std::thread::scope(|s| {
        let gw = s.spawn(routes::load_gateway);
        let rest = inventory_and_tools(reg, muster_home);
        (gw.join().unwrap_or_default(), rest)
    });
    let home = paths::home();
    // the windows `/money` reports, from the same collection (no live session here)
    let pw = plan_windows::collect(&plan_windows::Inputs {
        live: Vec::new(),
        hub: match &tools.hub {
            Some(h) => Ok(h),
            None => Err(tools.hub_error.as_deref()),
        },
        codex_live: match &tools.codex_live {
            Some(c) => Ok(c),
            None => Err(tools.codex_live_error.as_deref()),
        },
        disk_home: Some(&home),
        now: plan_windows::unix_now(),
    });
    let none = routes::Gateway::default();
    let agents = reg
        .agents
        .iter()
        .filter(|m| only.is_none_or(|a| a == m.name))
        .map(|m| {
            let mut doc = api::routes_doc(m, build, muster_home, &tools, &pw.windows, &inv, &gw);
            let live = routes::routes_live(
                m,
                &(if m.gateway { &gw } else { &none }).models,
                muster_home,
            );
            let by_id: BTreeMap<&str, &routes::Route> =
                live.routes.iter().map(|r| (r.id.as_str(), r)).collect();
            let rows = doc["routes"]
                .as_array_mut()
                .map(std::mem::take)
                .unwrap_or_default();
            let count = |k: &str| rows.iter().filter(|r| r["kind"] == k).count();
            doc["route_count"] = json!(rows.len());
            doc["plan_routes"] = json!(count("plan"));
            doc["gateway_routes"] = json!(count("gateway"));
            doc["routes"] = Value::Array(
                rows.into_iter()
                    .map(|row| {
                        let r = by_id.get(row["id"].as_str().unwrap_or("")).copied();
                        with_catalogue(row, r)
                    })
                    .collect(),
            );
            doc
        })
        .collect();
    RoutesReport {
        gateway: gw,
        plan_windows: pw,
        agents,
    }
}

/// The endpoint's row with the catalogue fields it leaves out added; the endpoint's values win.
fn with_catalogue(row: Value, route: Option<&routes::Route>) -> Value {
    let Some(r) = route else {
        return row;
    };
    let mut out = r.to_json();
    out["billing_raw"] = json!(r.billing);
    if let (Some(o), Value::Object(api_row)) = (out.as_object_mut(), row) {
        o.extend(api_row);
    }
    out
}

/// The registry the CLI reads records with: the built-in manifests plus the overlay in
/// `muster_home`, as `muster web` uses them.
fn cli_registry(muster_home: &Path) -> Registry {
    Registry::load_from(muster_home)
        .or_else(|_| Registry::builtin())
        .unwrap_or_else(|_| Registry::from_manifests(vec![]))
}

/// `GET /api/v1/sessions` for every recorded session, keyed by id (the CLI has no live sessions).
pub fn session_summaries(muster_home: &Path) -> BTreeMap<String, Value> {
    crate::recent::load(muster_home)
        .iter()
        .map(|(id, r)| {
            (
                id.clone(),
                crate::recent::summary(&cli_registry(muster_home), muster_home, id, r),
            )
        })
        .collect()
}

/// `GET /api/v1/sessions/{id}` of a recorded session.
pub fn session_detail(muster_home: &Path, id: &str) -> Option<Value> {
    crate::recent::load(muster_home)
        .get(id)
        .map(|r| api::recorded_detail(&cli_registry(muster_home), muster_home, id, r))
}

/// `GET /api/v1/sessions/{id}/context` of a recorded session.
pub fn session_context(reg: &Registry, muster_home: &Path, id: &str) -> Option<Value> {
    crate::context::stored(reg, muster_home, &muster_core::paths::home(), id)
}

/// Follows a session's context as its transcript grows (`muster sessions context <id> --watch`).
pub use crate::context::Watch as ContextWatch;

/// `GET /api/v1/sessions/{id}/changes` of a recorded session.
pub fn session_changes(muster_home: &Path, id: &str) -> Result<Value, String> {
    let cwd = api::recorded_cwd(muster_home, id).ok_or("no such session")?;
    api::changes_doc(&cwd, id)
}

/// `GET /api/v1/sessions/{id}/diff?turn=<turn>&path=<path>` of a recorded session.
pub fn session_diff(muster_home: &Path, id: &str, turn: u32, path: &str) -> Result<Value, String> {
    let cwd = api::recorded_cwd(muster_home, id).ok_or("no such session")?;
    api::diff_doc(&cwd, id, turn, path).map_err(|e| match e {
        api::DiffErr::NoTurn => "no finished turn with that number".to_string(),
        api::DiffErr::Snapshots(e) | api::DiffErr::Path(e) => e,
    })
}
