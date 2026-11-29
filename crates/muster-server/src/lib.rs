#![allow(clippy::result_large_err)] // handlers return axum Responses as their error

//! muster-server: axum HTTP + WebSocket over the session engine (`muster-drivers`), serving the
//! embedded web UI. It binds 127.0.0.1 only; see `security.rs` for the model.
//!
//! The desktop shell and `muster web` both call [`start`].

mod api;
mod assets;
mod cache_api;
mod compact;
mod compactions;
mod context;
mod context_derive;
mod ctxedit;
mod history;
mod live;
mod money;
mod onboarding;
mod perf_api;
mod perf_cache;
mod recent;
pub mod report;
mod security;
mod statusline;
pub mod switch;
mod swr;
mod updates;
mod util;
mod ws;

use anyhow::{Context, Result};
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};
use axum::{middleware, Router};
use muster_core::doctor::Inventory;
use muster_core::invcache::{self, Reuse};
use muster_core::registry::Registry;
use muster_core::routes::Gateway;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, watch};

pub use security::{cookie_name, csp};

/// The `/api/v1/money` document for the CLI (`muster money`): the same code path as the endpoint.
pub fn money_report(home: &std::path::Path, since: &str) -> Result<Value, String> {
    money::report(home, since)
}

/// The `/statusline` document of a recorded session for the CLI (`muster sessions statusline`).
pub use statusline::recorded_view as statusline_report;

/// The default port (reserved in `~/.claude/PORTS.md`).
pub const DEFAULT_PORT: u16 = 3108;

#[derive(Clone)]
pub struct ServerConfig {
    /// 0 picks a free port.
    pub port: u16,
    /// When `port` is taken, take a free one instead of failing (the desktop app).
    pub fallback_to_free_port: bool,
    /// The directory a new session starts in when the request names none.
    pub cwd_default: PathBuf,
    /// muster's state directory (`launches.jsonl`, `turns.jsonl`).
    pub home: PathBuf,
    /// The registry to use (`None` = the built-in one plus the overlay in `home`, see
    /// `muster_core::overlay`).
    pub registry: Option<Registry>,
    /// Test hook: a command to spawn instead of the agent's own, per agent name. Set per
    /// server, never through the process environment.
    pub argv_overrides: BTreeMap<String, Vec<String>>,
    /// Call `agent-patcher quota report --json` and `dsh-hub status --json` for `/money`.
    pub external_tools: bool,
    /// Live sessions at once (further `POST /sessions` get 409).
    pub max_live: usize,
    /// WebSocket connections at once (further ones get 429).
    pub max_ws: usize,
    /// The folder that holds the user's `.claude/` (where the status line setting is read).
    /// Test hook: more environment for every agent child (a test's own CLAUDE_CONFIG_DIR).
    pub child_env: Vec<(String, String)>,
    pub claude_home: PathBuf,
    /// Read the inventory (and, with `external_tools`, the tools and the gateway catalogue) as
    /// the server starts, before the first request asks. On for `muster web` and the desktop app.
    pub warm: bool,
}

impl ServerConfig {
    pub fn new(cwd_default: PathBuf) -> ServerConfig {
        ServerConfig {
            port: port_from_env().unwrap_or(DEFAULT_PORT),
            fallback_to_free_port: false,
            cwd_default,
            home: muster_core::paths::muster_home(),
            registry: None,
            argv_overrides: BTreeMap::new(),
            external_tools: true,
            max_live: 32,
            max_ws: 16,
            claude_home: muster_core::paths::home(),
            child_env: Vec::new(),
            warm: true,
        }
    }
}

