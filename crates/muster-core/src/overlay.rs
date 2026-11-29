//! The user's own additions to the built-in registry: `<muster home>/agents.local.toml`.
//!
//! The shipped manifests (`agents/*.toml`) list only what every install of an agent has. Builds,
//! plan routes and binary locations that exist on one machine (a wrapper script, a second
//! launcher, a gateway checkout) go in this file instead. muster reads it when the registry is
//! loaded and never writes it. The file is optional; one that does not parse, has a key muster does
//! not know, names an agent the registry does not have, or repeats a built-in build or route is an
//! error naming the file, never silently ignored (a build whose `exec` was misspelt would
//! otherwise run the stock binary under that build's name).
//!
//! ```toml
//! [gateway]
//! rocco_agents = "~/src/rocco/cli/rocco-agents"  # when it is not on $PATH
//!
//! [agents.claude]
//! candidates = ["~/bin/claude"]  # tried after the manifest's own, before $PATH
//!
//! [[agents.claude.builds]]       # the fields of a manifest's [[builds]]
//! name = "lean"
//! description = "Lean launcher"
//! exec = ["~/bin/claude-lean.sh"]
//!
//! [[agents.claude.plan_routes]]  # the fields of a manifest's [[plan_routes]]
//! id = "my-model"
//! model = "My model"
//! where = "Anthropic plan"
//! billing = "subscription"
//! ```
//!
//! `docs/examples/agents.local.toml` is a complete example.

use crate::manifest::{Build, Manifest, PlanRoute};
use crate::{denylist, paths, routes};
use anyhow::{anyhow, bail, Context, Result};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The file's name in muster's home.
pub const FILE_NAME: &str = "agents.local.toml";

