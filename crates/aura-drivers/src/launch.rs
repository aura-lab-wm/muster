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
use aura_core::{denylist, sanitize};
use std::path::PathBuf;

/// The agents `rocco-agents exec` can launch on a gateway route.
pub const LAUNCHER_AGENTS: [&str; 5] = ["claude", "codex", "grok", "kimi", "qwen"];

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
}

#[derive(Debug, Clone)]
pub struct Planned {
    pub spec: LaunchSpec,
    pub manifest: Manifest,
    pub billing: String,
    pub version: Option<String>,
    /// What the route asked for, to compare with the model the agent reports.
    pub expected_model: Option<String>,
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

/// Does the model an agent reports correspond to the route that was asked for? Ids are
/// compared with punctuation folded (`haiku-5.5` ~ `claude-haiku-5-5`) and the gateway's
/// `claude-<group>-` prefix optional.
pub fn model_matches(expected: &str, reported: &str) -> bool {
    let (e, r) = (norm(expected), norm(reported));
    if e.is_empty() || r.is_empty() {
        return false;
    }
    let mut variants = vec![e.clone()];
    if let Some(x) = e.strip_prefix("claude-") {
        variants.push(x.to_string());
        for g in ["nearai-", "rocco-", "mac-", "mlx-", "abliteration-"] {
            if let Some(y) = x.strip_prefix(g) {
                variants.push(y.to_string());
            }
        }
    }
    variants
        .iter()
        .any(|v| r.contains(v.as_str()) || (r.len() >= 4 && v.contains(r.as_str())))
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
    reg.launch_gate(m)
        .map_err(|why| anyhow!("{} refused to start: {why}", m.name))?;
    let resolved = match o.argv_override {
        Some(_) => None,
        None => Some(registry::resolve(m).ok_or_else(|| anyhow!("{} is not installed", m.name))?),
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

    let mut billing = "default".to_string();
    let mut model = None;
    let mut expected = None;
    if let Some(id) = o.route.as_deref() {
        if !routes::valid_id(id) {
            bail!("route id {:?} is not valid", sanitize::clean_trunc(id, 40));
        }
        if denylist::is_banned(id) {
            bail!("{}", denylist::BANNED_PLACEHOLDER);
        }
        if let Some(p) = m.plan_routes.iter().find(|p| p.id == id) {
            billing = p.billing.clone();
            model = Some(p.flag_value().to_string());
            expected = Some(p.id.clone());
            if m.driver == aura_core::manifest::Driver::ClaudeStream && o.argv_override.is_none() {
                argv.extend(["--model".into(), p.flag_value().to_string()]);
            }
        } else {
            if !m.gateway {
                bail!(
                    "{} has no route {:?}",
                    m.name,
                    sanitize::clean_trunc(id, 60)
                );
            }
            let gw = gateway();
            let r = routes::routes_for(m, &gw.models)
                .routes
                .into_iter()
                .find(|r| r.kind == "gateway" && r.id == id)
                .ok_or_else(|| {
                    anyhow!(
                        "route {:?} is not a plan route of {} or in the gateway catalogue{}",
                        sanitize::clean_trunc(id, 60),
                        m.name,
                        gw.error.map(|e| format!(" ({e})")).unwrap_or_default()
                    )
                })?;
            if !LAUNCHER_AGENTS.contains(&m.name.as_str()) {
                bail!(
                    "rocco-agents exec cannot launch {} on a gateway route",
                    m.name
                );
            }
            if o.argv_override.is_some() {
                billing = r.billing;
                model = Some(id.to_string());
                expected = Some(id.to_string());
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
            }
        }
    }

    let version = resolved
        .as_ref()
        .and_then(|r| registry::version_of(m, r).parsed);
    let mut spec = LaunchSpec::new(&m.name, &build_name, &session, o.cwd.clone(), argv);
    spec.route = o.route.clone();
    spec.policy = if o.ask { Policy::Ask } else { Policy::Bypass };
    spec.raw = o.raw;
    // Claude takes `--model` on the command line (or from the launcher); only Codex selects it
    // in the protocol.
    spec.model = if m.driver == aura_core::manifest::Driver::CodexAppServer {
        model
    } else {
        None
    };
    Ok(Planned {
        spec,
        manifest: m.clone(),
        billing,
        version,
        expected_model: expected,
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
}