/// `MUSTER_WEB_PORT`, when set and valid.
pub fn port_from_env() -> Option<u16> {
    muster_core::env::var("MUSTER_WEB_PORT")
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// The slow reads, each served from memory (see `swr.rs`): read once however many requests ask at
/// the same moment, and read again behind the value once it is older than its ttl.
pub(crate) struct Cache {
    pub inventory: Arc<swr::Swr<Arc<Inventory>>>,
    /// Reads the inventory, taking from the one saved under muster's home what `Reuse` allows and
    /// saving what it read (`muster_core::invcache`).
    read_inventory: Arc<dyn Fn(Reuse) -> invcache::Outcome + Send + Sync>,
    pub gateway: Arc<swr::Swr<Gateway>>,
    pub tools: Arc<swr::Swr<money::Tools>>,
    pub route_windows: Arc<swr::Swr<Vec<Value>>>,
}

pub struct AppState {
    pub port: u16,
    pub token: String,
    pub home: PathBuf,
    pub cwd_default: PathBuf,
    pub reg: Registry,
    pub argv_overrides: BTreeMap<String, Vec<String>>,
    pub external_tools: bool,
    pub max_live: usize,
    pub max_ws: usize,
    pub child_env: Vec<(String, String)>,
    pub claude_home: PathBuf,
    pub(crate) statusline: statusline::Runner,
    /// Session slots taken by `POST /sessions` that are still planning (not in `sessions` yet).
    pub reserved: std::sync::atomic::AtomicUsize,
    pub ws_conns: std::sync::atomic::AtomicUsize,
    pub sessions: Mutex<BTreeMap<String, Arc<live::Live>>>,
    pub tx: broadcast::Sender<Arc<str>>,
    pub recent: Mutex<Vec<Value>>,
    /// Recent close failures can have no end row if the store itself failed.
    pub(crate) close_errors: Mutex<std::collections::VecDeque<(String, String)>>,
    history: Mutex<history::History>,
    pub(crate) cache: Cache,
    pub(crate) onboarding_lock: Mutex<()>,
    pub(crate) update_op: tokio::sync::Mutex<()>,
    pub shutdown: watch::Sender<bool>,
}

impl AppState {
    pub fn broadcast(&self, v: &Value) {
        let _ = self.tx.send(Arc::from(v.to_string()));
    }

    /// Every session summary: the live ones, then the recent ones from the records.
    pub fn sessions_list(&self) -> Vec<Value> {
        let live: Vec<Arc<live::Live>> = live::lock(&self.sessions).values().cloned().collect();
        let mut out: Vec<Value> = live.iter().map(|l| l.summary()).collect();
        let ids: Vec<String> = live.iter().map(|l| l.meta.id.clone()).collect();
        out.extend(
            live::lock(&self.recent)
                .iter()
                .filter(|r| !ids.iter().any(|i| r["id"] == json!(i)))
                .cloned(),
        );
        out.sort_by(|a, b| b["started_at"].as_str().cmp(&a["started_at"].as_str()));
        out
    }

    pub fn publish_sessions(&self) {
        self.broadcast(&json!({"type": "sessions", "sessions": self.sessions_list()}));
    }

    fn records(&self) -> Arc<BTreeMap<String, recent::Rec>> {
        live::lock(&self.history).records(&self.home)
    }

    pub fn refresh_recent(&self) {
        let mut history = live::lock(&self.history);
        let summaries = history.summaries(&self.reg, &self.home, 50);
        *live::lock(&self.recent) = summaries;
    }

    pub fn live(&self, id: &str) -> Option<Arc<live::Live>> {
        live::lock(&self.sessions).get(id).cloned()
    }

    pub(crate) fn gateway(&self) -> Gateway {
        self.cache.gateway.get(muster_core::routes::load_gateway)
    }

    /// Native binaries this process already asked, and that have not changed since, are not
    /// asked their version again (see `invcache`).
    pub(crate) fn inventory(&self) -> Arc<Inventory> {
        let read = self.cache.read_inventory.clone();
        self.cache
            .inventory
            .get(move || Arc::new(read(Reuse::Exact).inventory))
    }

    /// Doctor's "Run the check again": read the inventory now, whatever is stored, asking every
    /// binary again (nothing saved or remembered is taken).
    pub(crate) fn reload_inventory(&self) -> Arc<Inventory> {
        let read = &self.cache.read_inventory;
        self.cache
            .inventory
            .reload(|| Arc::new(read(Reuse::Nothing).inventory))
    }
}

/// Read what the first screen needs before anyone asks, each on its own thread: the inventory
/// (the one the last run saved, at once), the tools (`/money`, `/accounts`, plan windows) and the
/// gateway catalogue. A request that arrives first waits for the read already running instead of
/// starting its own. Only when all three are in is a saved inventory read again behind the value
/// already served (every binary is asked then: a saved answer is never taken as exact), so that
/// second read never competes with the first screen's.
fn warm(st: &Arc<AppState>) {
    let st = st.clone();
    std::thread::spawn(move || {
        let read = &st.cache.read_inventory;
        let mut provisional = false;
        std::thread::scope(|s| {
            s.spawn(|| {
                st.cache.inventory.fill(|| {
                    let o = read(Reuse::Provisional);
                    provisional = o.provisional;
                    Arc::new(o.inventory)
                });
            });
            if st.external_tools {
                s.spawn(|| money::cached_tools(&st));
                s.spawn(|| st.gateway());
            }
        });
        if provisional {
            st.cache
                .inventory
                .reload(|| Arc::new(read(Reuse::Exact).inventory));
        }
    });
}

/// What the desktop menu bar item shows: how many sessions are live and how many of them wait
/// on the operator (an open permission request).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TraySummary {
    pub live: usize,
    pub needs_you: usize,
}

