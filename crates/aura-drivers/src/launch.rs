//! From "agent + build + route" to the exact command aura spawns.
//!
//! A plan route (the agent's own subscription) needs no launcher: Claude gets `--model`, Codex
//! gets the model in `thread/start`, and the ACP agents run on their own default. A gateway
//! route goes through `rocco-agents exec`, which loads the gateway key itself and sets the
//! route's endpoint, so aura never sees the key.

use crate::{LaunchSpec, Policy};
use anyhow::{anyhow, bail, Result};
use aura_core::manifest::Manifest;
use aura_core::registry::{self, Registry};
use aura_core::routes::{self, Gateway};
use aura_core::{denylist, dshpin, sanitize};
use std::path::{Path, PathBuf};

/// The agents `rocco-agents exec` can launch on a gateway route.
pub const LAUNCHER_AGENTS: [&str; 5] = ["claude", "codex", "grok", "kimi", "qwen"];

/// What a Claude session on one of Claude's own plan routes is started with so that its thinking
/// streams while the model thinks. PROVEN on claude 2.1.326 through `aura web` (2026-11-16, Haiku
/// 5.5): without it every `thinking_delta` carries empty text, so nothing of a turn shows until its
/// answer starts (the operator's opus sessions: a thinking block, no thought text, the first words
/// 2.5-6.3 s after the prompt). `--thinking-display` (summarized | omitted | highlights) is in the
/// option table of the installed 2.1.326 and of the 2.1.280 tree the inj-280 build runs (read in
/// their code). The summary is what the API returns for display; the thinking itself is unchanged.
/// Not passed on a gateway route, whose upstream is not Anthropic's API.
pub const CLAUDE_THINKING_DISPLAY: [&str; 2] = ["--thinking-display", "summarized"];

#[derive(Debug, Clone, Default)]
pub struct PlanOpts {
    pub agent: String,
    pub build: Option<String>,
    pub route: Option<String>,
    pub cwd: PathBuf,
    pub ask: bool,
    pub raw: bool,
    pub session: Option<String>,
    /// A `rocco-agents` to use instead of the discovered one (tests, per call).
    pub launcher: Option<PathBuf>,
    /// Test hook: spawn exactly this command instead of the agent's. Everything else about the
    /// plan (driver kind, route checks, records) stays as it would be.
    pub argv_override: Option<Vec<String>>,
    /// A `dsh` to compose and launch instead of the installed one (tests; the real overlay path).
    pub dsh_bin: Option<PathBuf>,
    /// The models the agent offered, instead of the ones in its probe sheet (tests).
    pub catalogue: Option<Vec<aura_core::catalogue::Offered>>,
}

#[derive(Debug, Clone)]
pub struct Planned {
    pub spec: LaunchSpec,
    pub manifest: Manifest,
    pub billing: String,
    /// The credential the launch authenticates with, decided where the route is resolved: the
    /// agent's own plan login (or the hub, for DSH) for a plan route, the gateway key for a
    /// gateway route. Never derived from the billing label (`subscription`, `plan`... are plans).
    pub auth: aura_core::accounts::AuthSource,
    /// The agent's version (`<binary> --version`), read when the session starts, at the same time
    /// as the agent itself (see [`Planned::read_version`]): planning no longer waits for it.
    pub version: Option<String>,
    /// What the route asked for, to compare with the model the agent reports.
    pub expected_model: Option<String>,
    /// The binary whose `--version` is still to be read (none under the test hook).
    pub(crate) version_of: Option<registry::Resolved>,
}

impl Planned {
    /// The agent's version: the one already read, else `<binary> --version` now (it blocks for
    /// as long as that takes). [`crate::session::Session::open`] runs it next to the spawn, so a
    /// session's start never waits for it.
    pub fn read_version(&self) -> Option<String> {
        (self.version_reader())()
    }