/// The keys a build may have (those of [`Build`]).
const BUILD_KEYS: [&str; 6] = ["name", "description", "exec", "probe", "via", "proof"];
/// The keys a plan route may have (those of [`PlanRoute`]).
const ROUTE_KEYS: [&str; 6] = ["id", "model", "where", "billing", "source", "model_arg"];

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overlay {
    #[serde(default)]
    pub gateway: GatewayOverlay,
    /// Additions per agent, by manifest name.
    #[serde(default)]
    pub agents: BTreeMap<String, AgentOverlay>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayOverlay {
    /// The `rocco-agents` launcher, for a checkout that is not on `$PATH` (`~/` is expanded).
    #[serde(default)]
    pub rocco_agents: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentOverlay {
    /// More places to look for the agent's binary, tried after the manifest's own and before
    /// `$PATH`.
    #[serde(default)]
    pub candidates: Vec<String>,
    /// More builds, after the manifest's own (its first build stays the default).
    #[serde(default)]
    builds: Vec<toml::Table>,
    /// More plan routes, after the manifest's own.
    #[serde(default)]
    plan_routes: Vec<toml::Table>,
}

/// Where the overlay of muster's home `muster_home` lives.
pub fn path_in(muster_home: &Path) -> PathBuf {
    muster_home.join(FILE_NAME)
}

/// The overlay under `muster_home`; `Ok(None)` when there is no such file.
pub fn load(muster_home: &Path) -> Result<Option<Overlay>> {
    let p = path_in(muster_home);
    let text = match std::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", p.display())),
    };
    parse(&text).map(Some)
}

/// Read the overlay under `muster_home`, if there is one, and add it to `agents`. An error names
/// the file, and never the denylisted family (its name in the file reads as the placeholder).
pub fn apply_from(muster_home: &Path, agents: &mut [Manifest]) -> Result<()> {
    let r = load(muster_home).and_then(|o| match o {
        Some(o) => o.apply(agents),
        None => Ok(()),
    });
    r.map_err(|e| {
        anyhow!(
            "{}: {}",
            path_in(muster_home).display(),
            denylist::redact(&format!("{e:#}"))
        )
    })
}

pub fn parse(text: &str) -> Result<Overlay> {
    toml::from_str(text).map_err(|e| {
        let line = e
            .span()
            .and_then(|s| text.get(..s.start))
            .map(|before| before.matches('\n').count() + 1);
        match line {
            Some(l) => anyhow!("does not parse: line {l}: {}", e.message()),
            None => anyhow!("does not parse: {}", e.message()),
        }
    })
}

/// Rows of one kind, each checked for keys outside `keys` before it is read.
fn strict<T: DeserializeOwned>(
    what: &str,
    rows: Vec<toml::Table>,
    keys: &[&str],
) -> Result<Vec<T>> {
    rows.into_iter()
        .enumerate()
        .map(|(i, t)| {
            if let Some(k) = t.keys().find(|k| !keys.contains(&k.as_str())) {
                bail!(
                    "{what} #{}: unknown key {k:?} (known: {})",
                    i + 1,
                    keys.join(", ")
                );
            }
            toml::Value::Table(t)
                .try_into()
                .map_err(|e: toml::de::Error| anyhow!("{what} #{}: {}", i + 1, e.message()))
        })
        .collect()
}

impl Overlay {
    /// Add the overlay to `agents` (the built-in manifests). Every changed manifest is checked
    /// again as a whole ([`Manifest::validate`]: duplicate builds, the denylist).
    pub fn apply(self, agents: &mut [Manifest]) -> Result<()> {
        for (name, add) in self.agents {
            let known = agents
                .iter()
                .map(|m| m.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let m = agents
                .iter_mut()
                .find(|m| m.name == name)
                .ok_or_else(|| anyhow!("[agents.{name}]: no such agent (known: {known})"))?;
            let builds: Vec<Build> = strict(
                &format!("[[agents.{name}.builds]]"),
                add.builds,
                &BUILD_KEYS,
            )?;
            let plan_routes: Vec<PlanRoute> = strict(
                &format!("[[agents.{name}.plan_routes]]"),
                add.plan_routes,
                &ROUTE_KEYS,
            )?;
            for c in &add.candidates {
                if c.trim().is_empty() {
                    bail!("[agents.{name}]: a candidate is empty");
                }
                if denylist::is_banned(c) {
                    bail!(
                        "[agents.{name}]: a candidate names a {}",
                        denylist::BANNED_PLACEHOLDER
                    );
                }
            }
            for r in plan_routes {
                if denylist::is_banned(&r.id) || denylist::is_banned(&r.model) {
                    bail!(
                        "[agents.{name}]: a plan route is a {}",
                        denylist::BANNED_PLACEHOLDER
                    );
                }
                if !routes::valid_id(&r.id) {
                    bail!("[agents.{name}]: route id {:?} is not valid", r.id);
                }
                if m.plan_routes.iter().any(|p| p.id == r.id) {
                    bail!("[agents.{name}]: plan route {:?} is listed twice", r.id);
                }
                m.plan_routes.push(r);
            }
            m.binary.user_candidates.extend(add.candidates);
            m.builds.extend(builds);
            m.validate().with_context(|| format!("[agents.{name}]"))?;
        }
        Ok(())
    }
}

/// The overlay's `[gateway] rocco_agents` under `muster_home`, when it names an executable. An
/// overlay that cannot be read names none here (the registry load reports why).
pub fn rocco_agents(muster_home: &Path) -> Option<PathBuf> {
    let p = load(muster_home).ok()??.gateway.rocco_agents?;
    let p = paths::expand(p.trim());
    paths::is_executable(&p).then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::Registry;

    fn home_with(text: &str) -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(FILE_NAME), text).unwrap();
        d
    }

    fn err(text: &str) -> String {
        let d = home_with(text);
        format!("{:#}", Registry::load_from(d.path()).unwrap_err())
    }

    #[test]
    fn no_file_is_the_built_in_registry() {
        let d = tempfile::tempdir().unwrap();
        let r = Registry::load_from(d.path()).unwrap();
        let b = Registry::builtin().unwrap();
        let builds = |r: &Registry| -> Vec<(String, String)> {
            r.agents
                .iter()
                .flat_map(|m| m.builds.iter().map(|b| (m.name.clone(), b.name.clone())))
                .collect()
        };
        assert_eq!(builds(&r), builds(&b));
        assert!(load(d.path()).unwrap().is_none());
    }

    #[test]
    fn builds_routes_and_candidates_are_added_after_the_built_in_ones() {
        let d = home_with(
            r#"
[agents.claude]
candidates = ["~/bin/my-claude"]

[[agents.claude.builds]]
name = "wrapped"
description = "My wrapper"
exec = ["~/bin/claude-wrapper", "--fast"]
probe = false

[[agents.claude.plan_routes]]
id = "my-model"
model = "My model"
where = "Anthropic plan"
billing = "subscription"
model_arg = "sonnet"
"#,
        );
        let r = Registry::load_from(d.path()).unwrap();
        let c = r.get("claude").unwrap();
        let b = Registry::builtin().unwrap();
        let c0 = b.get("claude").unwrap();
        assert_eq!(
            c.builds[0].name, c0.builds[0].name,
            "the default build stays first"
        );
        let w = c.builds.last().unwrap();
        assert_eq!(
            (w.name.as_str(), w.exec.len(), w.probe),
            ("wrapped", 2, false)
        );
        let p = c.plan_routes.last().unwrap();
        assert_eq!((p.id.as_str(), p.flag_value()), ("my-model", "sonnet"));
        assert_eq!(c.plan_routes.len(), c0.plan_routes.len() + 1);
        let here = c.binary.candidates_here();
        assert_eq!(here.last(), Some(&"~/bin/my-claude"));
        assert_eq!(here.len(), c0.binary.candidates_here().len() + 1);
        // the other agents are untouched
        assert_eq!(
            r.get("codex").unwrap().builds.len(),
            b.get("codex").unwrap().builds.len()
        );
    }

    #[test]
    fn mistakes_are_errors_that_name_the_file() {
        let e = err("[agents.nope]\ncandidates = [\"/x\"]\n");
        assert!(e.contains(FILE_NAME) && e.contains("no such agent"), "{e}");
        // a misspelt key never turns a build into the stock binary under another name
        let e = err("[[agents.claude.builds]]\nname = \"x\"\nexe = [\"/bin/sh\"]\n");
        assert!(e.contains("unknown key \"exe\""), "{e}");
        let e = err("[agents.claude]\ncandidate = [\"/x\"]\n");
        assert!(e.contains(FILE_NAME) && e.contains("candidate"), "{e}");
        let e = err("[gatway]\nrocco_agents = \"/x\"\n");
        assert!(e.contains("gatway"), "{e}");
        let e = err("[[agents.claude.builds]]\nname = \"standard\"\n");
        assert!(e.contains("duplicate build standard"), "{e}");
        let e = err("[[agents.claude.plan_routes]]\nid = \"haiku\"\nmodel = \"m\"\nwhere = \"w\"\nbilling = \"plan\"\n");
        assert!(e.contains("listed twice"), "{e}");
        let e = err("[[agents.claude.plan_routes]]\nid = \"has space\"\nmodel = \"m\"\nwhere = \"w\"\nbilling = \"plan\"\n");
        assert!(e.contains("not valid"), "{e}");
        let e = err("[[agents.claude.plan_routes]]\nid = \"m\"\n");
        assert!(e.contains("missing field"), "{e}");
        let e = err("not toml = = 1");
        assert!(e.contains("does not parse"), "{e}");
    }

    #[test]
    fn the_denylist_applies_to_the_overlay_too() {
        let b = denylist::BANNED_FAMILY;
        let e = err(&format!(
            "[[agents.qwen.plan_routes]]\nid = \"{b}-v4\"\nmodel = \"m\"\nwhere = \"w\"\nbilling = \"plan\"\n"
        ));
        assert!(e.contains(denylist::BANNED_PLACEHOLDER), "{e}");
        assert!(!e.contains(b), "the banned name is never printed: {e}");
        let e = err(&format!("[agents.qwen]\ncandidates = [\"~/bin/{b}\"]\n"));
        assert!(e.contains("candidate") && !e.contains(b), "{e}");
        // a key or an agent named after it is not echoed either
        let e = err(&format!("[agents.{b}]\ncandidates = [\"/x\"]\n"));
        assert!(e.contains("no such agent") && !e.contains(b), "{e}");
    }

    #[test]
    fn the_gateway_launcher_is_taken_only_when_it_can_run() {
        let d = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let bin = {
            use std::os::unix::fs::PermissionsExt;
            let b = d.path().join("rocco-agents");
            std::fs::write(&b, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&b, std::fs::Permissions::from_mode(0o755)).unwrap();
            b
        };
        #[cfg(windows)]
        let bin = {
            let b = d.path().join("rocco-agents.cmd");
            std::fs::write(&b, "@echo off\r\n").unwrap();
            b
        };
        let text = format!("[gateway]\nrocco_agents = '{}'\n", bin.display());
        std::fs::write(d.path().join(FILE_NAME), &text).unwrap();
        assert_eq!(rocco_agents(d.path()), Some(bin.clone()));
        std::fs::write(
            d.path().join(FILE_NAME),
            "[gateway]\nrocco_agents = '/nonexistent/rocco-agents'\n",
        )
        .unwrap();
        assert_eq!(rocco_agents(d.path()), None);
        std::fs::write(d.path().join(FILE_NAME), "broken = = toml").unwrap();
        assert_eq!(rocco_agents(d.path()), None);
        assert_eq!(rocco_agents(&d.path().join("nowhere")), None);
    }

    /// The example in the repository stays a valid overlay of the built-in registry.
    #[test]
    fn the_shipped_example_applies_cleanly() {
        let text = include_str!("../../../docs/examples/agents.local.toml");
        let d = home_with(text);
        let r = Registry::load_from(d.path()).unwrap();
        let o = parse(text).unwrap();
        assert!(o.gateway.rocco_agents.is_some());
        for (name, add) in &o.agents {
            let m = r.get(name).unwrap();
            let b = Registry::builtin().unwrap();
            let m0 = b.get(name).unwrap();
            assert_eq!(m.builds.len(), m0.builds.len() + add.builds.len(), "{name}");
        }
        for m in &r.agents {
            for b in &m.builds {
                assert!(
                    b.description.chars().count() <= 46,
                    "{} build {} does not fit one picker row",
                    m.name,
                    b.name
                );
            }
        }
    }
}
