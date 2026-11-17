//! Context versions of a session: what aura changed in an agent's context (MCP servers switched
//! off, skills and commands off, the system prompt added to or replaced), one version per change,
//! append-only in `<home>/sessions/<id>/context-versions.jsonl` (0600). v1 is how the session
//! started; every apply or restore adds the next version with the FULL settings it runs with, so
//! bringing back vN is a new version with vN's settings.
//!
//! A system prompt text is never kept in the versions file, an event or the API: it is written to
//! its own 0600 file next to it (`prompt-v<N>.txt`) and only its size is shown.
//!
//! Claude's MCP state is not aura's to write: `mcp_toggle` makes Claude persist it as
//! `projects[<folder>].disabledMcpServers` in its own config (`~/.claude.json`). aura only READS
//! that one key ([`read_folder_key`]) and records it in each version.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::path::{Path, PathBuf};

/// The most versions one session keeps (a guard on the file, not a limit anyone should meet).
pub const MAX_VERSIONS: usize = 500;
/// The largest Claude config aura reads the one key from (bytes).
const MAX_CONFIG: u64 = 64 << 20;
/// The longest system prompt text aura passes on (bytes).
pub const MAX_PROMPT: usize = 32 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptEdit {
    /// "append" (added after the agent's own prompt) or "replace" (instead of it).
    pub mode: String,
    /// The 0600 file next to the versions file that holds the text (`prompt-v3.txt`).
    pub file: String,
    pub chars: u64,
    pub lines: u64,
}

/// The settings a version runs with, relative to how the session started.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    /// MCP servers aura switched off (their `mcp_status` names), sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp_off: Vec<String>,
    /// Every skill and command off (Claude `--disable-slash-commands`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skills_off: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<PromptEdit>,
}

impl Changes {
    /// Whether two versions run the agent with different launch flags (a restart is needed).
    pub fn flags_differ(&self, other: &Changes) -> bool {
        self.skills_off != other.skills_off || self.system_prompt != other.system_prompt
    }

    /// One line for people: "−2 MCP · skills off · prompt +1 line".
    pub fn summary(&self) -> String {
        let mut p = Vec::new();
        if !self.mcp_off.is_empty() {
            p.push(format!("−{} MCP", self.mcp_off.len()));
        }
        if self.skills_off {
            p.push("skills and commands off".into());
        }
        if let Some(sp) = &self.system_prompt {
            let l = if sp.lines == 1 { "line" } else { "lines" };
            p.push(match sp.mode.as_str() {
                "replace" => format!("prompt replaced ({} {l})", sp.lines),
                _ => format!("prompt +{} {l}", sp.lines),
            });
        }
        if p.is_empty() {
            "as started".into()
        } else {
            p.join(" · ")
        }
    }
}

/// `projects[<folder>].disabledMcpServers` of Claude's config, as read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderKey {
    /// The folder (the session's working directory).
    pub path: String,
    /// The key's value; `None` when the folder or the key is not there.
    #[serde(rename = "disabledMcpServers")]
    pub disabled_mcp_servers: Option<Vec<String>>,
}

