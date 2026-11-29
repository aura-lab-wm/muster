//! The REST handlers under `/api/v1`.

use crate::live::{self, detail, lock, map_billing, Current, Live, Meta, FAILED, MAX_QUEUED, OPEN};
use crate::util::{bad, conflict, err, not_found, now_rfc3339, now_secs, parse_rfc3339, ApiResult};
use crate::{recent, AppState};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::Json;
use muster_core::event::{Event, PermKind};
use muster_core::manifest::Manifest;
use muster_core::{doctor, plan_windows, routes, sanitize, snapshot, transcript, turnlog};
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts};
use muster_drivers::Command;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

type St = State<Arc<AppState>>;

const MAX_TEXT: usize = 200_000;

pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Response> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
}

pub async fn bootstrap(State(st): St) -> ApiResult {
    let cwd = st.cwd_default.clone();
    let source = st.clone();
    let (branch, folder, projects) = blocking(move || {
        (
            crate::util::git_branch(&cwd),
            recent::default_folder(&source.records(), &muster_core::paths::home()),
            muster_core::projects::list(&source.home).unwrap_or_default(),
        )
    })
    .await?;
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "port": st.port,
        "home": st.home.to_string_lossy(),
        "cwd_default": st.cwd_default.to_string_lossy(),
        "default_folder": folder.to_string_lossy(),
        "branch": branch,
        "theme": "system",
        "projects": projects,
    })))
}

#[derive(Deserialize)]
pub struct AddProjectBody {
    path: String,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
pub struct RemoveProjectBody {
    path: String,
}

pub async fn projects_list(State(st): St) -> ApiResult {
    let home = st.home.clone();
    let projects = blocking(move || muster_core::projects::list(&home))
        .await?
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    Ok(Json(json!({ "projects": projects })))
}

pub async fn projects_add(State(st): St, Json(body): Json<AddProjectBody>) -> ApiResult {
    let home = st.home.clone();
    let (project, projects) = blocking(move || {
        let project =
            muster_core::projects::add(&home, &body.path, body.name.as_deref()).map_err(bad)?;
        let projects = muster_core::projects::list(&home)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok::<_, Response>((project, projects))
    })
    .await??;
    st.broadcast(&json!({ "type": "projects_changed" }));
    Ok(Json(json!({
        "project": project,
        "projects": projects,
    })))
}

pub async fn projects_remove(State(st): St, Json(body): Json<RemoveProjectBody>) -> ApiResult {
    let home = st.home.clone();
    let (removed, projects) = blocking(move || {
        let removed = muster_core::projects::remove(&home, &body.path).map_err(bad)?;
        let projects = muster_core::projects::list(&home)
            .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, e))?;
        Ok::<_, Response>((removed, projects))
    })
    .await??;
    if removed {
        st.broadcast(&json!({ "type": "projects_changed" }));
    }
    Ok(Json(json!({
        "removed": removed,
        "projects": projects,
    })))
}

pub async fn agents(State(st): St) -> ApiResult {
    let v = blocking(move || doctor::agents_json(&st.inventory())).await?;
    Ok(Json(v["agents"].clone()))
}

#[derive(Deserialize)]
pub struct DoctorQ {
    /// "Run the check again": read each ACP agent's model list again before answering.
    #[serde(default, deserialize_with = "flag")]
    refresh: bool,
}

/// A query flag: `true`/`1` and `false`/`0` (the page used to send `1`).
fn flag<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    match String::deserialize(d)?.as_str() {
        "true" | "1" => Ok(true),
        "false" | "0" | "" => Ok(false),
        other => Err(serde::de::Error::custom(format!(
            "expected true or false, got {other:?}"
        ))),
    }
}

pub async fn doctor(State(st): St, Query(q): Query<DoctorQ>) -> ApiResult {
    let v = blocking(move || {
        // "Run the check again" reads the inventory now too (an agent installed since the last
        // read shows up), beside the model lists
        let inv = if q.refresh {
            std::thread::scope(|s| {
                let inv = s.spawn(|| st.reload_inventory());
                let _ = muster_core::probe::refresh_catalogues(
                    &st.reg,
                    None,
                    &muster_core::probe::ProbeOpts::default(),
                );
                inv.join().unwrap_or_else(|_| st.inventory())
            })
        } else {
            st.inventory()
        };
        doctor_doc(&st.reg, &inv, &st.home, &crate::money::cached_tools(&st))
    })
    .await?;
    Ok(Json(v))
}

/// The `/doctor` document: the checks, the saved probe sheets and each agent's sign-in state.
/// `muster doctor` prints the same document (see `report.rs`).
pub(crate) fn doctor_doc(
    reg: &muster_core::registry::Registry,
    inv: &doctor::Inventory,
    muster_home: &FsPath,
    tools: &crate::money::Tools,
) -> Value {
    let mut v = doctor::doctor_json(reg, inv);
    v["probes"] = probes(muster_home, reg);
    // each agent's sign-in state: a fix line when it is not signed in or has no licence. A sign-in
    // the local files cannot show (`unknown`) fails nothing: the agent stays ready to start.
    let hub_who = tools
        .hub
        .as_ref()
        .and_then(muster_core::accounts::hub_identity);
    let env = muster_core::accounts::Env::from_process();
    for a in v["agents"].as_array_mut().into_iter().flatten() {
        let Some(m) = a["name"].as_str().and_then(|n| reg.get(n)) else {
            continue;
        };
        let l = muster_core::accounts::resolve_state(
            m,
            None,
            &muster_core::paths::home(),
            muster_home,
            &env,
            hub_who.as_ref(),
        );
        a["account"] = l.to_json();
        if a["ready"] == true && matches!(l.state, "not_signed_in" | "no_licence") {
            a["headline"] = json!(if l.state == "no_licence" {
                "No licence"
            } else {
                "Not signed in"
            });
            a["fix"] = json!(l.fix);
            a["ready"] = json!(false);
        }
    }
    let ready = v["agents"]
        .as_array()
        .map_or(0, |x| x.iter().filter(|a| a["ready"] == true).count());
    let total = v["agents"].as_array().map_or(0, Vec::len);
    if v["summary"].is_object() {
        v["summary"]["ready"] = json!(ready);
        v["summary"]["need_attention"] = json!(total - ready);
    }
    v
}

/// The saved probe sheets (`muster probe` writes `<home>/probe/<agent>.json`), newest first. A sheet
/// of an agent muster no longer runs (one dropped from the registry) stays on disk but is not shown.
fn probes(home: &FsPath, reg: &muster_core::registry::Registry) -> Value {
    let mut out: Vec<(std::time::SystemTime, Value)> = Vec::new();
    for e in std::fs::read_dir(home.join("probe"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|x| x.to_str()).map(str::to_string) else {
            continue;
        };
        // a sheet is small; refuse anything big rather than read it
        if e.metadata().map(|m| m.len() > 2_000_000).unwrap_or(true) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&p) else {
            continue;
        };
        let Ok(sheet) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let mtime = e
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        let sheet = muster_core::probe::sanitize_sheet(&sheet);
        if reg.get(sheet["agent"].as_str().unwrap_or(&stem)).is_none() {
            continue;
        }
        out.push((
            mtime,
            json!({"agent": sheet["agent"].as_str().unwrap_or(&stem), "at": sheet["probed_at"], "sheet": sheet}),
        ));
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.0));
    Value::Array(out.into_iter().map(|x| x.1).collect())
}

#[derive(Deserialize)]
pub struct RoutesQ {
    agent: Option<String>,
    /// The build whose account the plan use is read for; the agent's first build when absent.
    build: Option<String>,
}

pub async fn routes(State(st): St, Query(q): Query<RoutesQ>) -> ApiResult {
    let Some(name) = q.agent else {
        return Err(bad("agent is required"));
    };
    let build_q = q.build;
    blocking(move || {
        let windows = crate::money::route_windows(&st);
        let m = st.reg.get(&name).ok_or_else(|| {
            not_found(format!(
                "unknown agent {}",
                sanitize::clean_trunc(&name, 40)
            ))
        })?;
        let gw = if m.gateway {
            st.gateway()
        } else {
            Default::default()
        };
        let tools = crate::money::cached_tools(&st);
        Ok(Json(routes_doc(
            m,
            build_q.as_deref(),
            &st.home,
            &tools,
            &windows,
            &st.inventory(),
            &gw,
        )))
    })
    .await?
}