    /// [`Planned::read_version`] as a job for another thread.
    pub(crate) fn version_reader(&self) -> impl FnOnce() -> Option<String> + Send + 'static {
        let (known, m, r) = (
            self.version.clone(),
            self.manifest.clone(),
            self.version_of.clone(),
        );
        move || known.or_else(|| registry::version_of(&m, r.as_ref()?).parsed)
    }

    /// The model value a running session of this plan's driver takes to move to this route: the
    /// id the ACP driver selects, the model Codex asks for per turn, the value of Claude's model
    /// setting. `None` when the plan names no model of its own (the Default route) or the route
    /// is not a plan route of the manifest (Claude), so it cannot be switched to in place.
    pub fn switch_value(&self) -> Option<String> {
        use aura_core::manifest::Driver as K;
        match self.manifest.driver {
            K::Acp => self.spec.select_model.clone(),
            K::CodexAppServer => self.spec.model.clone(),
            K::ClaudeStream => {
                let id = self.spec.route.as_deref()?;
                self.manifest
                    .plan_routes
                    .iter()
                    .find(|p| p.id == id)
                    .map(|p| p.flag_value().to_string())
            }
        }
    }
}

use dshpin::{GATEWAY_BASE, GATEWAY_KEY_ENV};

fn read_gateway_key() -> Result<String> {
    let path = aura_core::paths::home().join(".config/rocco/gateway.env");
    let text = std::fs::read_to_string(&path)
        .map_err(|_| anyhow!("the gateway key file is missing ({})", path.display()))?;
    text.lines()
        .find_map(|l| l.trim().strip_prefix("GATEWAY_MASTER_KEY="))
        .map(|v| v.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| anyhow!("no {GATEWAY_KEY_ENV} in {}", path.display()))
}

/// The patch overlay that makes `route` the one model the agent knows and its default. It holds
/// the key's env NAME only, never the key. `route` was validated by `routes::valid_id`.
///
/// `callers` are further overlay entries that switch off every other model caller of DSH's
/// composed config ([`dshpin::disable_patches`]), so the route is the only model it can reach.
///
/// The file is created exclusively (`O_CREAT|O_EXCL|O_NOFOLLOW`, 0600) in aura's private overlays
/// directory and made read-only: it is written once, verified, and the launch reads that same
/// file. (A hostile process running as the same user is out of scope: see `dshpin`.)
fn write_overlay(session: &str, route: &str, ctx: Option<u64>, callers: &str) -> Result<PathBuf> {
    if session.is_empty()
        || !session
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        bail!("the session id is not a plain id; nothing was started");
    }
    let dir = dshpin::aura_overlays_dir().map_err(|e| anyhow!(e))?;
    let path = dir.join(format!("{session}.patch.yml"));
    let text = format!(
        "- id: llm-pi-ai\n  config:\n    providers:\n      rocco-gateway:\n        displayName: rocco gateway\n        api: openai-completions\n        baseURL: \"{GATEWAY_BASE}\"\n        apiKeyEnv: {GATEWAY_KEY_ENV}\n        models:\n          - id: \"{route}\"\n            name: \"{route}\"\n            contextWindow: {}\n            input:\n              - text\n- id: agent-default-model\n  config:\n    provider: rocco-gateway\n    model: \"{route}\"\n- id: acp\n  config:\n    provider: rocco-gateway\n    model: \"{route}\"\n{callers}",
        ctx.unwrap_or(131072)
    );
    aura_core::fsx::write_new_private_readonly(&path, text.as_bytes()).map_err(|e| {
        anyhow!("cannot create the session overlay exclusively ({e}); nothing was started")
    })?;
    Ok(path)
}