impl FolderKey {
    /// The servers switched off for the folder (absent = none).
    pub fn disabled(&self) -> Vec<String> {
        let mut v = self.disabled_mcp_servers.clone().unwrap_or_default();
        v.sort();
        v.dedup();
        v
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ContextVersion {
    pub n: u32,
    /// Turns the session had finished when the version was made.
    pub at_turn: u32,
    pub created_at: String,
    /// "start", "apply" or "restore".
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored_from: Option<u32>,
    pub changes: Changes,
    /// "start", "live" (no restart), "resume" (restarted on the same conversation) or
    /// "live+resume".
    pub applied_via: String,
    /// The folder's key as observed when the version was made; `None` = not observed (see
    /// `key_error`): such a version's MCP state is never brought back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_folder_key: Option<FolderKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_error: Option<String>,
    /// The agent's context total just before and just after (its own breakdown, when it has one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_before: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_after: Option<u64>,
}

/// `<home>/sessions/<id>/context-versions.jsonl`; `None` when `id` is not a session id.
pub fn path_of(home: &Path, id: &str) -> Option<PathBuf> {
    crate::transcript::dir_of(home, id).map(|d| d.join("context-versions.jsonl"))
}

/// Every version of the session, in order (none when there is no file).
pub fn load(home: &Path, id: &str) -> Vec<ContextVersion> {
    let Some(p) = path_of(home, id) else {
        return Vec::new();
    };
    crate::record::read_jsonl(&p)
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .take(MAX_VERSIONS)
        .collect()
}

/// Append one version (the file and its folder are created private).
pub fn append(home: &Path, id: &str, v: &ContextVersion) -> std::io::Result<()> {
    let p = path_of(home, id)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a session id"))?;
    if load(home, id).len() >= MAX_VERSIONS {
        return Err(std::io::Error::other("too many context versions"));
    }
    let row = serde_json::to_value(v).map_err(std::io::Error::other)?;
    crate::record::append_jsonl(&p, &row)
}

/// Check a system prompt text before it is stored: not empty, bounded, no NUL.
pub fn check_prompt(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        Err("the prompt text is empty".into())
    } else if text.len() > MAX_PROMPT {
        Err(format!("the prompt text is longer than {MAX_PROMPT} bytes"))
    } else if text.contains('\0') {
        Err("the prompt text holds a NUL".into())
    } else {
        Ok(())
    }
}

/// Store a version's system prompt text in its own new 0600 file (`prompt-v<n>.txt`).
pub fn store_prompt(
    home: &Path,
    id: &str,
    n: u32,
    mode: &str,
    text: &str,
) -> Result<PromptEdit, String> {
    check_prompt(text)?;
    if mode != "append" && mode != "replace" {
        return Err("the prompt mode is append or replace".into());
    }
    let dir = crate::transcript::dir_of(home, id).ok_or("not a session id")?;
    crate::fsx::create_private_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = format!("prompt-v{n}.txt");
    let p = dir.join(&file);
    let _ = std::fs::remove_file(&p); // a leftover of an apply that failed later
    let mut f = crate::fsx::create_new_private_file(&p).map_err(|e| e.to_string())?;
    f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(PromptEdit {
        mode: mode.into(),
        file,
        chars: text.chars().count() as u64,
        lines: text.lines().count().max(1) as u64,
    })
}

/// The path of a version's prompt file (only a name aura wrote: `prompt-v<digits>.txt`).
pub fn prompt_path(home: &Path, id: &str, p: &PromptEdit) -> Option<PathBuf> {
    let digits = p.file.strip_prefix("prompt-v")?.strip_suffix(".txt")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    crate::transcript::dir_of(home, id).map(|d| d.join(&p.file))
}

/// The Claude flags a version runs with (on a restart with `--resume`). The prompt goes by FILE,
/// so its text is never on a command line; `--system-prompt-snapshot off` makes Claude render it
/// fresh, since by default a resumed conversation reuses the prompt recorded on its first request
/// (claude 2.1.326 `--help`).
pub fn claude_flags(home: &Path, id: &str, c: &Changes) -> Result<Vec<String>, String> {
    let mut a = Vec::new();
    if c.skills_off {
        a.push("--disable-slash-commands".into());
    }
    if let Some(p) = &c.system_prompt {
        let path = prompt_path(home, id, p).ok_or("not a prompt file aura wrote")?;
        if !path.is_file() {
            return Err(format!("the prompt file {} is gone", p.file));
        }
        let flag = if p.mode == "replace" {
            "--system-prompt-file"
        } else {
            "--append-system-prompt-file"
        };
        a.extend([
            flag.to_string(),
            path.to_string_lossy().into_owned(),
            "--system-prompt-snapshot".into(),
            "off".into(),
        ]);
    }
    Ok(a)
}

/// The config file the Claude child uses: `$CLAUDE_CONFIG_DIR/.claude.json` as the child gets it
/// (its own launch environment first, else the one it inherits), else `<home>/.claude.json` with
/// `home` the home folder the child runs in.
pub fn claude_config_path(
    child_env: &[(String, String)],
    inherited_dir: Option<std::ffi::OsString>,
    home: &Path,
) -> PathBuf {
    let own = child_env
        .iter()
        .rev()
        .find(|(k, _)| k == "CLAUDE_CONFIG_DIR")
        .map(|(_, v)| std::ffi::OsString::from(v));
    match own.or(inherited_dir).filter(|v| !v.is_empty()) {
        Some(d) => PathBuf::from(d).join(".claude.json"),
        None => home.join(".claude.json"),
    }
}

/// Read ONLY `projects[<folder>].disabledMcpServers` from Claude's config. Nothing else of the
/// file leaves this function (it also holds the login).
pub fn read_folder_key(config: &Path, folder: &str) -> Result<FolderKey, String> {
    if std::fs::metadata(config).is_ok_and(|m| !m.is_file() || m.len() > MAX_CONFIG) {
        return Err("Claude's config is not a file aura reads (too large or not a file)".into());
    }
    let text = match std::fs::read_to_string(config) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return Err("Claude's config could not be read".into()),
    };
    let v: Value = if text.trim().is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).map_err(|_| "Claude's config is not JSON".to_string())?
    };
    let key = v
        .get("projects")
        .and_then(|p| p.get(folder))
        .and_then(|p| p.get("disabledMcpServers"));
    let disabled = match key {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) => Some(
            a.iter()
                .filter_map(Value::as_str)
                .map(|s| crate::sanitize::clean_trunc(s, 200))
                .collect(),
        ),
        Some(_) => return Err("disabledMcpServers is not a list".into()),
    };
    Ok(FolderKey {
        path: folder.to_string(),
        disabled_mcp_servers: disabled,
    })
}

