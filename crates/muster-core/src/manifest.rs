//! Agent manifests: one TOML file per agent in `agents/`, embedded in the binary. What exists on
//! one machine only (a wrapper, a second launcher) is added by the user's overlay, see
//! [`crate::overlay`].

use crate::denylist;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Driver {
    #[serde(rename = "claude-stream")]
    ClaudeStream,
    #[serde(rename = "codex-app-server")]
    CodexAppServer,
    #[serde(rename = "acp")]
    Acp,
}

impl Driver {
    /// Whether a message sent while a turn runs reaches that turn: only Codex's app-server has a
    /// steer (`turn/steer`). Claude Code holds a second user frame until its turn ends and ACP has
    /// no steer, so for those muster queues the message for the next turn.
    pub fn native_steer(self) -> bool {
        matches!(self, Driver::CodexAppServer)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Driver::ClaudeStream => "claude-stream",
            Driver::CodexAppServer => "codex-app-server",
            Driver::Acp => "acp",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BinarySpec {
    /// Looked up on `$PATH` after the candidates.
    pub name: String,
    /// Explicit locations on every OS, tried in order before `$PATH`. `~/` is expanded.
    #[serde(default)]
    pub candidates: Vec<String>,
    /// Extra locations tried after `candidates` on that OS only.
    #[serde(default)]
    pub candidates_macos: Vec<String>,
    #[serde(default)]
    pub candidates_linux: Vec<String>,
    #[serde(default)]
    pub candidates_windows: Vec<String>,
    /// Locations from the user's overlay (`<muster home>/agents.local.toml`), tried after all of
    /// the above and before `$PATH`. Never read from a manifest.
    #[serde(skip)]
    pub user_candidates: Vec<String>,
}

impl BinarySpec {
    /// The explicit locations for the OS muster is running on: the shared list, then that OS's,
    /// then the user's own.
    pub fn candidates_here(&self) -> Vec<&str> {
        let own: &[String] = if cfg!(target_os = "macos") {
            &self.candidates_macos
        } else if cfg!(windows) {
            &self.candidates_windows
        } else {
            &self.candidates_linux
        };
        self.candidates
            .iter()
            .chain(own.iter())
            .chain(self.user_candidates.iter())
            .map(String::as_str)
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Build {
    pub name: String,
    /// One human line for pickers. `{version}` is replaced by the agent's version.
    #[serde(default)]
    pub description: String,
    /// argv prefix. Empty means "the manifest's resolved binary".
    #[serde(default)]
    pub exec: Vec<String>,
    /// May `muster probe` start this build? False for builds that need sudo or an interactive login.
    #[serde(default = "yes")]
    pub probe: bool,
    /// How the executable resolves, in words.
    #[serde(default)]
    pub via: String,
    /// Evidence for `via`, with its status (PROVEN or INFERRED) and where it was read.
    #[serde(default)]
    pub proof: String,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanRoute {
    pub id: String,
    pub model: String,
    #[serde(rename = "where")]
    pub where_: String,
    pub billing: String,
    #[serde(default)]
    pub source: String,
    /// What is passed to the agent's model flag when it differs from `id` (a friendly route id
    /// such as `haiku-5.5` that the agent knows as `haiku`).
    #[serde(default)]
    pub model_arg: Option<String>,
}

impl PlanRoute {
    /// The value for the agent's `--model` / `-m` flag.
    pub fn flag_value(&self) -> &str {
        self.model_arg.as_deref().unwrap_or(&self.id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub name: String,
    pub display: String,
    pub driver: Driver,
    pub binary: BinarySpec,
    pub version_args: Vec<String>,
    /// The no-TUI command line, after the binary (and a build's prefix).
    pub headless_args: Vec<String>,
    /// Does this agent get the rocco gateway catalogue as routes?
    #[serde(default)]
    pub gateway: bool,
    /// Gateway groups this agent already reaches by itself (so they are not listed twice).
    #[serde(default)]
    pub gateway_skip_groups: Vec<String>,
    /// The agent's shipped default model, when we know it. Checked against the denylist.
    #[serde(default)]
    pub default_model: Option<String>,
    /// The agent's own default model is not trusted: muster starts it only on a route the user
    /// picked, sets that model before any prompt, and fails closed when it cannot.
    #[serde(default)]
    pub route_required: bool,
    /// Where this agent's own plan runs ("Google plan"): the `where` of every route made from the
    /// models the agent offers (over ACP, or Codex's `model/list`).
    #[serde(default)]
    pub plan_where: Option<String>,
    /// Environment muster sets on every launch of this agent (muster's sessions only; the user's own
    /// runs of the agent are unchanged). Grok: switch off its import of Claude Code's MCP
    /// servers, skills and hooks.
    #[serde(default)]
    pub launch_env: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub builds: Vec<Build>,
    #[serde(default)]
    pub plan_routes: Vec<PlanRoute>,
    #[serde(default)]
    pub notes: Vec<String>,
    /// Where the agent keeps its MCP server list (read for server NAMES only, see
    /// `muster_core::mcpconfig`).
    #[serde(default)]
    pub mcp_config: Vec<McpConfig>,
    /// What the agent loads into its context window by itself, from its own documented
    /// conventions, for muster's fill-in when the agent does not report it (`muster_core::ctxderive`).
    #[serde(default)]
    pub context: Option<ContextConv>,
}

/// Where an agent keeps what it loads into its context window by itself: instruction (memory)
/// files, skills, custom agents, commands, and its compaction rule. Read by
/// `muster_core::ctxderive`, which only ever reads file SIZES and skill/command frontmatter, never
/// copies a file's text out.
///
/// Paths: `~/x` is in the user's home, `{muster}/x` in muster's home, anything else is relative to a
/// project folder: a plain entry is looked up in every folder of the [`Walk`], `root:x` only at the
/// project root (the cwd when there is none) and `cwd:x` only in the session's folder. `a|b` takes
/// the first of the alternatives that exists. A last component `*.md` (or `*<suffix>`) takes every
/// such file in that folder; `**/*<suffix>` also the folders below it (6 levels at most).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextConv {
    /// Instruction files outside the project, in the order the agent loads them.
    #[serde(default)]
    pub memory_user: Vec<String>,
    /// Instruction files in the project, per folder of the walk (root first).
    #[serde(default)]
    pub memory_project: Vec<String>,
    /// Which project folders the agent reads them in.
    #[serde(default)]
    pub walk: Walk,
    /// A cap the agent applies to each instruction file (bytes): a larger file counts at the cap.
    #[serde(default)]
    pub memory_file_max_bytes: Option<u64>,
    /// A cap the agent applies to all project instruction files together (bytes).
    #[serde(default)]
    pub memory_project_max_bytes: Option<u64>,
    /// Skill folders: each subfolder holding a `SKILL.md` is one skill.
    #[serde(default)]
    pub skills: Vec<String>,
    /// Custom agent (subagent) folders: each `.md`, `.toml` or `.yaml` file is one agent.
    #[serde(default)]
    pub agents: Vec<String>,
    /// Custom command (prompt, workflow) folders: each `.md` or `.toml` file is one command.
    #[serde(default)]
    pub commands: Vec<String>,
    /// The agent compacts at this share of its window (0..1)...
    #[serde(default)]
    pub compaction_ratio: Option<f64>,
    /// ...or earlier, when fewer than this many tokens of the window are left.
    #[serde(default)]
    pub compaction_reserve: Option<u64>,
    /// Builds muster derives nothing for (they run with a home of their own, e.g. Grok's lean build).
    #[serde(default)]
    pub skip_builds: Vec<String>,
    /// Where each convention was read (PROVEN or INFERRED, the agent's version and source).
    #[serde(default)]
    pub proof: String,
}

/// The project folders an agent reads instruction files in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Walk {
    /// Every folder from the project root (the nearest one holding `.git`) down to the cwd; the
    /// cwd alone when there is no root or the root is the home folder.
    #[default]
    #[serde(rename = "root-to-cwd")]
    RootToCwd,
    /// As `root-to-cwd`, but with no project root the walk starts at the home folder when the cwd
    /// is inside it (Qwen Code).
    #[serde(rename = "root-or-home-to-cwd")]
    RootOrHomeToCwd,
    /// The project root and the cwd, nothing between (Copilot).
    #[serde(rename = "root-and-cwd")]
    RootAndCwd,
    /// The cwd only.
    #[serde(rename = "cwd")]
    Cwd,
}

/// One MCP config file of an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpConfig {
    /// The file (`~` is the home folder). A relative path is in the project (see [`ContextConv`]
    /// for `root:` and `cwd:`), read only where the session runs.
    pub path: String,
    /// `codex-toml` (`[mcp_servers.<name>]`) or `json-mcpServers` (`{"mcpServers": {<name>: ..}}`).
    pub format: String,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest> {
        let m: Manifest = toml::from_str(text).context("manifest does not parse")?;
        m.validate()?;
        Ok(m)
    }

    /// The registry's own checks. The denylist applies to every string in the manifest.
    pub fn validate(&self) -> Result<()> {
        if self.name.is_empty()
            || !self
                .name
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            bail!("manifest name {:?} must be lowercase ascii", self.name);
        }
        if self.binary.name.is_empty()
            || self.version_args.is_empty()
            || self.headless_args.is_empty()
        {
            bail!(
                "manifest {}: binary, version_args and headless_args are required",
                self.name
            );
        }
        if let Some(d) = &self.default_model {
            if denylist::is_banned(d) {
                bail!(
                    "manifest {}: its default model is a {}",
                    self.name,
                    denylist::BANNED_PLACEHOLDER
                );
            }
        }
        let text = serde_json::to_string(self)?;
        if denylist::is_banned(&text) {
            bail!(
                "manifest {} contains a {}",
                self.name,
                denylist::BANNED_PLACEHOLDER
            );
        }
        let mut seen = BTreeSet::new();
        for b in &self.builds {
            if !seen.insert(&b.name) {
                bail!("manifest {}: duplicate build {}", self.name, b.name);
            }
        }
        let none = ContextConv::default();
        let c = self.context.as_ref().unwrap_or(&none);
        if c.compaction_ratio.is_some_and(|r| !(r > 0.0 && r <= 1.0)) {
            bail!("manifest {}: compaction_ratio must be in (0, 1]", self.name);
        }
        let entries = c
            .memory_user
            .iter()
            .chain(&c.memory_project)
            .chain(&c.skills)
            .chain(&c.agents)
            .chain(&c.commands)
            .chain(self.mcp_config.iter().map(|m| &m.path));
        for e in entries {
            if let Err(why) = crate::ctxderive::check_entry(e) {
                bail!("manifest {}: context path {e:?}: {why}", self.name);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"
name = "fake"
display = "Fake Agent"
driver = "acp"
version_args = ["--version"]
headless_args = ["acp"]
[binary]
name = "fake"
candidates = ["~/.local/bin/fake"]
[[builds]]
name = "default"
description = "Fake {version}, as installed"
[[plan_routes]]
id = "m1"
model = "M One"
where = "vendor plan"
billing = "plan"
"#;

    #[test]
    fn parses_a_manifest() {
        let m = Manifest::parse(GOOD).unwrap();
        assert_eq!(m.name, "fake");
        assert_eq!(m.driver, Driver::Acp);
        assert_eq!(m.binary.candidates, ["~/.local/bin/fake"]);
        assert_eq!(m.binary.candidates_here()[0], "~/.local/bin/fake");
        assert_eq!(m.builds[0].name, "default");
        assert_eq!(m.builds[0].description, "Fake {version}, as installed");
        assert!(m.builds[0].probe);
        assert_eq!(m.plan_routes[0].where_, "vendor plan");
        assert_eq!(m.plan_routes[0].flag_value(), "m1");
        assert!(!m.gateway);
    }

    #[test]
    fn per_os_candidates_follow_the_shared_list() {
        let text = GOOD.replace(
            "candidates = [\"~/.local/bin/fake\"]",
            "candidates = [\"~/.local/bin/fake\"]\ncandidates_macos = [\"/opt/homebrew/bin/fake\"]\ncandidates_linux = [\"/usr/local/bin/fake\"]\ncandidates_windows = [\"~/AppData/Roaming/npm/fake.cmd\"]",
        );
        let m = Manifest::parse(&text).unwrap();
        let here = m.binary.candidates_here();
        assert_eq!(here[0], "~/.local/bin/fake");
        assert_eq!(here.len(), 2);
        let want = if cfg!(target_os = "macos") {
            "/opt/homebrew/bin/fake"
        } else if cfg!(windows) {
            "~/AppData/Roaming/npm/fake.cmd"
        } else {
            "/usr/local/bin/fake"
        };
        assert_eq!(here[1], want);
    }

    #[test]
    fn rejects_a_bad_driver_and_missing_fields() {
        assert!(Manifest::parse(&GOOD.replace("\"acp\"\nversion", "\"nope\"\nversion")).is_err());
        assert!(Manifest::parse(&GOOD.replace("headless_args = [\"acp\"]\n", "")).is_err());
        assert!(Manifest::parse(
            &GOOD.replace("name = \"fake\"\ndisplay", "name = \"Fake Name\"\ndisplay")
        )
        .is_err());
    }

    #[test]
    fn refuses_a_banned_default_or_route() {
        let banned = format!("{}-v4-flash", denylist::BANNED_FAMILY);
        let with_default = format!("default_model = \"{banned}\"\n{GOOD}");
        assert!(Manifest::parse(&with_default).is_err());
        let with_route = GOOD.replace("id = \"m1\"", &format!("id = \"{banned}\""));
        assert!(Manifest::parse(&with_route).is_err());
    }

    #[test]
    fn a_build_without_a_description_parses_with_an_empty_one() {
        let m =
            Manifest::parse(&GOOD.replace("description = \"Fake {version}, as installed\"\n", ""))
                .unwrap();
        assert_eq!(m.builds[0].description, "");
    }

    #[test]
    fn every_shipped_build_has_a_description() {
        let r = crate::registry::Registry::builtin().unwrap();
        for m in &r.agents {
            for b in &m.builds {
                assert!(!b.description.is_empty(), "{} {}", m.name, b.name);
            }
        }
    }

    #[test]
    fn duplicate_builds_are_refused() {
        let dup = format!("{GOOD}[[builds]]\nname = \"default\"\n");
        assert!(Manifest::parse(&dup).is_err());
    }
}
