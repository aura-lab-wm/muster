//! The registry: the built-in manifests (plus the user's overlay, see [`crate::overlay`]),
//! binary resolution, versions, and the launch gate.

use crate::manifest::{Build, Manifest};
use crate::{paths, proc, sanitize};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

/// Manifests in display order. One file per agent in `agents/`.
const BUILTIN: [(&str, &str); 9] = [
    ("claude", include_str!("../../../agents/claude.toml")),
    ("codex", include_str!("../../../agents/codex.toml")),
    ("grok", include_str!("../../../agents/grok.toml")),
    ("agy", include_str!("../../../agents/agy.toml")),
    ("qwen", include_str!("../../../agents/qwen.toml")),
    ("kimi", include_str!("../../../agents/kimi.toml")),
    ("dsh", include_str!("../../../agents/dsh.toml")),
    ("copilot", include_str!("../../../agents/copilot.toml")),
    ("muse", include_str!("../../../agents/muse.toml")),
];

#[derive(Debug, Clone)]
pub struct Registry {
    pub agents: Vec<Manifest>,
}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub path: PathBuf,
    /// "candidate" (an explicit location) or "path" (found on `$PATH`).
    pub via: &'static str,
}

impl Registry {
    pub fn builtin() -> Result<Registry> {
        let mut agents = Vec::new();
        for (name, text) in BUILTIN {
            let m =
                Manifest::parse(text).map_err(|e| anyhow::anyhow!("agents/{name}.toml: {e:#}"))?;
            if m.name != name {
                bail!("agents/{name}.toml names itself {}", m.name);
            }
            agents.push(m);
        }
        Ok(Registry { agents })
    }

    /// The built-in manifests plus the user's overlay in `muster_home`
    /// (`<muster home>/agents.local.toml`, see [`crate::overlay`]). With no such file this is
    /// [`Registry::builtin`]; a file with a mistake is an error that names it.
    pub fn load_from(muster_home: &std::path::Path) -> Result<Registry> {
        let mut r = Registry::builtin()?;
        crate::overlay::apply_from(muster_home, &mut r.agents)?;
        Ok(r)
    }

    /// [`Registry::load_from`] muster's own home (`$MUSTER_HOME`, else `~/.muster`).
    pub fn load() -> Result<Registry> {
        Registry::load_from(&paths::muster_home())
    }

    pub fn from_manifests(agents: Vec<Manifest>) -> Registry {
        Registry { agents }
    }

    pub fn get(&self, name: &str) -> Option<&Manifest> {
        self.agents.iter().find(|m| m.name == name)
    }
}

/// Find the binary: explicit candidates first (in order), then `$PATH`.
pub fn resolve(m: &Manifest) -> Option<Resolved> {
    for c in m.binary.candidates_here() {
        if let Some(p) = paths::resolve_file(&paths::expand(c)) {
            return Some(Resolved {
                path: p,
                via: "candidate",
            });
        }
    }
    paths::which(&m.binary.name).map(|p| Resolved {
        path: p,
        via: "path",
    })
}

/// The executable argv prefix of a build.
pub fn build_prefix(b: Option<&Build>, resolved: &Resolved) -> Vec<String> {
    match b {
        Some(b) if !b.exec.is_empty() => b
            .exec
            .iter()
            .enumerate()
            .map(|(i, a)| {
                if i == 0 {
                    paths::expand(a).to_string_lossy().into_owned()
                } else {
                    a.clone()
                }
            })
            .collect(),
        _ => vec![resolved.path.to_string_lossy().into_owned()],
    }
}

/// The full no-TUI command of a build.
pub fn headless_argv(m: &Manifest, b: Option<&Build>, resolved: &Resolved) -> Vec<String> {
    let mut v = build_prefix(b, resolved);
    v.extend(m.headless_args.iter().cloned());
    v
}

#[derive(Debug, Clone)]
pub struct VersionInfo {
    pub parsed: Option<String>,
    pub raw: Option<String>,
    pub error: Option<String>,
}

/// First `x.y` token in a line of `--version` output (`0.0.400.` -> `0.0.400`).
pub fn parse_version(line: &str) -> Option<String> {
    line.split(|c: char| c.is_whitespace() || c == ',' || c == '(' || c == ')')
        .map(|t| t.trim_start_matches('v').trim_end_matches('.'))
        .find(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit()) && t.contains('.'))
        .map(str::to_string)
}