/// The `/routes` document of one agent: every route with its health, price and plan use, and the
/// account a launch of `build` (else the agent's first build) would use. `muster routes` prints the
/// same rows (see `report.rs`). `windows` are the plan windows `/money` reports.
pub(crate) fn routes_doc(
    m: &Manifest,
    build: Option<&str>,
    muster_home: &FsPath,
    tools: &crate::money::Tools,
    windows: &[Value],
    inv: &doctor::Inventory,
    gw: &routes::Gateway,
) -> Value {
    {
        // the account a launch of this agent's build (else its first) would use
        let hub_who = tools
            .hub
            .as_ref()
            .and_then(muster_core::accounts::hub_identity);
        let launch = muster_core::accounts::resolve_state(
            m,
            build,
            &muster_core::paths::home(),
            muster_home,
            &muster_core::accounts::Env::from_process(),
            hub_who.as_ref(),
        );
        let sel = launch.sel();
        let installed = inv.infos.iter().any(|i| i.name == m.name && i.installed);
        let none = routes::Gateway::default();
        let gw = if m.gateway { gw } else { &none };
        let launcher = routes::locate_rocco_agents().is_some();
        let r = routes::routes_live(m, &gw.models, muster_home);
        let list: Vec<Value> = r
            .routes
            .iter()
            .map(|x| {
                let gateway = x.kind == "gateway";
                let billing = map_billing(&x.billing, x.group.as_deref());
                let (health, note) = if !installed {
                    ("down", format!("{} is not installed", m.display))
                } else if gateway && !launcher && !m.route_required {
                    (
                        "down",
                        "rocco-agents not found; a gateway route needs it".into(),
                    )
                } else if gateway
                    && !m.route_required
                    && !muster_drivers::launch::LAUNCHER_AGENTS.contains(&m.name.as_str())
                {
                    (
                        "down",
                        format!("rocco-agents exec cannot launch {} on a gateway route", m.name),
                    )
                } else if let Some(why) = gateway_refusal(&x.id, gateway, &gw.unpriced) {
                    ("down", why)
                } else if let (false, Some(h)) = (gateway, plan_login_health(&launch)) {
                    h
                } else if matches!(billing, "gpu" | "local") {
                    ("cold", "not probed; a local model may need loading".into())
                } else {
                    ("ok", x.price_note().unwrap_or_default())
                };
                let price = route_price(x, billing);
                // the meter's confirmed rate (what spend.jsonl charges) when it has one
                let price_source = price.as_ref().map(|_| match gw.meter_prices.get(&x.id) {
                    Some(p) if p.source.is_empty() => "meter".to_string(),
                    Some(p) => format!("meter ({})", p.source),
                    None => "gateway catalogue".to_string(),
                });
                // plan use comes from the shared plan-window code, the same as `muster routes`
                let (plan_use, limit) = match plan_windows::route_plan_use(x, windows, plan_windows::unix_now(), Some(&sel)) {
                    Some((t, l)) => (Some(t), l),
                    None => (None, None),
                };
                json!({
                    "id": x.id, "label": x.label, "model": x.model, "where": x.where_, "group": x.group,
                    "where_note": x.where_note, "limit": limit,
                    "billing": billing, "price": price, "price_source": price_source,
                    "plan_use": plan_use,
                    "context": x.ctx, "health": health, "note": note,
                    "kind": x.kind, "vision": x.vision, "reasoning": x.reasoning,
                })
            })
            .collect();
        json!({
            "agent": m.name, "display": m.display, "installed": installed,
            "disabled": null, "routes": list, "account": launch.to_json(),
            "gateway": {"models": gw.models.len(), "error": gw.error},
            "banned_routes_dropped": r.banned_dropped,
        })
    }
}

/// A plan route runs on the agent's own login. After a real start of this account was refused,
/// the route is not answering (until the check is run again, or the login changes); before that
/// the fix line is only a warning. `None` when the login raises nothing.
pub(crate) fn plan_login_health(
    launch: &muster_core::accounts::Launch,
) -> Option<(&'static str, String)> {
    let fix = launch.fix.as_deref()?;
    Some(if launch.confirmed_failure {
        // The Doctor check re-reads ACP agents without a prompt. These three are not re-read
        // (that would spend plan use), so their failure ends when their login files change.
        if matches!(launch.agent.as_str(), "claude" | "codex" | "dsh") {
            (
                "down",
                format!("{fix}. Sign in again; this clears when its login changes."),
            )
        } else {
            ("down", retry_note(fix))
        }
    } else {
        ("ok", fix.to_string())
    })
}

/// The plain reason of an unavailable route, and the way back: Doctor's "Run the check again".
pub(crate) fn retry_note(fix: &str) -> String {
    format!("{fix}. After you fix it, use Run the check again in Doctor.")
}

/// Why the operator's gateway will refuse a route, when it is known ahead of the first message:
/// its spend guard answers HTTP 402 to a model without a confirmed price. `None` for a route the
/// gateway will serve. Read-only: muster never sets a price.
pub(crate) fn gateway_refusal(
    id: &str,
    gateway: bool,
    unpriced: &std::collections::BTreeSet<String>,
) -> Option<String> {
    (gateway && unpriced.contains(id)).then(|| {
        format!(
            "Your gateway refuses it: no confirmed price; set one with llm-quota price {id} <in $/1M> <out $/1M>"
        )
    })
}

/// The price a route shows: a rate only for a route that has one. An unpriced route (Ollama
/// cloud lists a cost of 0.0 for a service that bills per token) has none, so `0.0` never reads
/// as a price.
fn route_price(x: &routes::Route, billing: &str) -> Option<Value> {
    let (i, o, _) = x.cost_per_token.filter(|_| billing != "unpriced")?;
    (i.is_some() || o.is_some())
        .then(|| json!({"in_per_m": i.map(|v| v * 1e6), "out_per_m": o.map(|v| v * 1e6)}))
}

#[cfg(test)]
mod route_tests {
    use muster_core::accounts::Launch;