/// Write the session's overlay and prove, before anything starts, that DSH's composed config with
/// it reaches no model but `route` on the gateway. The compositions run the exact command the
/// launch will run (`argv` + the overlay, same binary, same env, same working directory `cwd`, with
/// absolute canonical paths), so verification and launch see one configuration; the launch then
/// reads the very overlay file that was verified. Any other model caller found in the base config
/// is switched off in the overlay; an enabled include, a tag or expression that is not in DSH's
/// shipped config, or a composed result that still leaks, cannot be composed or is not recognised
/// refuses the launch (fail closed) and removes the overlay.
fn pinned_overlay(
    argv: &[String],
    env: &[(String, String)],
    cwd: &Path,
    session: &str,
    route: &str,
    ctx: Option<u64>,
) -> Result<PathBuf> {
    let refuse =
        |why: String| anyhow!("DSH could not be pinned to {route}: {why}; nothing was started");
    let shipped = dshpin::compose(argv, env, cwd, "--dump-default-config").map_err(&refuse)?;
    let allowed = dshpin::shipped_expressions(&shipped).unwrap_or_default();
    let base = dshpin::compose(argv, env, cwd, "--dump-config").map_err(&refuse)?;
    let callers = dshpin::disable_patches(&base, route);
    let overlay = write_overlay(session, route, ctx, &callers)?;
    let mut launch = argv.to_vec();
    launch.extend(["--patch".into(), overlay.to_string_lossy().into_owned()]);
    let composed = match dshpin::compose(&launch, env, cwd, "--dump-config") {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&overlay);
            return Err(refuse(e));
        }
    };
    let leaks = dshpin::leaks_allowing(&composed, route, &allowed);
    if !leaks.is_empty() {
        let _ = std::fs::remove_file(&overlay);
        return Err(refuse(format!(
            "{} model reference(s) outside the route remain ({})",
            leaks.len(),
            leaks.join("; ")
        )));
    }
    Ok(overlay)
}