/// Run the version command with a hard timeout.
pub fn version_of(m: &Manifest, r: &Resolved) -> VersionInfo {
    let mut argv = vec![r.path.to_string_lossy().into_owned()];
    argv.extend(m.version_args.iter().cloned());
    match proc::run(&argv, Duration::from_secs(10)) {
        Err(e) => VersionInfo {
            parsed: None,
            raw: None,
            error: Some(sanitize::clean_trunc(&e.to_string(), 120)),
        },
        Ok(o) if o.timed_out => VersionInfo {
            parsed: None,
            raw: None,
            error: Some("timed out".into()),
        },
        Ok(o) => {
            let text = if o.stdout.is_empty() {
                String::from_utf8_lossy(&o.stderr).into_owned()
            } else {
                o.stdout_text()
            };
            let first = text
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            let raw = sanitize::clean_trunc(first, 120);
            let parsed = parse_version(&raw);
            let error = if parsed.is_none() {
                Some(format!("exit {:?}, no version in output", o.code))
            } else {
                None
            };
            VersionInfo {
                parsed,
                raw: Some(raw),
                error,
            }
        }
    }
}

/// Resolved, versioned view of one agent (no patch state; that comes from agent-patcher).
#[derive(Debug, Clone)]
pub struct AgentInfo {
    pub name: String,
    pub display: String,
    pub driver: &'static str,
    pub installed: bool,
    pub path: Option<String>,
    pub resolved_via: Option<&'static str>,
    pub version: Option<String>,
    pub version_error: Option<String>,
    pub headless: Option<Vec<String>>,
    pub builds: Vec<Value>,
}

pub fn inspect(m: &Manifest) -> AgentInfo {
    inspect_with(m, |r| version_of(m, r))
}