    #[test]
    fn a_saved_sheet_of_an_agent_muster_no_longer_runs_is_not_listed() {
        // Gemini CLI was dropped from the registry; its old sheet stays on disk but is not shown
        let h = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(h.path().join("probe")).unwrap();
        for a in ["gemini", "agy"] {
            std::fs::write(
                h.path().join(format!("probe/{a}.json")),
                serde_json::json!({"agent": a, "driver": "acp"}).to_string(),
            )
            .unwrap();
        }
        let reg = muster_core::registry::Registry::builtin().unwrap();
        let out = super::probes(h.path(), &reg);
        let agents: Vec<_> = out
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["agent"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(agents, ["agy"]);
    }

    #[test]
    fn a_saved_sheet_from_older_code_is_masked_when_it_is_read() {
        // a sheet written before the persistence boundary masked everything: its errors echo credentials
        let h = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(h.path().join("probe")).unwrap();
        std::fs::write(
            h.path().join("probe/agy.json"),
            serde_json::json!({
                "agent": "agy",
                "error": "initialize failed: Cookie: session=FAKE-COOKIE-123; Authorization: Bearer FAKE-BEARER-456",
                "models_offered_error": "{\"refreshToken\": \"FAKE-REFRESH-789\"}",
                "detail": {"refresh_token": "FAKE-REFRESH-000", "list": ["x-api-key: FAKE-KEY-111"]}
            })
            .to_string(),
        )
        .unwrap();
        let reg = muster_core::registry::Registry::builtin().unwrap();
        let out = super::probes(h.path(), &reg).to_string();
        assert!(
            out.contains("\"agent\":\"agy\""),
            "the sheet is listed: {out}"
        );
        for s in [
            "FAKE-COOKIE-123",
            "FAKE-BEARER-456",
            "FAKE-REFRESH-789",
            "FAKE-REFRESH-000",
            "FAKE-KEY-111",
        ] {
            assert!(!out.contains(s), "{s} reached the API: {out}");
        }
    }

    #[test]
    fn a_gateway_launch_captures_no_plan_account() {
        use muster_core::accounts::{AuthSource, Env};
        use muster_drivers::launch::{plan, PlanOpts};
        let h = tempfile::tempdir().unwrap();
        std::fs::write(
            h.path().join(".claude.json"),
            r#"{"oauthAccount":{"emailAddress":"a@example.test"}}"#,
        )
        .unwrap();
        let reg = muster_core::registry::Registry::builtin().unwrap();
        let claude = reg.get("claude").unwrap();
        // every shipped plan route (Claude's are billed `subscription`) keeps the local account
        for r in &claude.plan_routes {
            let o = PlanOpts {
                agent: "claude".into(),
                route: Some(r.id.clone()),
                cwd: h.path().to_path_buf(),
                argv_override: Some(vec!["true".into()]),
                ..PlanOpts::default()
            };
            let p = plan(&reg, &o, muster_core::routes::Gateway::default).unwrap();
            let l = super::captured_launch(&p, h.path(), &Env::default(), None);
            let a = muster_core::accounts::Identity::new(
                Some("a@example.test".into()),
                None,
                None,
                None,
                None,
            )
            .map(|i| i.key());
            assert_eq!(l.key(), a, "route {} ({})", r.id, r.billing);
        }
        // a gateway launch has none, whatever its billing label says, so its Money panel is never
        // matched to that account's plan
        let mut p = plan(
            &reg,
            &PlanOpts {
                agent: "claude".into(),
                route: Some(claude.plan_routes[0].id.clone()),
                cwd: h.path().to_path_buf(),
                argv_override: Some(vec!["true".into()]),
                ..PlanOpts::default()
            },
            muster_core::routes::Gateway::default,
        )
        .unwrap();
        p.auth = AuthSource::GatewayKey;
        for b in ["plan", "subscription", "metered", "free"] {
            p.billing = b.into();
            let l = super::captured_launch(&p, h.path(), &Env::default(), None);
            assert_eq!((l.key(), l.kind), (None, "api_key"), "{b}");
        }
    }

    #[test]
    fn the_doctor_query_the_page_sends_parses() {
        let q = |u: &str| {
            axum::extract::Query::<super::DoctorQ>::try_from_uri(&u.parse().unwrap())
                .map(|q| q.0.refresh)
        };
        assert_eq!(q("/api/v1/doctor?refresh=true").ok(), Some(true));
        assert_eq!(q("/api/v1/doctor?refresh=1").ok(), Some(true));
        assert_eq!(q("/api/v1/doctor?refresh=false").ok(), Some(false));
        assert_eq!(q("/api/v1/doctor?refresh=0").ok(), Some(false));
        assert_eq!(q("/api/v1/doctor").ok(), Some(false));
        assert!(q("/api/v1/doctor?refresh=maybe").is_err());
    }

    fn launch(confirmed: bool, fix: Option<&str>) -> Launch {
        Launch {
            agent: "k".into(),
            build: "b".into(),
            provider: "p".into(),
            kind: "account",
            identity: None,
            key_label: None,
            source: String::new(),
            note: String::new(),
            state: "not_signed_in",
            state_reason: String::new(),
            fix: fix.map(str::to_string),
            confirmed_failure: confirmed,
        }
    }

    #[test]
    fn a_confirmed_login_failure_makes_the_plan_route_unavailable_with_a_retry_path() {
        let fix = "Kimi Code is not signed in: run `kimi login`";
        let (h, note) = super::plan_login_health(&launch(true, Some(fix))).unwrap();
        assert_eq!(h, "down");
        assert!(
            note.starts_with(fix) && note.contains("Run the check again"),
            "{note}"
        );
        // a guess from local files is only a warning
        assert_eq!(
            super::plan_login_health(&launch(false, Some(fix)))
                .unwrap()
                .0,
            "ok"
        );
        assert!(super::plan_login_health(&launch(true, None)).is_none());
    }

    #[test]
    fn a_login_failure_the_doctor_check_cannot_clear_does_not_point_at_the_doctor() {
        // Claude, Codex and DSH are not re-read by "Run the check again" (that would send a
        // prompt); their failure clears when the login files change
        for agent in ["claude", "codex", "dsh"] {
            let mut l = launch(true, Some("X is not signed in: run `x login`"));
            l.agent = agent.into();
            let (h, note) = super::plan_login_health(&l).unwrap();
            assert_eq!(h, "down");
            assert!(!note.contains("Run the check again"), "{agent}: {note}");
            assert!(
                note.contains("Sign in") && note.contains("login changes"),
                "{agent}: {note}"
            );
        }
        // every other agent is re-read by the Doctor check, and says so
        let (_, note) = super::plan_login_health(&launch(true, Some("K"))).unwrap();
        assert!(note.contains("Run the check again"), "{note}");
    }

    #[test]
    fn a_gateway_route_the_spend_guard_refuses_is_not_answering() {
        let un = muster_core::routes::parse_unpriced(
            "claude-abliteration-base   in $1  out $3 /1M  cache-read x0.1  (meter.mjs, confirmed)\n\
             glm-5.2:cloud              UNPRICED — llm-quota price glm-5.2:cloud <in $/1M> <out $/1M>\n",
        );
        assert_eq!(un.len(), 1);
        let why = super::gateway_refusal("glm-5.2:cloud", true, &un).expect("refused");
        assert!(
            why.starts_with("Your gateway refuses it: no confirmed price"),
            "{why}"
        );
        assert!(why.contains("llm-quota price glm-5.2:cloud"), "{why}");
        assert!(super::gateway_refusal("claude-abliteration-base", true, &un).is_none());
        assert!(super::gateway_refusal("glm-5.2:cloud", false, &un).is_none());
    }

    use super::*;
    use muster_core::routes::{CostPerToken, GatewayModel};

    fn model(billing: &str, cost: f64) -> GatewayModel {
        GatewayModel {
            id: "glm-5.2:cloud".into(),
            group: "Ollama cloud".into(),
            label: "x".into(),
            ctx: 1,
            vision: false,
            reasoning: false,
            cost_per_token: CostPerToken {
                input: Some(cost),
                out: Some(cost),
                cache_read: None,
            },
            billing: billing.into(),
            api_base: "x".into(),
            upstream: "ollama/glm".into(),
        }
    }

    #[test]
    fn ollama_cloud_is_unpriced_with_no_price_and_a_note_while_real_free_stays_free() {
        let reg = muster_core::registry::Registry::builtin().unwrap();
        let r = routes::routes_for(
            reg.get("claude").unwrap(),
            &[
                model("cloud", 0.0),
                model("free", 0.0),
                model("metered", 4e-8),
            ],
        );
        let by = |b: &str| r.routes.iter().find(|x| x.billing == b).unwrap();
        let cloud = by("cloud");
        let class = map_billing(&cloud.billing, cloud.group.as_deref());
        assert_eq!(class, "unpriced");
        assert_eq!(route_price(cloud, class), None);
        assert!(cloud.price_note().unwrap().contains("bills per token"));
        let free = by("free");
        assert_eq!(map_billing(&free.billing, free.group.as_deref()), "free");
        let m = by("metered");
        assert_eq!(route_price(m, "metered").unwrap()["in_per_m"], 0.04);
    }
}

/// `GET /api/v1/accounts`: which account a launch of every agent build would use, and the hub's
/// accounts. Identity fields only; see `muster_core::accounts`.
pub async fn accounts(State(st): St) -> ApiResult {
    blocking(move || {
        let t = crate::money::cached_tools(&st);
        let status = t
            .hub
            .as_ref()
            .ok_or(t.hub_error.as_deref().unwrap_or("not read"));
        let list = t
            .hub_accounts
            .as_ref()
            .ok_or(t.hub_accounts_error.as_deref().unwrap_or("not read"));
        Json(muster_core::accounts::document(
            &st.reg.agents,
            &muster_core::paths::home(),
            &st.home,
            &muster_core::accounts::Env::from_process(),
            status,
            list,
        ))
    })
    .await
}

pub async fn fleet(State(st): St) -> ApiResult {
    blocking(move || {
        let tools = crate::money::cached_tools(&st);
        Json(fleet_doc(
            &st.reg,
            &st.inventory(),
            &st.home,
            &tools,
            &st.records(),
            &|| st.gateway(),
        ))
    })
    .await
}

/// The `/fleet` rows: one per agent with its account, its last route and its sessions this week.
/// `gateway` is read only when a last route is not a plan route. `muster fleet` prints the same rows.
pub(crate) fn fleet_doc(
    reg: &muster_core::registry::Registry,
    inv: &doctor::Inventory,
    muster_home: &FsPath,
    tools: &crate::money::Tools,
    rec: &std::collections::BTreeMap<String, recent::Rec>,
    gateway: &dyn Fn() -> routes::Gateway,
) -> Value {
    {
        let hub_who = tools
            .hub
            .as_ref()
            .and_then(muster_core::accounts::hub_identity);
        let acct_env = muster_core::accounts::Env::from_process();
        let week_ago = now_secs().saturating_sub(7 * 86400);
        let rows: Vec<Value> = reg
            .agents
            .iter()
            .zip(&inv.infos)
            .map(|(m, i)| {
                let mine: Vec<&recent::Rec> = rec
                    .values()
                    .filter(|r| r.launch["agent"] == json!(m.name))
                    .collect();
                let n7 = mine
                    .iter()
                    .filter(|r| {
                        r.launch["start"]
                            .as_str()
                            .and_then(parse_rfc3339)
                            .is_some_and(|t| t >= week_ago)
                    })
                    .count();
                let last = mine
                    .iter()
                    .max_by(|a, b| a.launch["start"].as_str().cmp(&b.launch["start"].as_str()));
                let (health, why) = if !i.installed {
                    ("down", Some("not installed".to_string()))
                } else {
                    ("ok", None)
                };
                let patch = inv.patch.by_agent.get(&m.name);
                let last_route = last.and_then(|r| r.launch["route"].as_str());
                let last_label = last_route.map(|id| {
                    let pick = |rs: Vec<routes::Route>| rs.into_iter().find(|r| r.id == id);
                    pick(routes::routes_live(m, &[], muster_home).routes)
                        .or_else(|| m.gateway.then(|| pick(routes::routes_live(m, &gateway().models, muster_home).routes)).flatten())
                        .map(|r| format!("{} · {}", r.model, r.where_.strip_suffix(" plan").unwrap_or(&r.where_)))
                        .unwrap_or_else(|| sanitize::clean_trunc(id, 60))
                });
                let (health_label, health_short) = fleet_health(i.installed, why.as_deref());
                json!({
                    "agent": m.name, "display": m.display, "version": i.version, "driver": i.driver,
                    "account": muster_core::accounts::resolve_state(m, None, &muster_core::paths::home(), muster_home, &acct_env, hub_who.as_ref()).to_json(),
                    "last_route_label": last_label, "health_label": health_label, "health_short": health_short,
                    "builds": i.builds.iter().filter_map(|b| b["name"].as_str()).collect::<Vec<_>>(), "builds_info": i.builds, "patch_state": patch.map(|p| p.state.clone()),
                    "patch_drift": patch.and_then(|p| p.drift.clone()),
                    "sessions_7d": n7, "last_route": last.and_then(|r| r.launch["route"].as_str()),
                    "last_started_at": last.map(|r| r.launch["start"].clone()),
                    "health": health, "health_reason": why,
                })
            })
            .collect();
        Value::Array(rows)
    }
}

/// The short status word and one short reason for a Fleet row; the full text stays in `health_reason`.
fn fleet_health(installed: bool, why: Option<&str>) -> (&'static str, Option<String>) {
    match (installed, why) {
        (false, _) => ("Not installed", Some("Install it to use it".into())),
        (true, None) => ("Ready", None),
        (true, Some(w)) => {
            let short = sanitize::clean_trunc(w.split(';').next().unwrap_or(w), 60);
            ("Blocked", Some(short))
        }
    }
}

pub async fn sessions(State(st): St) -> ApiResult {
    let st2 = st.clone();
    blocking(move || st2.refresh_recent()).await?;
    Ok(Json(Value::Array(st.sessions_list())))
}

fn get_live(st: &AppState, id: &str) -> Result<Arc<Live>, Response> {
    st.live(id)
        .ok_or_else(|| not_found(format!("no live session {}", sanitize::clean_trunc(id, 60))))
}

pub async fn session_detail(State(st): St, Path(id): Path<String>) -> ApiResult {
    if let Some(l) = st.live(&id) {
        let mut v = detail(&l.meta, &lock(&l.state));
        let cwd = PathBuf::from(l.meta.cwd.clone());
        let home = st.home.clone();
        let (branch, recorded) = blocking(move || {
            (
                crate::util::git_branch(&cwd),
                transcript::exists(&home, &id),
            )
        })
        .await?;
        v["branch"] = json!(branch);
        v["recorded"] = json!(recorded);
        return Ok(Json(v));
    }
    blocking(move || {
        st.records()
            .get(&id)
            .map(|r| recorded_detail(&st.reg, &st.home, &id, r))
            .map(Json)
            .ok_or_else(|| not_found("no such session"))
    })
    .await?
}

/// The detail of a session from an earlier process, from the records, with its folder's branch.
/// `muster sessions info` prints the same document.
pub(crate) fn recorded_detail(
    reg: &muster_core::registry::Registry,
    home: &FsPath,
    id: &str,
    r: &recent::Rec,
) -> Value {
    let mut v = recent::detail(reg, home, id, r);
    if let Some(c) = v["cwd"].as_str() {
        v["branch"] = json!(crate::util::git_branch(FsPath::new(c)));
    }
    v
}

/// A disk prefix and the captured live tail share sequence numbers. The tail is
/// authoritative where they overlap. Represent holes with an item whose cursor is the
/// last unavailable event, so even a one-item page can advance across a gap.
fn merge_replay(since: u64, limit: usize, disk: Vec<Value>, tail: Vec<Value>) -> Vec<Value> {
    let first_live = tail
        .first()
        .and_then(|e| e["seq"].as_u64())
        .unwrap_or(u64::MAX);
    let prefix = disk
        .into_iter()
        .take_while(|e| e["seq"].as_u64().is_some_and(|s| s < first_live))
        .filter(|e| e["type"] != "log_truncated");
    let mut cursor = since;
    let mut rows = Vec::new();
    for row in prefix.chain(tail) {
        let Some(seq) = row["seq"].as_u64().filter(|n| *n > cursor) else {
            continue;
        };
        let gap = row["type"] == "log_gap";
        let end = if gap { seq } else { seq - 1 };
        if cursor < end {
            rows.push(
                json!({"type":"log_gap","seq":end,"from":cursor+1,"to":end,"dropped":end-cursor}),
            );
        }
        if !gap && rows.len() < limit {
            rows.push(row);
        }
        if rows.len() == limit {
            break;
        }
        cursor = seq;
    }
    rows
}

#[derive(Deserialize)]
pub struct EventsQ {
    since: Option<u64>,
    limit: Option<usize>,
}

pub async fn session_events(
    State(st): St,
    Path(id): Path<String>,
    Query(q): Query<EventsQ>,
) -> ApiResult {
    let since = q.since.unwrap_or(0);
    let limit = q.limit.unwrap_or(5000).clamp(1, 20_000);
    if let Some(l) = st.live(&id) {
        let tail: Vec<Value> = {
            let state = lock(&l.state);
            state
                .log
                .iter()
                .filter(|e| e["seq"].as_u64().unwrap_or(0) > since)
                .take(limit)
                .cloned()
                .collect()
        };
        let missing = tail
            .first()
            .and_then(|r| r["seq"].as_u64())
            .is_some_and(|first| first > since.saturating_add(1));
        let home = st.home.clone();
        let (recorded, disk) = blocking(move || {
            if missing {
                let page = transcript::read(&home, &id, since, limit + 1);
                (page.is_some(), page.map(|p| p.events).unwrap_or_default())
            } else {
                (transcript::exists(&home, &id), Vec::new())
            }
        })
        .await?;
        let events = merge_replay(since, limit, disk, tail);
        let truncated = events.iter().any(|r| r["type"] == "log_gap");
        let next = events
            .last()
            .and_then(|e| e["seq"].as_u64())
            .unwrap_or(since);
        return Ok(Json(
            json!({"events": events, "next": next, "live": true, "recorded": recorded, "truncated": truncated}),
        ));
    }
    // A session from an earlier process: its events come from the transcript file, with the same
    // paging and shape as a live one. `recorded: false` = it ran before muster kept transcripts.
    let page = blocking(move || {
        // A readable transcript remains recoverable even when its launch ledger write failed.
        if let Some(page) = transcript::read(&st.home, &id, since, limit) {
            Some(Some(page))
        } else {
            st.records().contains_key(&id).then_some(None)
        }
    })
    .await?;
    match page {
        Some(Some(p)) => Ok(Json(
            json!({"events": p.events, "next": p.next, "live": false, "recorded": true, "truncated": p.truncated}),
        )),
        Some(None) => Ok(Json(
            json!({"events": [], "next": since, "live": false, "recorded": false, "truncated": false}),
        )),
        None => Err(not_found("no such session")),
    }
}

#[derive(Deserialize)]
pub struct NewSession {
    agent: String,
    build: Option<String>,
    route: Option<String>,
    cwd: Option<String>,
    permission: Option<String>,
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.trim().is_empty())
}