/// A fresh aura session id: a lowercase UUID (the shape the meter and ref names accept).
pub fn new_session_id() -> String {
    use std::io::Read;
    let mut b = [0u8; 16];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .is_ok();
    if !ok {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        b.copy_from_slice(&(n ^ ((std::process::id() as u128) << 64)).to_le_bytes());
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

fn norm(s: &str) -> String {
    let mut base = s.to_lowercase();
    while let (Some(a), Some(b)) = (base.find('['), base.find(']')) {
        if a < b {
            base.replace_range(a..=b, "");
        } else {
            break;
        }
    }
    let mut out = String::new();
    for c in base.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// The Claude families a bare alias names (`--model sonnet`, the `sonnet` and `haiku` routes):
/// the alias stands for whichever model of its family claude resolves it to.
const CLAUDE_ALIASES: [&str; 3] = ["opus", "sonnet", "haiku"];

/// The gateway's model groups: a gateway id is `claude-<group>-<model>`, and an agent may report
/// it with or without that prefix.
const GATEWAY_GROUPS: [&str; 5] = ["nearai-", "rocco-", "mac-", "mlx-", "abliteration-"];

/// A model id as it is compared: lowercase, any `[...]` suffix dropped (`[1m]`), punctuation
/// folded (`haiku-5.5` ~ `haiku-5-5`), and a leading `claude-` dropped.
fn canon(s: &str) -> String {
    let n = norm(s);
    match n.strip_prefix("claude-") {
        Some(x) => x.to_string(),
        None => n,
    }
}

/// Does the model an agent reports correspond to the one that was asked for? Both ids are
/// canonical (`canon`) and compared EXACTLY, so `claude-sonnet-5` is not `claude-sonnet-5-5`. A
/// bare family alias (`sonnet`) matches any model of that family (`claude-sonnet-5-5`); the
/// gateway id asked for (`claude-nearai-<model>`) matches with or without its group prefix, never
/// the same model of another group.
pub fn model_matches(expected: &str, reported: &str) -> bool {
    let (e, r) = (canon(expected), canon(reported));
    if e.is_empty() || r.is_empty() {
        return false;
    }
    if CLAUDE_ALIASES.contains(&e.as_str()) {
        return r == e
            || r.strip_prefix(e.as_str())
                .is_some_and(|x| x.starts_with('-'));
    }
    r == e
        || GATEWAY_GROUPS
            .iter()
            .any(|g| e.strip_prefix(g) == Some(r.as_str()))
}

/// Is this a model of Anthropic's own families (an alias such as `sonnet`, or an id such as
/// `claude-opus-5-5`), rather than a gateway route's id (`claude-rocco-...`)?
pub fn is_claude_family(model: &str) -> bool {
    let c = canon(model);
    CLAUDE_ALIASES
        .iter()
        .any(|f| c == *f || c.strip_prefix(f).is_some_and(|x| x.starts_with('-')))
}

/// The catalogue the agent offered: the override, or the one its last probe saved.
fn offered_list(o: &PlanOpts, m: &Manifest) -> Vec<aura_core::catalogue::Offered> {
    o.catalogue
        .clone()
        .or_else(|| aura_core::catalogue::load(&aura_core::paths::aura_home(), &m.name))
        .unwrap_or_default()
}

/// The model ids the agent offered (the all-filtered marker names none).
fn offered_ids(o: &PlanOpts, m: &Manifest) -> Vec<String> {
    offered_list(o, m)
        .into_iter()
        .map(|x| x.id)
        .filter(|x| !x.is_empty())
        .collect()
}

pub fn plan(reg: &Registry, o: &PlanOpts, gateway: impl FnOnce() -> Gateway) -> Result<Planned> {
    let m = reg.get(&o.agent).ok_or_else(|| {
        anyhow!(
            "unknown agent {:?} (known: {})",
            sanitize::clean_trunc(&o.agent, 40),
            reg.agents
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )
    })?;
    if m.route_required && !m.launch_env.is_empty() {
        // its launch config is verified exactly before it starts: an environment that check
        // does not see would make it inspect something other than what runs
        bail!(
            "{} pins its launch config, so its manifest cannot set a launch environment; nothing was started",
            m.display
        );
    }
    if m.route_required && o.route.is_none() {
        bail!(
            "{} starts only on a model you pick; choose a route (aura routes {})",
            m.display,
            m.name
        );
    }
    let resolved = match (&o.argv_override, &o.dsh_bin) {
        (Some(_), _) => None,
        (None, Some(p)) if m.route_required => Some(registry::Resolved {
            path: p.clone(),
            via: "candidate",
        }),
        (None, _) => {
            Some(registry::resolve(m).ok_or_else(|| anyhow!("{} is not installed", m.name))?)
        }
    };
    let build = match o.build.as_deref() {
        Some(b) => Some(m.builds.iter().find(|x| x.name == b).ok_or_else(|| {
            anyhow!("{} has no build {:?}", m.name, sanitize::clean_trunc(b, 40))
        })?),
        None => m.builds.first(),
    };
    let build_name = build
        .map(|b| b.name.clone())
        .unwrap_or_else(|| "default".into());
    // Grok's lean build: aura's own Grok home (see `grokhome`), on Grok's own plan routes only
    let lean_grok = crate::grokhome::is_lean(&m.name, &build_name);
    let session = o.session.clone().unwrap_or_else(new_session_id);

    let mut argv = match (&o.argv_override, &resolved) {
        (Some(a), _) => a.clone(),
        (None, Some(r)) => registry::headless_argv(m, build, r),
        (None, None) => unreachable!("resolved unless overridden"),
    };
    if m.driver == aura_core::manifest::Driver::ClaudeStream && o.argv_override.is_none() {
        // Decisions flow through aura; `--dangerously-skip-permissions` is never passed.
        argv.extend(["--permission-mode".into(), "default".into()]);
    }

    if routes::lists_offered_models(m)
        && (o.route.is_none() || o.route.as_deref() == Some(routes::DEFAULT_ROUTE))
        && aura_core::catalogue::is_all_filtered(&offered_list(o, m))
    {
        bail!(
            "{} has no allowed model: every model it offers is filtered out",
            m.display
        );
    }
    // The models the agent's own config sends to an endpoint of the denylisted family (Grok's
    // `base_url`): refused by id before anything starts and, through the driver, for the whole
    // session (the live Default, a selection, a switch), whatever a saved catalogue still lists.
    let rejected_ids = aura_core::catalogue::endpoint_rejected_ids(
        &aura_core::catalogue::config_endpoints(&m.name, &aura_core::paths::home()),
    );
    let mut billing = "default".to_string();
    let mut auth = aura_core::accounts::AuthSource::own(&m.name);
    // the agent's own launch environment first (DSH's pinned env, below, adds to it)
    let mut env: Vec<(String, String)> = m
        .launch_env
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut model = None;
    let mut expected = None;
    let mut select = None;
    if let Some(id) = o.route.as_deref() {
        if !routes::valid_id(id) {
            bail!("route id {:?} is not valid", sanitize::clean_trunc(id, 40));
        }
        if denylist::is_banned(id) {
            bail!("{}", denylist::BANNED_PLACEHOLDER);
        }
        let unprefixed = |x: &str| x.strip_prefix("rocco/").unwrap_or(x).to_string();
        if rejected_ids.iter().any(|r| unprefixed(r) == unprefixed(id)) {
            bail!(
                "{} sends {:?} to an endpoint that is not allowed; nothing was started",
                m.display,
                sanitize::clean_trunc(id, 60)
            );
        }
        // Resolve the route once, then dispatch by what it resolved to: a model the agent
        // advertises that is also a gateway route is the gateway route, exactly as the route
        // listing shows it ([`routes::offered_is_gateway`] is the one rule both use).
        let manifest_hit = m.plan_routes.iter().any(|p| p.id == id);
        let mut gw_fetched: Option<Gateway> = None;
        let mut gateway = Some(gateway);
        let is_plan_choice = !manifest_hit
            && routes::lists_offered_models(m)
            && (id == routes::DEFAULT_ROUTE
                || (offered_ids(o, m).iter().any(|x| x == id) && {
                    if m.gateway {
                        gw_fetched = gateway.take().map(|f| f());
                    }
                    !routes::offered_is_gateway(
                        m,
                        gw_fetched.as_ref().map_or(&[][..], |g| &g.models[..]),
                        id,
                    )
                }));
        if let Some(p) = m.plan_routes.iter().find(|p| p.id == id) {
            billing = p.billing.clone();
            if routes::lists_offered_models(m) {
                // a route the agent's own config sends to another endpoint is billed as the
                // listing shows it ([`routes::routes_with_catalogue`]), not as the plan
                let list = offered_list(o, m);
                if routes::offered_endpoint(&list, id).is_some() {
                    billing = routes::offered_billing(&list, id).into();
                }
            }
            model = Some(p.flag_value().to_string());
            expected = Some(p.id.clone());
            // Whether or not a cached catalogue lists it, an ACP agent's concrete route is
            // selected and confirmed by the driver before ready; the live agent decides.
            if routes::lists_offered_models(m) {
                select = Some(p.id.clone());
            }
            if m.driver == aura_core::manifest::Driver::ClaudeStream && o.argv_override.is_none() {
                argv.extend(["--model".into(), p.flag_value().to_string()]);
                argv.extend(CLAUDE_THINKING_DISPLAY.iter().map(|s| s.to_string()));
            }
        } else if is_plan_choice {
            // A model the agent itself offered (or its own default): the agent's own route,
            // billed as the listing says (its plan, or `unknown` for a model it sends to another
            // endpoint). The driver selects the model before the session is ready; `default`
            // selects nothing.
            billing = routes::offered_billing(&offered_list(o, m), id).into();
            if id != routes::DEFAULT_ROUTE {
                select = Some(id.to_string());
                expected = Some(id.to_string());
            }
        } else {
            if !m.gateway {
                bail!(
                    "{} has no route {:?}",
                    m.name,
                    sanitize::clean_trunc(id, 60)
                );
            }
            if lean_grok {
                // a gateway model is an entry of the user's ~/.grok/config.toml, which aura's
                // Grok home does not have
                bail!(
                    "the lean Grok build runs only on Grok's own plan routes, and {:?} is not one; start the default build for it",
                    sanitize::clean_trunc(id, 60)
                );
            }
            let gw = gw_fetched
                .take()
                .or_else(|| gateway.take().map(|f| f()))
                .unwrap_or_default();
            let bare = id.strip_prefix("rocco/").unwrap_or(id);
            let r = routes::routes_for(m, &gw.models)
                .routes
                .into_iter()
                .find(|r| r.kind == "gateway" && (r.id == id || r.id == bare))
                .ok_or_else(|| {
                    anyhow!(
                        "route {:?} is not a plan route of {} or in the gateway catalogue{}",
                        sanitize::clean_trunc(id, 60),
                        m.name,
                        gw.error.map(|e| format!(" ({e})")).unwrap_or_default()
                    )
                })?;
            // the route as the listing shows it
            let id = r.id.as_str();
            // a gateway route runs on the gateway key; DSH's plan-billed routes are its hub's
            auth = if m.route_required && r.billing == "plan" {
                aura_core::accounts::AuthSource::Hub
            } else {
                aura_core::accounts::AuthSource::GatewayKey
            };
            if m.route_required {
                // The agent takes the model through its own config: a per-session overlay names
                // the route as its default, and the driver confirms it before any prompt.
                billing = r.billing.clone();
                model = Some(id.to_string());
                expected = Some(id.to_string());
                if o.argv_override.is_none() {
                    // aura's own DSH home and the gateway key are the whole env the agent gets
                    // beyond aura's; the composition below uses the identical env and argv.
                    let home = dshpin::aura_dsh_home().map_err(|e| {
                        anyhow!("DSH could not be pinned to {id}: {e}; nothing was started")
                    })?;
                    dshpin::check_env_files(&o.cwd, &home).map_err(|e| {
                        anyhow!("DSH could not be pinned to {id}: {e}; nothing was started")
                    })?;
                    let mut denv = dshpin::pinned_env(&home);
                    denv.push((GATEWAY_KEY_ENV.into(), read_gateway_key()?));
                    let overlay = pinned_overlay(&argv, &denv, &o.cwd, &session, id, r.ctx)?;
                    argv.extend(["--patch".into(), overlay.to_string_lossy().into_owned()]);
                    env.extend(denv);
                }
            } else if !LAUNCHER_AGENTS.contains(&m.name.as_str()) {
                bail!(
                    "rocco-agents exec cannot launch {} on a gateway route",
                    m.name
                );
            } else if o.argv_override.is_some() {
                billing = r.billing;
                model = Some(id.to_string());
                expected = Some(id.to_string());
                if m.driver == aura_core::manifest::Driver::Acp {
                    select = Some(id.to_string());
                }
            } else {
                let launcher = o
                    .launcher
                    .clone()
                    .or_else(routes::locate_rocco_agents)
                    .ok_or_else(|| anyhow!("rocco-agents not found; a gateway route needs it"))?;
                let mut v = vec![
                    launcher.to_string_lossy().into_owned(),
                    "exec".into(),
                    m.name.clone(),
                    "--route".into(),
                    id.to_string(),
                    "--session".into(),
                    session.clone(),
                    "--".into(),
                ];
                v.extend(argv);
                argv = v;
                billing = r.billing;
                model = Some(id.to_string());
                expected = Some(id.to_string());
                // The gateway agent's live metadata is read and the route's model confirmed by
                // the driver before ready, exactly as for a plan route.
                if m.driver == aura_core::manifest::Driver::Acp {
                    select = Some(id.to_string());
                }
            }
        }
    }

    if lean_grok {
        // after every route check, so a refused route writes nothing; also under the test hook,
        // so the environment a lean launch gets is the one tests see
        let lean = crate::grokhome::prepare().map_err(|e| {
            anyhow!("the lean Grok build could not be prepared: {e}; nothing was started")
        })?;
        env.extend(lean.env);
    }

    let mut spec = LaunchSpec::new(&m.name, &build_name, &session, o.cwd.clone(), argv);
    spec.route = o.route.clone();
    spec.policy = if o.ask { Policy::Ask } else { Policy::Bypass };
    spec.raw = o.raw;
    // Claude takes `--model` on the command line (or from the launcher); only Codex selects it
    // in the protocol.
    spec.env = env;
    spec.model = if m.driver == aura_core::manifest::Driver::CodexAppServer || m.route_required {
        model
    } else {
        None
    };
    // An ACP agent with no model asked for (Default, or no route) has its live model read and
    // checked before ready; the agent's own default is never trusted unseen.
    spec.verify_default = routes::lists_offered_models(m) && select.is_none() && expected.is_none();
    // Claude names each turn's model only in that turn's init: its driver checks every init
    // against what the route asked for, matched as the start matches it.
    if m.driver == aura_core::manifest::Driver::ClaudeStream {
        spec.expect_model = expected.clone();
    }
    spec.select_model = select;
    spec.rejected_ids = rejected_ids;
    Ok(Planned {
        spec,
        manifest: m.clone(),
        billing,
        auth,
        version: None,
        expected_model: expected,
        version_of: resolved,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_are_lowercase_uuids_and_differ() {
        let a = new_session_id();
        let b = new_session_id();
        assert_ne!(a, b);
        let ok = |s: &str| {
            s.len() == 36
                && s.chars().filter(|c| *c == '-').count() == 4
                && s.chars()
                    .all(|c| c == '-' || c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
                && s.as_bytes()[14] == b'4'
        };
        assert!(ok(&a) && ok(&b), "{a} {b}");
    }

    #[test]
    fn model_names_match_across_punctuation_and_prefixes() {
        assert!(model_matches("haiku-5.5", "claude-haiku-5-5"));
        assert!(model_matches("haiku", "claude-haiku-5-5"));
        assert!(model_matches("claude-opus-5-5[1m]", "claude-opus-5-5"));
        assert!(model_matches("gpt-6-astra", "gpt-6-astra"));
        assert!(model_matches("grok-4.7", "grok-4.7"));
        assert!(model_matches(
            "claude-nearai-qwen3.8-27b-abliterated",
            "qwen3.8-27b-abliterated"
        ));
        assert!(model_matches(
            "claude-nearai-qwen3.8-27b-abliterated",
            "claude-nearai-qwen3.8-27b-abliterated"
        ));
        assert!(!model_matches("haiku-5.5", "claude-opus-5-5"));
        assert!(!model_matches("gpt-6-astra", "grok-4.7"));
        assert!(!model_matches("x", ""));
    }

    /// The pairs the installed claude (2.1.325) really reports for the shipped routes, and the
    /// exact ids of other agents, match; a concrete id never matches another version of its
    /// family, while a bare alias matches any model of its family only.
    #[test]
    fn concrete_ids_match_only_their_own_version_and_aliases_their_family() {
        for (want, got) in [
            ("haiku", "claude-haiku-5-5"),
            ("haiku-5.5", "claude-haiku-5-5"),
            ("sonnet", "claude-sonnet-5-5"),
            ("claude-sonnet-5", "claude-sonnet-5"),
            ("claude-opus-5-5[1m]", "claude-opus-5-5"),
            ("claude-opus-4-8", "claude-opus-4-8"),
            ("opus", "claude-opus-5-5"),
            ("gpt-6-astra", "gpt-6-astra"),
            ("grok-4.7", "grok-4.7"),
            // an alias stands for whichever model of its family claude resolves it to
            ("sonnet", "claude-sonnet-5"),
            ("opus", "claude-opus-4-8"),
            ("sonnet", "claude-sonnet-resolved"),
            ("claude-haiku-5.5", "claude-haiku-5-5"),
            ("Claude-Sonnet-5", "claude-sonnet-5"),
        ] {
            assert!(model_matches(want, got), "{want} should accept {got}");
        }
        for (want, got) in [
            ("claude-sonnet-5", "claude-sonnet-5-5"),
            ("claude-sonnet-5-5", "claude-sonnet-5"),
            ("claude-opus-4-8", "claude-opus-5-5"),
            ("claude-opus-5-5", "claude-opus-4-8"),
            ("haiku-5.5", "claude-haiku-4-5"),
            ("claude-opus-5-5[1m]", "claude-opus-5"),
            ("claude-opus-5-5[1m]", "claude-opus-5-5-1"),
            ("gpt-6-astra", "gpt-6-astra-mini"),
            ("gpt-6-astra", "gpt-6"),
            ("grok-4.7", "grok-4"),
            ("claude-nearai-qwen3.8-27b-abliterated", "qwen3.8-27b"),
            // the same model of another gateway group is another route
            ("claude-rocco-gw-model", "claude-nearai-gw-model"),
            // an alias is its family only
            ("sonnet", "claude-opus-5-5"),
            ("haiku", "claude-sonnet-5-5"),
            ("opus", "claude-opusx-5"),
            ("sonnet", "claude-rocco-sonnet-5"),
            // a concrete id is never an alias for the agent's report
            ("claude-sonnet-5", "sonnet"),
        ] {
            assert!(!model_matches(want, got), "{want} should refuse {got}");
        }
        for m in [
            "haiku-5.5",
            "claude-opus-5-5[1m]",
            "sonnet",
            "claude-sonnet-5",
        ] {
            assert!(is_claude_family(m), "{m}");
        }
        for m in [
            "claude-nearai-gw-model",
            "claude-rocco-qwen3.8-27b-uncensored-q4",
            "gpt-6-astra",
            "claude-opusx-5",
            "",
        ] {
            assert!(!is_claude_family(m), "{m}");
        }
    }
}