/// [`inspect`], with the version answered by `version` (the saved answer of an unchanged binary,
/// see `invcache`, or [`version_of`]). Everything else is read again: it costs a few `stat`s.
pub fn inspect_with(m: &Manifest, version: impl FnOnce(&Resolved) -> VersionInfo) -> AgentInfo {
    let r = resolve(m);
    let version = r.as_ref().map(version);
    let builds = m
        .builds
        .iter()
        .map(|b| {
            let exec0 = if b.exec.is_empty() {
                r.as_ref().map(|r| r.path.clone())
            } else {
                Some(paths::expand(&b.exec[0]))
            };
            let present = exec0.as_ref().is_some_and(|p| paths::is_executable(p));
            json!({
                "name": b.name,
                "description": sanitize::clean(&b.description),
                "present": present,
                "exec": exec0.map(|p| p.to_string_lossy().into_owned()),
                "probe": b.probe,
                "via": sanitize::clean(&b.via),
                "proof": sanitize::clean(&b.proof),
            })
        })
        .collect();
    AgentInfo {
        name: m.name.clone(),
        display: m.display.clone(),
        driver: m.driver.as_str(),
        installed: r.is_some(),
        path: r.as_ref().map(|r| r.path.to_string_lossy().into_owned()),
        resolved_via: r.as_ref().map(|r| r.via),
        version: version.as_ref().and_then(|v| v.parsed.clone()),
        version_error: version.as_ref().and_then(|v| v.error.clone()),
        headless: r.as_ref().map(|r| headless_argv(m, None, r)),
        builds,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_registry_has_nine_agents_in_order() {
        let r = Registry::builtin().unwrap();
        let names: Vec<_> = r.agents.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(
            names,
            ["claude", "codex", "grok", "agy", "qwen", "kimi", "dsh", "copilot", "muse"]
        );
    }

    /// The shipped manifests hold what every install has: each build runs the agent's own
    /// resolved binary. A launcher that exists on one machine (a wrapper script, a second
    /// settings file) belongs in the user's overlay (`docs/examples/agents.local.toml`).
    #[test]
    fn every_shipped_build_runs_the_resolved_binary() {
        let r = Registry::builtin().unwrap();
        for m in &r.agents {
            assert!(!m.builds.is_empty(), "{} has no build", m.name);
            for b in &m.builds {
                assert!(
                    b.exec.is_empty(),
                    "{} build {} runs {:?}",
                    m.name,
                    b.name,
                    b.exec
                );
            }
            assert!(m.binary.user_candidates.is_empty());
        }
    }

    #[test]
    fn a_build_description_fits_one_picker_row() {
        let r = Registry::builtin().unwrap();
        for m in &r.agents {
            for b in &m.builds {
                let n = b.description.chars().count();
                assert!(
                    n <= 46,
                    "{} build {} is {n} chars: {}",
                    m.name,
                    b.name,
                    b.description
                );
            }
        }
    }

    #[test]
    fn headless_argv_matches_the_v2_table() {
        let r = Registry::builtin().unwrap();
        let args = |n: &str| r.get(n).unwrap().headless_args.join(" ");
        // v2's table lacks --verbose; claude 2.1.325 refuses stream-json output under -p without it.
        assert_eq!(args("claude"), "-p --verbose --input-format stream-json --output-format stream-json --include-partial-messages --permission-prompts host --permission-prompt-tool stdio");
        assert_eq!(args("codex"), "app-server");
        assert_eq!(args("grok"), "agent stdio");
        assert_eq!(args("agy"), "acp");
        assert_eq!(args("qwen"), "--acp");
        assert_eq!(args("kimi"), "acp");
        assert_eq!(args("dsh"), "--profile acp");
        assert_eq!(args("copilot"), "--acp");
        assert_eq!(args("muse"), "acp");
    }

    #[test]
    fn drivers_match_the_v2_table() {
        let r = Registry::builtin().unwrap();
        let d = |n: &str| r.get(n).unwrap().driver.as_str();
        assert_eq!(d("claude"), "claude-stream");
        assert_eq!(d("codex"), "codex-app-server");
        for n in ["grok", "agy", "qwen", "kimi", "dsh", "copilot", "muse"] {
            assert_eq!(d(n), "acp", "{n}");
        }
    }

    #[test]
    fn resolve_prefers_candidates_then_path() {
        let dir = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        let bin = {
            use std::os::unix::fs::PermissionsExt;
            let bin = dir.path().join("fake-agent");
            std::fs::write(&bin, "#!/bin/sh\necho 'Fake 1.2.3'\n").unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            bin
        };
        // Windows: the candidate is named without an extension; PATHEXT finds fake-agent.cmd.
        #[cfg(windows)]
        let (bin, named) = {
            let bin = dir.path().join("fake-agent.cmd");
            std::fs::write(&bin, "@echo off\r\necho Fake 1.2.3\r\n").unwrap();
            (bin, dir.path().join("fake-agent"))
        };
        #[cfg(unix)]
        let named = bin.clone();
        let text = format!(
            "name=\"fake\"\ndisplay=\"Fake\"\ndriver=\"acp\"\nversion_args=[\"--version\"]\nheadless_args=[\"acp\"]\n[binary]\nname=\"definitely-not-on-path\"\ncandidates=[\"/nonexistent/x\", '{}']\n",
            named.display()
        );
        let m = Manifest::parse(&text).unwrap();
        let r = resolve(&m).unwrap();
        assert_eq!(r.path, bin);
        assert_eq!(r.via, "candidate");
        assert_eq!(version_of(&m, &r).parsed.as_deref(), Some("1.2.3"));
        let argv = headless_argv(&m, None, &r);
        assert_eq!(argv, [bin.to_string_lossy().to_string(), "acp".to_string()]);
    }

    #[test]
    fn missing_binary_is_not_installed() {
        let text = "name=\"ghost\"\ndisplay=\"Ghost\"\ndriver=\"acp\"\nversion_args=[\"-V\"]\nheadless_args=[\"acp\"]\n[binary]\nname=\"no-such-binary-xyz\"\n";
        let m = Manifest::parse(text).unwrap();
        let i = inspect(&m);
        assert!(!i.installed && i.headless.is_none() && i.version.is_none());
    }

    #[test]
    fn version_parsing() {
        assert_eq!(
            parse_version("2.1.325 (Claude Code)").as_deref(),
            Some("2.1.325")
        );
        assert_eq!(
            parse_version("codex-cli 0.167.2").as_deref(),
            Some("0.167.2")
        );
        assert_eq!(
            parse_version("GitHub Copilot CLI 0.0.400.").as_deref(),
            Some("0.0.400")
        );
        assert_eq!(
            parse_version("grok 1.0.77 (50ca579fa996) [stable]").as_deref(),
            Some("1.0.77")
        );
        assert_eq!(
            parse_version("Muse Code 1.4.20 (1.4.20-R8619.1)").as_deref(),
            Some("1.4.20")
        );
        assert_eq!(parse_version("no digits here"), None);
    }
}