pub async fn create_session(State(st): St, Json(b): Json<NewSession>) -> ApiResult {
    let permission = b.permission.as_deref().unwrap_or("bypass").to_string();
    if permission != "bypass" && permission != "ask" {
        return Err(bad("permission must be \"bypass\" or \"ask\""));
    }
    // Taken before planning and given back on any failure, so concurrent creates cannot pass the cap.
    let slot = Slot::reserve(&st)?;
    let cwd = match nonempty(b.cwd) {
        Some(c) => PathBuf::from(c),
        None => st.cwd_default.clone(),
    };
    let (agent, build, route) = (b.agent, nonempty(b.build), nonempty(b.route));
    let (st2, perm2) = (st.clone(), permission.clone());
    let sid = muster_drivers::launch::new_session_id();
    muster_drivers::timing::mark(&sid, "create.recv");
    let sid2 = sid.clone();
    let planned = blocking(move || {
        let cwd = std::fs::canonicalize(&cwd)
            .ok()
            .filter(|c| c.is_dir())
            .ok_or_else(|| {
                format!(
                    "{} is not a directory",
                    sanitize::clean_trunc(&cwd.to_string_lossy(), 200)
                )
            })?;
        let st3 = st2.clone();
        plan(
            &st2.reg,
            &PlanOpts {
                argv_override: st2.argv_overrides.get(&agent).cloned(),
                agent,
                build,
                route,
                cwd,
                ask: perm2 == "ask",
                raw: false,
                session: Some(sid2),
                ..PlanOpts::default()
            },
            move || st3.gateway(),
        )
        .map_err(|e| format!("{e:#}"))
    })
    .await?
    .map_err(bad)?;
    let mut planned = planned;
    // Inject saved provider API keys from credentials.json unless already set in planned/child_env.
    for (k, v) in crate::onboarding::saved_env_vars(&st.home) {
        if !planned.spec.env.iter().any(|(ek, _)| ek == &k)
            && !st.child_env.iter().any(|(ek, _)| ek == &k)
        {
            planned.spec.env.push((k, v));
        }
    }
    planned.spec.env.extend(st.child_env.iter().cloned());
    muster_drivers::timing::mark(&sid, "create.planned");

    let m = planned.manifest.clone();
    let route = planned.spec.route.clone();
    let st3 = st.clone();
    let (label, group) = blocking(move || route_label(&st3, &m, route.as_deref())).await?;
    let id = planned.spec.session.clone();
    muster_drivers::timing::mark(&id, "create.labelled");
    // who this launch runs as, taken now and kept with the session
    let launch = {
        let (st5, planned5) = (st.clone(), planned.clone());
        blocking(move || {
            let tools = crate::money::cached_tools(&st5);
            let hub_who = tools
                .hub
                .as_ref()
                .and_then(muster_core::accounts::hub_identity);
            captured_launch(
                &planned5,
                &muster_core::paths::home(),
                &muster_core::accounts::Env::from_process(),
                hub_who.as_ref(),
            )
        })
        .await?
    };
    muster_drivers::timing::mark(&id, "create.captured");
    let meta = Meta {
        id: id.clone(),
        agent: planned.manifest.name.clone(),
        build: planned.spec.build.clone(),
        cwd: planned.spec.cwd.to_string_lossy().into_owned(),
        permission,
        started_at: now_rfc3339(),
        native_steer: planned.manifest.driver.native_steer(),
        opened: std::time::Instant::now(),
        launch: Some(launch),
        auth: planned.auth,
        compaction: crate::compact::rule(&st.reg, &planned.manifest.name, &planned.spec.build),
    };
    let cur = Current {
        route: planned.spec.route.clone(),
        label,
        billing: map_billing(&planned.billing, group.as_deref()),
    };
    let lv = Arc::new(Live::new(meta, cur));
    // the config file this child uses: its own CLAUDE_CONFIG_DIR, else the inherited one, else
    // the home folder it runs in
    let _ = lv
        .claude_config
        .set(muster_core::ctxversion::claude_config_path(
            &planned.spec.env,
            std::env::var_os("CLAUDE_CONFIG_DIR"),
            &st.claude_home,
            &planned.spec.cwd,
        ));
    {
        let mut sessions = live::lock(&st.sessions);
        if *st.shutdown.borrow() {
            return Err(conflict("the server is stopping"));
        }
        sessions.insert(id.clone(), lv.clone());
    }
    drop(slot);
    let (out_tx, rx) = mpsc::channel(1024);
    tokio::spawn(pump(st.clone(), lv.clone(), rx));
    let (home, st4) = (st.home.clone(), st.clone());
    tokio::spawn(async move {
        let r = Session::open(
            planned,
            SessionOpts {
                home,
                snapshots: true,
            },
            out_tx,
        )
        .await;
        let state = match r {
            Ok(s) => {
                *lv.session.lock().await = Some(s);
                if lv.meta.agent == "claude" {
                    // context v1: the folder's switched-off MCP servers as the session began,
                    // observed or unknown (never taken for "none")
                    let lv5 = lv.clone();
                    let k = blocking(move || crate::ctxedit::read_key(&lv5))
                        .await
                        .unwrap_or_else(|_| Err("the read did not finish".into()));
                    *lock(&lv.start_key) = Some(k);
                }
                OPEN
            }
            Err(_) => FAILED,
        };
        lock(&lv.state).opened = state;
        lv.ready.send_replace(state);
        if state == FAILED {
            finalize(&st4, &lv, false);
        }
        st4.publish_sessions();
    });
    st.publish_sessions();
    muster_drivers::timing::mark(&id, "create.replied");
    Ok(Json(json!({"id": id})))
}