pub struct ServerHandle {
    state: Arc<AppState>,
    join: tokio::task::JoinHandle<()>,
}

impl ServerHandle {
    /// The live and needs-you counts, read in process from the same registry that feeds
    /// `/api/v1/sessions` (`needs_you` there is the same open-request test).
    pub fn tray_summary(&self) -> TraySummary {
        let live: Vec<Arc<live::Live>> =
            live::lock(&self.state.sessions).values().cloned().collect();
        let guards: Vec<_> = live.iter().map(|l| live::lock(&l.state)).collect();
        let (live, needs_you) = live::tray_counts(guards.iter().map(|g| &**g));
        TraySummary { live, needs_you }
    }

    /// Stop accepting, close every live session (its process group is killed after the grace
    /// period) and wait for the server task.
    pub async fn stop(self) {
        let _ = self.state.shutdown.send(true);
        let live: Vec<Arc<live::Live>> =
            live::lock(&self.state.sessions).values().cloned().collect();
        let closers = live.into_iter().map(|l| {
            let mut result = api::finalize(&self.state, &l, true);
            async move {
                let _ = result.wait_for(Option::is_some).await;
            }
        });
        futures_util::future::join_all(closers).await;
        let mut join = self.join;
        if tokio::time::timeout(Duration::from_secs(3), &mut join)
            .await
            .is_err()
        {
            join.abort();
        }
    }
}

fn router(st: Arc<AppState>) -> Router {
    use api::*;
    Router::new()
        .route("/api/v1/bootstrap", get(bootstrap))
        .route("/api/v1/boot", get(bootstrap))
        .route("/api/v1/projects", get(projects_list).post(projects_add))
        .route("/api/v1/projects/remove", post(projects_remove))
        .route("/api/v1/agents", get(agents))
        .route("/api/v1/routes", get(routes))
        .route("/api/v1/doctor", get(doctor))
        .route("/api/v1/fleet", get(fleet))
        .route("/api/v1/accounts", get(accounts))
        .route("/api/v1/setup/state", get(onboarding::setup_state))
        .route("/api/v1/setup/complete", post(onboarding::complete_setup))
        .route(
            "/api/v1/accounts/connect",
            post(onboarding::connect_account),
        )
        .route(
            "/api/v1/accounts/disconnect",
            post(onboarding::disconnect_account),
        )
        .route("/api/v1/updates/status", get(updates::status))
        .route("/api/v1/updates/check", post(updates::check))
        .route("/api/v1/updates/prefs", post(updates::prefs))
        .route("/api/v1/updates/apply", post(updates::apply))
        .route("/api/v1/patcher/overview", get(cache_api::patcher_overview))
        .route("/api/v1/patcher/prompts", get(cache_api::patcher_prompts))
        .route("/api/v1/patcher/diff", get(cache_api::patcher_diff))
        .route("/api/v1/patcher/audit", get(cache_api::patcher_audit))
        .route(
            "/api/v1/patcher/snapshots",
            get(cache_api::patcher_snapshots),
        )
        .route("/api/v1/patcher/action", post(cache_api::patcher_action))
        .route("/api/v1/perf/benchmarks", get(cache_api::perf_benchmarks))
        .route(
            "/api/v1/perf/benchmarks/run",
            post(cache_api::run_perf_benchmarks),
        )
        .route("/api/v1/perf/live", get(perf_api::live_perf_handler))
        .route("/api/v1/money", get(money::money))
        .route("/api/v1/sessions", get(sessions).post(create_session))
        .route("/api/v1/sessions/{id}", get(session_detail))
        .route("/api/v1/sessions/{id}/events", get(session_events))
        .route("/api/v1/sessions/{id}/prompt", post(prompt))
        .route("/api/v1/sessions/{id}/steer", post(steer))
        .route("/api/v1/sessions/{id}/cancel", post(cancel))
        .route("/api/v1/sessions/{id}/permission", post(permission))
        .route("/api/v1/sessions/{id}/model", post(set_model))
        .route("/api/v1/sessions/{id}/context", get(context::context))
        .route(
            "/api/v1/sessions/{id}/context/cache",
            get(cache_api::session_cache),
        )
        .route(
            "/api/v1/sessions/{id}/context/cache/simulate",
            post(cache_api::simulate_cache),
        )
        .route(
            "/api/v1/sessions/{id}/context/compactions",
            get(compactions::inspect),
        )
        .route(
            "/api/v1/sessions/{id}/context/refresh",
            post(context::refresh),
        )
        .route(
            "/api/v1/sessions/{id}/context/edit",
            get(ctxedit::edit_state),
        )
        .route("/api/v1/sessions/{id}/context/item", get(ctxedit::item))
        .route(
            "/api/v1/sessions/{id}/context/preview",
            post(ctxedit::preview),
        )
        .route("/api/v1/sessions/{id}/context/apply", post(ctxedit::apply))
        .route(
            "/api/v1/sessions/{id}/context/restore",
            post(ctxedit::restore),
        )
        .route(
            "/api/v1/sessions/{id}/context/reconcile",
            post(ctxedit::reconcile),
        )
        .route("/api/v1/sessions/{id}/close", post(close))
        .route("/api/v1/sessions/{id}/changes", get(changes))
        .route("/api/v1/sessions/{id}/diff", get(diff))
        .route("/api/v1/sessions/{id}/undo", post(undo))
        .route("/api/v1/sessions/{id}/statusline", get(statusline::handler))
        .route("/ws", get(ws::handler))
        .fallback(assets::serve)
        .layer(DefaultBodyLimit::max(512 * 1024))
        .layer(middleware::from_fn(perf_api::timing_middleware))
        .layer(middleware::from_fn_with_state(st.clone(), security::guard))
        .with_state(st)
}