/// A pending change set, as the UI and the CLI send it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    #[serde(default)]
    pub mcp_off: Vec<String>,
    #[serde(default)]
    pub mcp_on: Vec<String>,
    /// `Some(true)`: all skills and commands off; `Some(false)`: back on.
    #[serde(default)]
    pub skills_off: Option<bool>,
    /// Text to add after the agent's own system prompt.
    #[serde(default)]
    pub append_prompt: Option<String>,
    /// Text to use instead of the agent's own system prompt.
    #[serde(default)]
    pub replace_prompt: Option<String>,
    /// Drop the prompt edit (back to the agent's own prompt).
    #[serde(default)]
    pub clear_prompt: bool,
}

impl Pending {
    pub fn is_empty(&self) -> bool {
        self.mcp_off.is_empty()
            && self.mcp_on.is_empty()
            && self.skills_off.is_none()
            && self.append_prompt.is_none()
            && self.replace_prompt.is_none()
            && !self.clear_prompt
    }

    /// Plain checks before anything runs.
    pub fn check(&self) -> Result<(), String> {
        if self.is_empty() {
            return Err("nothing to change".into());
        }
        if self.append_prompt.is_some() && self.replace_prompt.is_some() {
            return Err("add to the prompt or replace it, not both".into());
        }
        if self.clear_prompt && (self.append_prompt.is_some() || self.replace_prompt.is_some()) {
            return Err("clear the prompt edit or set one, not both".into());
        }
        for t in [&self.append_prompt, &self.replace_prompt]
            .into_iter()
            .flatten()
        {
            check_prompt(t)?;
        }
        let mut seen = std::collections::HashSet::new();
        for n in self.mcp_off.iter().chain(&self.mcp_on) {
            if !seen.insert(n) {
                return Err(format!("{n} is named twice"));
            }
        }
        if self.mcp_off.len() + self.mcp_on.len() > 200 {
            return Err("too many MCP servers in one change".into());
        }
        for n in self.mcp_off.iter().chain(&self.mcp_on) {
            if n.trim().is_empty() || n.len() > 200 || n.chars().any(char::is_control) {
                return Err("not an MCP server name".into());
            }
            if self.mcp_off.contains(n) && self.mcp_on.contains(n) {
                return Err(format!("{n} is switched both off and on"));
            }
        }
        Ok(())
    }