/// The launch a session is captured with: the credential its planned route authenticates with,
/// not just its agent and build. A gateway route has no plan account.
fn captured_launch(
    p: &muster_drivers::launch::Planned,
    home: &FsPath,
    env: &muster_core::accounts::Env,
    hub: Option<&muster_core::accounts::Identity>,
) -> muster_core::accounts::Launch {
    muster_core::accounts::resolve_planned(&p.manifest, Some(&p.spec.build), p.auth, home, env, hub)
}

/// One of the `max_live` session slots, held while a session is being planned and started.
struct Slot(Arc<AppState>);

impl Slot {
    /// Check the cap and take a slot under the sessions lock, so two requests cannot both pass.
    fn reserve(st: &Arc<AppState>) -> Result<Slot, Response> {
        use std::sync::atomic::Ordering;
        let mut m = live::lock(&st.sessions);
        let used = |m: &std::collections::BTreeMap<String, Arc<Live>>| {
            m.len() + st.reserved.load(Ordering::SeqCst)
        };
        if used(&m) >= st.max_live {
            prune_closed_in(&mut m);
        }
        if used(&m) >= st.max_live {
            return Err(conflict(format!(
                "{} sessions are live; close one first",
                st.max_live
            )));
        }
        st.reserved.fetch_add(1, Ordering::SeqCst);
        Ok(Slot(st.clone()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0
            .reserved
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

fn prune_closed_in(m: &mut std::collections::BTreeMap<String, Arc<Live>>) {
    let dead: Vec<String> = m
        .iter()
        .filter(|(_, l)| l.finalization.get().is_some_and(|r| r.borrow().is_some()))
        .map(|(k, _)| k.clone())
        .collect();
    for k in dead {
        m.remove(&k);
    }
}

fn route_label(st: &AppState, m: &Manifest, route: Option<&str>) -> (String, Option<String>) {
    let Some(id) = route else {
        return (format!("{} · default", m.display), None);
    };
    let pick = |rs: Vec<routes::Route>| rs.into_iter().find(|r| r.id == id);
    let found = pick(routes::routes_live(m, &[], &st.home).routes).or_else(|| {
        m.gateway
            .then(|| pick(routes::routes_live(m, &st.gateway().models, &st.home).routes))
            .flatten()
    });
    match found {
        Some(r) => (r.label, r.group),
        None => (format!("{} · {id}", m.display), None),
    }
}

/// Fold one event into the session's log, send it over the WebSocket and push the summaries when
/// they changed. The event arrives numbered by the session's stream (the same number is in
/// `events.jsonl`), already masked, and includes the "You" lines and notices muster itself adds.
fn ingest(st: &AppState, lv: &Live, ev: &Event) {
    let (msg, changed) = {
        let mut s = lock(&lv.state);
        let before = live::summary(&lv.meta, &s);
        let mut row = s.apply(ev);
        let seq = row["seq"].clone();
        let mut plain = row.clone();
        if let Some(o) = plain.as_object_mut() {
            o.remove("seq");
        }
        let msg = json!({"type": "event", "session": lv.meta.id, "seq": seq, "event": plain});
        if let Some(o) = row.as_object_mut() {
            o.insert("seq".into(), seq);
        }
        s.push_log(row);
        let changed = before != live::summary(&lv.meta, &s);
        (msg, changed)
    };
    st.broadcast(&msg);
    if changed {
        st.publish_sessions();
    }
}

/// Drains one session's events into its log and the WebSocket.
async fn pump(st: Arc<AppState>, lv: Arc<Live>, mut rx: mpsc::Receiver<Event>) {
    // the session's context view goes to the WebSocket as it changes (context.rs, `Pusher`); what
    // the agent loads by itself is read on a blocking thread, never here
    let mut ctx = crate::context::Pusher::default();
    ctx.derive(&st, &lv);
    loop {
        let due = ctx.due();
        tokio::select! {
            ev = rx.recv() => match ev {
                Some(ev) => {
                    ingest(&st, &lv, &ev);
                    // a restart's first init confirms the conversation it resumed
                    crate::ctxedit::on_event(&st, &lv, &ev);
                    ctx.note(&st, &lv);
                    // A restart on probation withholds its exit until the driver confirms it.
                    if matches!(ev.body, muster_core::event::Body::Exited { .. }) {
                        finalize(&st, &lv, false);
                    }
                }
                None => break,
            },
            _ = async {
                match due {
                    Some(d) => tokio::time::sleep_until(d.into()).await,
                    None => std::future::pending::<()>().await,
                }
            } => ctx.fire(&st, &lv),
            _ = ctx.landed() => ctx.derived_landed(&st, &lv),
        }
    }
    {
        let mut s = lock(&lv.state);
        if s.opened == OPEN && !s.closed {
            s.exited = true;
            s.active = false;
        }
    }
    lv.drained.send_replace(true);
    // the session ended: `live` changed
    ctx.fire(&st, &lv);
    let st2 = st.clone();
    let _ = blocking(move || st2.refresh_recent()).await;
    st.publish_sessions();
    // a derivation still on its way (a slow folder) is pushed when it lands, if it lands soon: the
    // session's end never waits on a file system for long
    if ctx.deriving()
        && tokio::time::timeout(std::time::Duration::from_secs(5), ctx.landed())
            .await
            .is_ok()
    {
        ctx.derived_landed(&st, &lv);
        if let Some(d) = ctx.due() {
            tokio::time::sleep_until(d.into()).await;
            ctx.fire(&st, &lv);
        }
    }
}

#[derive(Deserialize)]
pub struct Text {
    text: String,
}

fn check_text(t: &str) -> Result<(), Response> {
    if t.trim().is_empty() {
        Err(bad("text is empty"))
    } else if t.len() > MAX_TEXT {
        Err(bad("text is too long"))
    } else {
        Ok(())
    }
}

async fn open_session(lv: &Live) -> Result<(), Response> {
    lv.wait_open().await.map_err(conflict)
}

async fn send(lv: &Live, c: Command) -> Result<(), String> {
    let mut g = lv.session.lock().await;
    match g.as_mut() {
        Some(s) => s.send(c).await.map_err(|e| format!("{e:#}")),
        None => Err("the session is closed".into()),
    }
}

/// Why a prompt cannot be taken now (checked under the session lock, before anything is recorded).
fn refuse_prompt(s: &live::LState) -> Option<Response> {
    if s.closed {
        Some(conflict("the session is closed"))
    } else if s.exited {
        Some(conflict("the agent has exited"))
    } else if s.active && s.queued >= MAX_QUEUED {
        Some(err(
            StatusCode::TOO_MANY_REQUESTS,
            format!("{MAX_QUEUED} prompts are already queued behind the running turn"),
        ))
    } else {
        None
    }
}

/// A prompt the agent was handed is recorded and its "You" line emitted under the same lock that
/// delivers it (the session mutex), so what the log and the turn titles say follows the order the
/// engine got the commands in; a refused prompt leaves nothing behind.
pub async fn prompt(State(st): St, Path(id): Path<String>, Json(b): Json<Text>) -> ApiResult {
    check_text(&b.text)?;
    let lv = get_live(&st, &id)?;
    muster_drivers::timing::mark(&lv.meta.id, "prompt.recv");
    open_session(&lv).await?;
    muster_drivers::timing::mark(&lv.meta.id, "prompt.open");
    let mut g = lv.session.lock().await;
    let Some(sess) = g.as_mut() else {
        return Err(conflict("the session is closed"));
    };
    // no turn on a context nobody can vouch for (checked under the lock an edit holds)
    if let Some(why) = crate::ctxedit::prompt_refusal(&st, &lv) {
        return Err(conflict(why));
    }
    let started = {
        let mut s = lock(&lv.state);
        if let Some(r) = refuse_prompt(&s) {
            return Err(r);
        }
        let started = !s.active;
        s.note_prompt(&b.text, started, false);
        started
    };
    // The session emits the "You" line itself, when the turn really starts, into the same
    // ordered stream as the agent's events.
    match sess.prompt(&b.text).await {
        Ok(turn) => {
            muster_drivers::timing::mark(&lv.meta.id, "prompt.replied");
            drop(g);
            st.publish_sessions();
            Ok(Json(json!({"turn": turn})))
        }
        Err(e) => {
            lock(&lv.state).revert_prompt(started);
            undelivered(&lv, sess, &format!("{e:#}")).await;
            Err(conflict(format!("{e:#}")))
        }
    }
}

/// The engine refused a prompt that was already accepted: say so in the log (through the
/// session's own stream, so the notice has the number the transcript gives it).
async fn undelivered(lv: &Live, sess: &Session, why: &str) {
    sess.stream()
        .notice(
            &lv.meta.id,
            "error",
            format!("the last prompt was not delivered: {why}"),
        )
        .await;
}

pub async fn steer(State(st): St, Path(id): Path<String>, Json(b): Json<Text>) -> ApiResult {
    check_text(&b.text)?;
    let lv = get_live(&st, &id)?;
    open_session(&lv).await?;
    let mut g = lv.session.lock().await;
    let Some(sess) = g.as_mut() else {
        return Err(conflict("the session is closed"));
    };
    if let Some(why) = crate::ctxedit::prompt_refusal(&st, &lv) {
        return Err(conflict(why));
    }
    let noted = {
        let mut s = lock(&lv.state);
        if let Some(r) = refuse_prompt(&s) {
            return Err(r);
        }
        let started = !s.active;
        if started || !lv.meta.native_steer {
            s.note_prompt(&b.text, started, true);
            Some(started)
        } else {
            None
        }
    };
    match sess.send(Command::Steer { text: b.text }).await {
        Ok(()) => {
            drop(g);
            st.publish_sessions();
            // `queued`: the agent cannot be steered mid-turn, so it waits for the next turn
            Ok(Json(json!({"ok": true, "queued": noted == Some(false)})))
        }
        Err(e) => {
            if let Some(started) = noted {
                lock(&lv.state).revert_prompt(started);
            }
            undelivered(&lv, sess, &format!("{e:#}")).await;
            Err(conflict(format!("{e:#}")))
        }
    }
}

pub async fn cancel(State(st): St, Path(id): Path<String>) -> ApiResult {
    let lv = get_live(&st, &id)?;
    open_session(&lv).await?;
    let mut g = lv.session.lock().await;
    let Some(sess) = g.as_mut() else {
        return Err(conflict("the session is closed"));
    };
    sess.send(Command::Cancel)
        .await
        .map_err(|e| conflict(format!("{e:#}")))?;
    lock(&lv.state).note_cancel();
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
pub struct Perm {
    request_id: String,
    option: PermKind,
}

pub async fn permission(State(st): St, Path(id): Path<String>, Json(b): Json<Perm>) -> ApiResult {
    let lv = get_live(&st, &id)?;
    if !lock(&lv.state).has_pending(&b.request_id) {
        return Err(not_found("no pending permission request with that id"));
    }
    let c = Command::PermissionResponse {
        id: b.request_id,
        option: b.option,
    };
    send(&lv, c).await.map_err(conflict)?;
    Ok(Json(json!({"ok": true})))
}

#[derive(Deserialize)]
pub struct Model {
    model: String,
}

/// "Switch model": move a running session to another plan route of the same agent and build.
///
/// The checks are `crate::switch::plan_switch`, the same ones `muster chat` runs. The agent must
/// confirm the model before anything is recorded: only then does the session's route, billing and
/// expected model follow. A refused switch sends nothing to the agent.
pub async fn set_model(State(st): St, Path(id): Path<String>, Json(b): Json<Model>) -> ApiResult {
    use crate::switch::{plan_switch, Refusal, Running, Switch};
    if !crate::switch::usable_id(&b.model) {
        return Err(bad("not a usable model id"));
    }
    let lv = get_live(&st, &id)?;
    open_session(&lv).await?;
    let new_id = b.model;
    let running = Running {
        agent: lv.meta.agent.clone(),
        build: lv.meta.build.clone(),
        cwd: PathBuf::from(&lv.meta.cwd),
        session: lv.meta.id.clone(),
        route: lock(&lv.state).cur.route.clone(),
        auth: lv.meta.auth,
        argv_override: st.argv_overrides.get(&lv.meta.agent).cloned(),
    };
    let (st2, id2) = (st.clone(), new_id.clone());
    let checked = blocking(move || {
        let st3 = st2.clone();
        plan_switch(&st2.reg, running, &id2, move || st3.gateway())
    })
    .await?
    .map_err(|r| match r {
        Refusal::Bad(m) => bad(m),
        Refusal::Conflict(m) => conflict(m),
    })?;
    let (value, to, planned) = match checked {
        Switch::Same => return Ok(Json(json!({"ok": true, "route": new_id}))),
        Switch::To { value, to, planned } => (value, to, planned),
    };
    let (m, route) = (planned.manifest.clone(), Some(new_id.clone()));
    let st3 = st.clone();
    let (label, group) = blocking(move || route_label(&st3, &m, route.as_deref())).await?;
    let billing = map_billing(&planned.billing, group.as_deref());
    let now = {
        let mut g = lv.session.lock().await;
        let Some(sess) = g.as_mut() else {
            return Err(conflict("the session is closed"));
        };
        sess.switch_model(value, to)
            .await
            .map_err(|e| conflict(format!("{e:#}")))?
    };
    {
        let mut s = lock(&lv.state);
        s.cur = Current {
            route: Some(new_id.clone()),
            label,
            billing,
        };
        // the model the agent confirmed (Claude names the id it resolved), else the route's
        if let Some(m) = now {
            s.model_reported = Some(m);
        }
    }
    st.publish_sessions();
    Ok(Json(json!({"ok": true, "route": new_id})))
}

/// Start once and let callers wait independently of the lifetime of their HTTP request.
pub(crate) fn finalize(
    st: &Arc<AppState>,
    lv: &Arc<Live>,
    explicit: bool,
) -> tokio::sync::watch::Receiver<Option<Result<(), String>>> {
    lv.finalization
        .get_or_init(|| {
            let (tx, rx) = tokio::sync::watch::channel(None);
            let (st, lv) = (st.clone(), lv.clone());
            tokio::spawn(async move {
                let mut ready = lv.ready.subscribe();
                let _ = ready.wait_for(|v| *v != live::STARTING).await;
                let session = lv.session.lock().await.take();
                let result = match session {
                    Some(s) => s.close().await.map(|_| ()).map_err(|e| format!("{e:#}")),
                    None => Ok(()), // the handshake already ended and drained its own driver
                };
                let mut drained = lv.drained.subscribe();
                let _ = drained.wait_for(|v| *v).await;
                {
                    let mut state = lock(&lv.state);
                    if result.is_err() {
                        state.fatal = true;
                        state.exited = true;
                    } else if explicit && !state.fatal && state.opened == OPEN {
                        state.mark_closed();
                    }
                }
                let st2 = st.clone();
                let _ = blocking(move || st2.refresh_recent()).await;
                if let Err(error) = &result {
                    let mut errors = lock(&st.close_errors);
                    errors.push_back((lv.meta.id.clone(), error.clone()));
                    if errors.len() > 100 {
                        errors.pop_front();
                    }
                }
                tx.send_replace(Some(result));
                st.publish_sessions();
            });
            rx
        })
        .clone()
}

pub async fn close(State(st): St, Path(id): Path<String>) -> ApiResult {
    if let Some(lv) = st.live(&id) {
        let mut rx = finalize(&st, &lv, true);
        let result = rx
            .wait_for(Option::is_some)
            .await
            .map_err(|_| conflict("session finalization stopped"))?
            .clone()
            .expect("waited for finalization");
        result.map_err(conflict)?;
    } else {
        if let Some((_, error)) = lock(&st.close_errors).iter().find(|(key, _)| key == &id) {
            return Err(conflict(error));
        }
        // A retry after the live entry was evicted sees its durable terminal result.
        let row = blocking(move || st.records().get(&id).map(|r| r.launch.clone()))
            .await?
            .filter(|r| !r["end"].is_null())
            .ok_or_else(|| not_found("no such ended session"))?;
        if let Some(error) = row["exit"]["close_error"].as_str() {
            return Err(conflict(error));
        }
    }
    Ok(Json(json!({"ok": true})))
}

fn session_cwd(st: &AppState, id: &str) -> Option<PathBuf> {
    if let Some(l) = st.live(id) {
        return Some(PathBuf::from(&l.meta.cwd));
    }
    st.records().get(id)?.launch["cwd"]
        .as_str()
        .map(PathBuf::from)
}

/// The folder a recorded session ran in, from its launch row.
pub(crate) fn recorded_cwd(home: &FsPath, id: &str) -> Option<PathBuf> {
    recent::load(home)
        .get(id)
        .and_then(|r| r.launch["cwd"].as_str().map(PathBuf::from))
}

/// `(turn, tree before it, tree after it)` for each finished turn, from the snapshot refs.
fn turn_trees(cwd: &FsPath, id: &str) -> Result<Vec<(u32, String, String)>, String> {
    if !snapshot::in_work_tree(cwd) {
        return Ok(vec![]);
    }
    let refs = snapshot::list(cwd, Some(id)).map_err(|e| format!("{e:#}"))?;
    let tree = |l: &str| refs.iter().find(|r| r.label == l).map(|r| r.tree.clone());
    let mut out: Vec<(u32, String, String)> = refs
        .iter()
        .filter_map(|r| r.label.parse::<u32>().ok())
        .filter_map(|n| Some((n, tree(&n.to_string())?, tree(&format!("{n}-end"))?)))
        .collect();
    out.sort_by_key(|t| t.0);
    out.dedup_by_key(|t| t.0);
    Ok(out)
}

fn ge(e: anyhow::Error) -> Response {
    conflict(format!("{e:#}"))
}

pub async fn changes(State(st): St, Path(id): Path<String>) -> ApiResult {
    blocking(move || {
        let cwd = session_cwd(&st, &id).ok_or_else(|| not_found("no such session"))?;
        changes_doc(&cwd, &id).map(Json).map_err(conflict)
    })
    .await?
}

/// The `/changes` document: the files each finished turn changed, from the snapshot refs, and the
/// session's total. `muster sessions changes` prints the same document.
///
/// A turn whose undo would also revert other sessions' work in the same work tree (they ran beside
/// it or after it, see `muster_core::turnlog`) carries `shared` (who, which turns, in words too) and
/// `confirm`, the keys an undo that goes ahead anyway sends back.
pub(crate) fn changes_doc(cwd: &FsPath, id: &str) -> Result<Value, String> {
    {
        let ge = |e: anyhow::Error| format!("{e:#}");
        let trees = turn_trees(cwd, id)?;
        let labels: Vec<String> = trees.iter().map(|t| t.0.to_string()).collect();
        // an unreadable log says nothing here; the undo itself then refuses
        let shared = if labels.is_empty() {
            vec![]
        } else {
            turnlog::shared_for(cwd, id, &labels).unwrap_or_default()
        };
        let mut turns = Vec::new();
        for (n, a, b) in &trees {
            let files = snapshot::diff_stat(cwd, a, b).map_err(ge)?;
            let mut turn = json!({
                "n": n, "snapshot": format!("refs/muster/{id}/{n}"),
                "files": files.iter().map(|(p, ad, rm)| json!({"path": p, "added": ad, "removed": rm})).collect::<Vec<_>>(),
            });
            let others = shared
                .iter()
                .find(|(l, _)| *l == n.to_string())
                .map(|(_, s)| s.as_slice())
                .unwrap_or_default();
            if !others.is_empty() {
                turn["shared"] = others
                    .iter()
                    .map(|x| {
                        let mut v = json!(x);
                        v["text"] = json!(x.describe());
                        v
                    })
                    .collect();
                turn["confirm"] = json!(others
                    .iter()
                    .flat_map(turnlog::Shared::keys)
                    .collect::<Vec<_>>());
            }
            turns.push(turn);
        }
        let session = match (trees.first(), trees.last()) {
            (Some(f), Some(l)) => {
                let all = snapshot::diff_stat(cwd, &f.1, &l.2).map_err(ge)?;
                json!({"files": all.len(), "added": all.iter().map(|x| x.1).sum::<u64>(),
                       "removed": all.iter().map(|x| x.2).sum::<u64>()})
            }
            _ => json!({"files": 0, "added": 0, "removed": 0}),
        };
        Ok(json!({"turns": turns, "session": session}))
    }
}

#[derive(Deserialize)]
pub struct DiffQ {
    turn: u32,
    path: String,
}

pub async fn diff(State(st): St, Path(id): Path<String>, Query(q): Query<DiffQ>) -> ApiResult {
    blocking(move || {
        let cwd = session_cwd(&st, &id).ok_or_else(|| not_found("no such session"))?;
        diff_doc(&cwd, &id, q.turn, &q.path)
            .map(Json)
            .map_err(|e| match e {
                DiffErr::NoTurn => not_found("no finished turn with that number"),
                DiffErr::Snapshots(e) => conflict(e),
                DiffErr::Path(e) => bad(e),
            })
    })
    .await?
}

/// Why a turn's diff cannot be shown.
#[derive(Debug)]
pub(crate) enum DiffErr {
    /// No finished turn with that number.
    NoTurn,
    /// The snapshot refs could not be read.
    Snapshots(String),
    /// That path has no diff in that turn (or is not a usable path).
    Path(String),
}

/// The `/diff` document: one file's unified diff in one finished turn, cleaned and masked.
/// `muster sessions diff` prints the same text.
pub(crate) fn diff_doc(cwd: &FsPath, id: &str, turn: u32, path: &str) -> Result<Value, DiffErr> {
    let trees = turn_trees(cwd, id).map_err(DiffErr::Snapshots)?;
    let (_, a, b) = trees.iter().find(|t| t.0 == turn).ok_or(DiffErr::NoTurn)?;
    let unified =
        snapshot::diff_unified(cwd, a, b, path).map_err(|e| DiffErr::Path(format!("{e:#}")))?;
    Ok(json!({"unified": sanitize::mask_secrets(&sanitize::clean_text(&unified))}))
}

#[derive(Deserialize)]
pub struct UndoBody {
    turn: u32,
    /// The other sessions' work the user saw and confirmed reverting (the turn's `confirm` in
    /// `/changes`); an undo that would revert anything else is refused.
    #[serde(default)]
    confirm: Vec<String>,
}

pub async fn undo(State(st): St, Path(id): Path<String>, Json(b): Json<UndoBody>) -> ApiResult {
    if let Some(l) = st.live(&id) {
        if lock(&l.state).active {
            return Err(conflict("a turn is running; stop it before undoing"));
        }
    }
    blocking(move || {
        let cwd = session_cwd(&st, &id).ok_or_else(|| not_found("no such session"))?;
        if !snapshot::in_work_tree(&cwd) {
            return Err(conflict(format!(
                "{} is not inside a git work tree",
                cwd.display()
            )));
        }
        // The exclusive worktree lease inside undo covers other sessions and CLI processes.
        let r = snapshot::undo_confirmed(&cwd, &id, &b.turn.to_string(), false, &b.confirm)
            .map_err(ge)?;
        Ok(Json(
            json!({"ok": true, "redo_ref": r.pre_undo_label, "restored": r.restored, "removed": r.removed}),
        ))
    })
    .await?
}

#[cfg(test)]
mod replay_tests {
    use super::*;

    fn events(seqs: &[u64]) -> Vec<Value> {
        seqs.iter()
            .map(|n| json!({"type":"chunk","seq":n}))
            .collect()
    }

    #[test]
    fn replay_backfills_the_prefix_and_only_reports_unrecoverable_intervals() {
        let disk = events(&[1, 2, 3, 4]);
        let tail = events(&[3, 4, 5]);
        assert_eq!(merge_replay(0, 10, disk, tail), events(&[1, 2, 3, 4, 5]));
        let mut disk = events(&[2]);
        disk.push(json!({"seq":3, "type":"log_truncated"}));
        let recovered = merge_replay(1, 10, disk, events(&[5, 6]));
        assert_eq!(
            recovered[1],
            json!({"type":"log_gap", "seq":4, "from":3, "to":4, "dropped":2})
        );
        assert_eq!(recovered[2..], events(&[5, 6]));
        assert_eq!(merge_replay(2, 1, vec![], events(&[5]))[0]["seq"], 4);
        assert_eq!(merge_replay(4, 1, vec![], events(&[5])), events(&[5]));
    }
}