/// Bind 127.0.0.1 and serve. Returns the bound address, the per-launch token (the URL to open is
/// `http://127.0.0.1:<port>/?t=<token>`) and a handle to stop the server.
pub async fn start(cfg: ServerConfig) -> Result<(SocketAddr, String, ServerHandle)> {
    perf_api::init_uptime();
    // For a process that embeds the server (the desktop app) and did not raise it in its `main`.
    muster_core::proc::raise_open_file_limit();
    let listener = match TcpListener::bind(("127.0.0.1", cfg.port)).await {
        Ok(l) => l,
        Err(e) if cfg.fallback_to_free_port && e.kind() == std::io::ErrorKind::AddrInUse => {
            TcpListener::bind(("127.0.0.1", 0)).await?
        }
        Err(e) => {
            return Err(e).with_context(|| format!("cannot bind 127.0.0.1:{}", cfg.port));
        }
    };
    let addr = listener.local_addr()?;
    let token = util::token()?;
    let reg = match cfg.registry {
        Some(r) => r,
        // the built-in manifests plus the user's overlay in muster's home
        None => Registry::load_from(&cfg.home)?,
    };
    let (tx, _) = broadcast::channel(4096);
    let (shutdown, mut shutdown_rx) = watch::channel(false);
    let read_inventory = {
        let (reg, home) = (reg.clone(), cfg.home.clone());
        Arc::new(move |reuse| invcache::read(&reg, Some(&home), reuse))
    };
    let st = Arc::new(AppState {
        port: addr.port(),
        token: token.clone(),
        home: cfg.home,
        cwd_default: cfg.cwd_default,
        reg,
        argv_overrides: cfg.argv_overrides,
        external_tools: cfg.external_tools,
        max_live: cfg.max_live.max(1),
        max_ws: cfg.max_ws.max(1),
        claude_home: cfg.claude_home,
        child_env: cfg.child_env,
        statusline: statusline::Runner::default(),
        reserved: std::sync::atomic::AtomicUsize::new(0),
        ws_conns: std::sync::atomic::AtomicUsize::new(0),
        sessions: Mutex::new(BTreeMap::new()),
        tx,
        recent: Mutex::new(Vec::new()),
        close_errors: Default::default(),
        history: Mutex::default(),
        cache: Cache {
            inventory: swr::Swr::new(Duration::from_secs(20)),
            read_inventory,
            gateway: swr::Swr::new(Duration::from_secs(60)),
            route_windows: swr::Swr::new(Duration::from_secs(2)),
            tools: swr::Swr::new(Duration::from_secs(20)),
        },
        onboarding_lock: Mutex::new(()),
        update_op: tokio::sync::Mutex::new(()),
        shutdown,
    });
    let history = Arc::clone(&st);
    tokio::task::spawn_blocking(move || {
        history.refresh_recent();
        history.publish_sessions();
    });
    if cfg.warm {
        warm(&st);
    }
    let app = router(st.clone());
    let join = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.wait_for(|v| *v).await;
            })
            .await;
    });
    Ok((addr, token, ServerHandle { state: st, join }))
}