    /// The MCP set after the change, from the current one.
    pub fn mcp_after(&self, now: &[String]) -> Vec<String> {
        let mut v: Vec<String> = now
            .iter()
            .filter(|n| !self.mcp_on.contains(n))
            .cloned()
            .chain(self.mcp_off.iter().cloned())
            .collect();
        v.sort();
        v.dedup();
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0b5f6a2e-1c4d-4e8f-9a7b-3d2c1e0f9a8b";

    #[test]
    fn versions_append_and_load_in_order_private() {
        let d = tempfile::tempdir().unwrap();
        for n in 1..=3 {
            let v = ContextVersion {
                n,
                reason: if n == 1 { "start" } else { "apply" }.into(),
                ..Default::default()
            };
            append(d.path(), ID, &v).unwrap();
        }
        let got = load(d.path(), ID);
        assert_eq!(got.iter().map(|v| v.n).collect::<Vec<_>>(), vec![1, 2, 3]);
        #[cfg(unix)]
        assert_eq!(
            crate::fsx::mode_bits(&path_of(d.path(), ID).unwrap()),
            Some(0o600)
        );
        assert!(path_of(d.path(), "../x").is_none());
    }

    #[test]
    fn the_prompt_text_is_kept_in_its_own_private_file_and_passed_by_path() {
        let d = tempfile::tempdir().unwrap();
        let p = store_prompt(d.path(), ID, 3, "append", "Answer in French.").unwrap();
        assert_eq!(
            (p.file.as_str(), p.lines, p.chars),
            ("prompt-v3.txt", 1, 17)
        );
        let path = prompt_path(d.path(), ID, &p).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Answer in French.");
        #[cfg(unix)]
        assert_eq!(crate::fsx::mode_bits(&path), Some(0o600));
        let c = Changes {
            system_prompt: Some(p.clone()),
            skills_off: true,
            ..Default::default()
        };
        let f = claude_flags(d.path(), ID, &c).unwrap();
        assert_eq!(f[0], "--disable-slash-commands");
        assert_eq!(f[1], "--append-system-prompt-file");
        assert!(f[2].ends_with("prompt-v3.txt"));
        assert_eq!(&f[3..], ["--system-prompt-snapshot", "off"]);
        assert!(!f.iter().any(|a| a.contains("French")), "never the text");
        // only a name aura wrote resolves
        let bad = PromptEdit {
            file: "../../.claude.json".into(),
            ..p
        };
        assert!(prompt_path(d.path(), ID, &bad).is_none());
        assert!(store_prompt(d.path(), ID, 4, "prepend", "x").is_err());
        assert!(store_prompt(d.path(), ID, 4, "append", "  ").is_err());
    }

    #[test]
    fn the_config_is_the_child_s() {
        let h = Path::new("/h");
        assert_eq!(
            claude_config_path(&[], None, h),
            Path::new("/h/.claude.json")
        );
        assert_eq!(
            claude_config_path(&[], Some("/inh".into()), h),
            Path::new("/inh/.claude.json")
        );
        let own = [("CLAUDE_CONFIG_DIR".to_string(), "/own".to_string())];
        assert_eq!(
            claude_config_path(&own, Some("/inh".into()), h),
            Path::new("/own/.claude.json")
        );
        assert_eq!(
            claude_config_path(&[], Some("".into()), h),
            Path::new("/h/.claude.json")
        );
    }

    #[test]
    fn only_the_one_scoped_key_is_read() {
        let d = tempfile::tempdir().unwrap();
        let cfg = d.path().join(".claude.json");
        std::fs::write(
            &cfg,
            r#"{"oauthAccount":{"emailAddress":"a@example.test"},"projects":{"/w":{"disabledMcpServers":["openalex"],"allowedTools":["x"]},"/v":{}}}"#,
        )
        .unwrap();
        let k = read_folder_key(&cfg, "/w").unwrap();
        assert_eq!(k.disabled_mcp_servers, Some(vec!["openalex".to_string()]));
        let shown = serde_json::to_string(&k).unwrap();
        assert!(!shown.contains("example.test") && !shown.contains("allowedTools"));
        assert_eq!(
            read_folder_key(&cfg, "/v").unwrap().disabled_mcp_servers,
            None
        );
        assert_eq!(
            read_folder_key(&cfg, "/none").unwrap().disabled(),
            Vec::<String>::new()
        );
        assert!(read_folder_key(&d.path().join("missing.json"), "/w").is_ok());
    }

    #[test]
    fn pending_changes_are_checked_and_folded() {
        let p = Pending {
            mcp_off: vec!["openalex".into()],
            mcp_on: vec!["mail".into()],
            ..Default::default()
        };
        p.check().unwrap();
        assert_eq!(
            p.mcp_after(&["mail".into(), "zotero".into()]),
            vec!["openalex".to_string(), "zotero".into()]
        );
        assert!(Pending::default().check().is_err());
        let both = Pending {
            append_prompt: Some("a".into()),
            replace_prompt: Some("b".into()),
            ..Default::default()
        };
        assert!(both.check().is_err());
        let same = Pending {
            mcp_off: vec!["x".into()],
            mcp_on: vec!["x".into()],
            ..Default::default()
        };
        assert!(same.check().is_err());
        let a = Changes::default();
        let b = Changes {
            mcp_off: vec!["openalex".into()],
            ..Default::default()
        };
        assert!(!a.flags_differ(&b), "MCP alone needs no restart");
        assert_eq!(b.summary(), "−1 MCP");
        assert_eq!(a.summary(), "as started");
    }
}
