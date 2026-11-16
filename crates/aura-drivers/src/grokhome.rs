//! The lean Grok build (`aura run grok --build lean`): Grok in aura's own Grok home, with no
//! plugins, no user skills and no MCP servers. Opt-in; the `default` build is unchanged.
//!
//! Why: a "say ok" turn on aura's default Grok launch still carried ~83k prompt tokens, almost
//! all of it the skills list (Claude Code's plugins under `~/.claude/plugins`, `~/.grok/skills`,
//! `~/.agents/skills`, `~/.cursor/skills`), and started 18 MCP servers. Grok has no switch for
//! plugins or user skills; it reads them by name from `[plugins] disabled` / `[skills] disabled`
//! in its own `config.toml`, so aura gives it a config of its own: `GROK_HOME` points at
//! `<aura home>/grok-home`, which aura owns and rewrites at every launch.
//!
//! The login (PROVEN 2026-11-16 on Grok 1.0.77, with fake logins in scratch homes; no token was
//! read or copied):
//! * `GROK_AUTH_PATH` names the login file Grok reads and saves: a sign-in with `GROK_HOME` and
//!   `GROK_AUTH_PATH` set was saved to `GROK_AUTH_PATH`, and nothing auth-related appeared in
//!   `GROK_HOME`.
//! * Grok saves the login by writing a new file and renaming it over the old one (inode and
//!   birth time change). A symlinked `$GROK_HOME/auth.json` survives that (the referent is
//!   replaced, the link stays), but passing the path needs no link at all.
//! * The refresh lock `auth.json.lock` is created next to the login file, not in `GROK_HOME`: a
//!   lean Grok and the user's own Grok take the same lock, so they never refresh the same login
//!   at once (which would reuse a refresh token).
//!
//! So the lean build passes the user's own login file by path (`GROK_AUTH_PATH`): no symlink,
//! no copy, and aura never reads it. A refresh writes the user's `auth.json` exactly as the
//! user's own Grok does. aura's Grok home must never hold an `auth.json`.
//!
//! Threat model (as for DSH's home): another user, a symlink or file planted in a directory aura
//! uses, or a project folder's files. A hostile process running as the same user is out of
//! scope: it can already edit anything aura or Grok can.

use aura_core::{fsx, paths};
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// The build name in `agents/grok.toml`.
pub const LEAN_BUILD: &str = "lean";

/// aura's Grok home, under aura's home.
pub const HOME_DIR: &str = "grok-home";

/// Entries aura never puts in its Grok home and refuses to launch with: a login of its own
/// (`auth.json`: a copy or a planted login), folders Grok loads code or prompts from (plugins
/// there are trusted automatically and can run hooks and MCP servers), and files that add
/// plugins, marketplaces, trust, servers or pinned settings.
pub const REFUSED: [&str; 16] = [
    "auth.json",
    "auth.json.lock",
    "mcp_credentials.json",
    "plugins",
    "skills",
    "agents",
    "personas",
    "rules",
    "hooks",
    "commands",
    "workflows",
    "requirements.toml",
    "settings.json",
    "lsp.json",
    ".mcp.json",
    "trusted_folders.toml",
];

/// The managed layer: no MCP server may start unless this layer names it, and it names none
/// (aura passes no MCP servers to Grok either), and no hook runs but an enforced one, so a plugin
/// the name lists miss still cannot start a server or run a hook. (`grok inspect` still lists
/// such files; these pins skip them at start and at dispatch.)
pub const MANAGED: &str = "# Written by aura for the lean Grok build; rewritten at every launch.\nallow_managed_mcp_servers_only = true\nallow_managed_hooks_only = true\n";

/// Is this the lean build of Grok?
pub fn is_lean(agent: &str, build: &str) -> bool {
    agent == "grok" && build == LEAN_BUILD
}

fn abs_env(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// The user's own Grok home, as the user's `grok` resolves it: `$GROK_HOME`, else `~/.grok`.
pub fn user_grok_home() -> PathBuf {
    abs_env("GROK_HOME").unwrap_or_else(|| paths::home().join(".grok"))
}

/// The user's own login file: `$GROK_AUTH_PATH`, else `auth.json` in the user's Grok home. It is
/// passed on unresolved, so the lock Grok takes beside it is the user's own Grok's lock.
pub fn user_auth_path() -> PathBuf {
    abs_env("GROK_AUTH_PATH").unwrap_or_else(|| user_grok_home().join("auth.json"))
}

fn private_dir(d: &Path, what: &str) -> Result<(), String> {
    fsx::create_private_dir_all(d).map_err(|_| format!("cannot create {what}"))?;
    fsx::require_private_owned_dir(d).map_err(|e| {
        format!("{what} is not a private directory of yours ({e}); refusing to use it")
    })
}

/// aura's Grok home (`<aura home>/grok-home`): absolute and canonical, 0700, owned by you and
/// never a symlink; created on first use.
pub fn aura_grok_home() -> Result<PathBuf, String> {
    let h = paths::aura_home();
    private_dir(&h, "aura's home")?;
    let h = std::fs::canonicalize(&h).map_err(|_| "cannot resolve aura's home".to_string())?;
    let d = h.join(HOME_DIR);
    private_dir(&d, "aura's Grok home")?;
    Ok(d)
}

/// `p` (or, when it does not exist, its nearest existing parent) resolved, then checked to be
/// inside `dir` (already canonical).
fn inside(p: &Path, dir: &Path) -> bool {
    let mut probe = p.to_path_buf();
    let mut rest = Vec::new();
    loop {
        if let Ok(c) = std::fs::canonicalize(&probe) {
            let mut c = c;
            for r in rest.iter().rev() {
                c.push(r);
            }
            return c.starts_with(dir);
        }
        match (probe.file_name().map(|n| n.to_os_string()), probe.parent()) {
            (Some(n), Some(parent)) => {
                rest.push(n);
                probe = parent.to_path_buf();
            }
            _ => return p.starts_with(dir),
        }
    }
}

/// Refuse any entry of [`REFUSED`] in aura's Grok home (symlinks included, never followed).
pub fn check_home(home: &Path) -> Result<(), String> {
    for name in REFUSED {
        let p = home.join(name);
        if std::fs::symlink_metadata(&p).is_ok() {
            return Err(format!(
                "aura's Grok home holds {name} ({}), which aura never puts there; remove it, or start the default build",
                p.display()
            ));
        }
    }
    Ok(())
}

/// At most `cap` bytes of a regular file (symlinks are followed: these are the user's own files).
fn read_capped(p: &Path, cap: u64) -> Option<String> {
    let f = std::fs::File::open(p).ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    let mut s = String::new();
    f.take(cap).read_to_string(&mut s).ok()?;
    Some(s)
}

fn read_json(p: &Path) -> Option<serde_json::Value> {
    serde_json::from_str(&read_capped(p, 16 << 20)?).ok()
}

fn subdirs(d: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(d) else {
        return Vec::new();
    };
    // hidden folders (`.git`, `.claude-plugin`) are never plugins or skills
    let mut v: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    v.sort();
    v
}

/// A name that may go into Grok's config: plain text of reasonable length. (It is written as a
/// TOML string, so quotes and newlines are escaped; control characters are refused outright.)
fn usable(n: &str) -> Option<String> {
    let n = n.trim();
    (!n.is_empty() && n.len() <= 200 && !n.chars().any(char::is_control)).then(|| n.to_string())
}

fn base(p: &Path) -> Option<String> {
    usable(&p.file_name()?.to_string_lossy())
}

fn manifest_name(dir: &Path, file: &str) -> Option<String> {
    for d in [".claude-plugin", ".grok-plugin"] {
        if let Some(n) = read_json(&dir.join(d).join(file))
            .as_ref()
            .and_then(|v| v.get("name"))
            .and_then(|v| v.as_str())
            .and_then(usable)
        {
            return Some(n);
        }
    }
    None
}

fn has_manifest(dir: &Path) -> bool {
    [".claude-plugin", ".grok-plugin"]
        .iter()
        .any(|d| dir.join(d).join("plugin.json").is_file())
}

/// A cache folder named for a version or a commit (`1.0.0`, `1780c5e5a552`), not a plugin.
fn version_like(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_digit())
        || (n.len() >= 7 && n.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Add a plugin directory: its folder name and its manifest's name.
fn add_plugin_dir(out: &mut BTreeSet<String>, dir: &Path) {
    out.extend(base(dir));
    out.extend(manifest_name(dir, "plugin.json"));
}

/// Add an installed plugin's folder (`cache/<marketplace>/<name>/<version>`): Grok names it by
/// the folder above the version (PROVEN on this machine's 46 cached plugins), so that folder and
/// the manifest's name, never the version itself.
fn add_installed(out: &mut BTreeSet<String>, dir: &Path) {
    out.extend(base(dir).filter(|n| !version_like(n)));
    out.extend(dir.parent().and_then(base));
    out.extend(manifest_name(dir, "plugin.json"));
}

/// Every name Grok can give a plugin it finds in Claude Code's plugin store (`~/.claude/plugins`):
/// the installed list, the known marketplaces (their index and plugin folders), the cache and
/// top-level plugin folders. A superset on purpose: a name that matches nothing disables nothing.
/// Cheap: the cache's thousands of version folders are named, never opened.
pub fn plugin_names(user_home: &Path) -> BTreeSet<String> {
    let root = user_home.join(".claude/plugins");
    let mut out = BTreeSet::new();
    if let Some(m) = read_json(&root.join("installed_plugins.json")) {
        let list = m.get("plugins").unwrap_or(&m);
        if let Some(o) = list.as_object() {
            for (k, v) in o {
                out.extend(usable(k.rsplit_once('@').map_or(k.as_str(), |(n, _)| n)));
                for e in v.as_array().into_iter().flatten() {
                    if let Some(p) = e.get("installPath").and_then(|p| p.as_str()) {
                        add_installed(&mut out, Path::new(p));
                    }
                }
            }
        }
    }
    let mut markets: BTreeSet<PathBuf> = subdirs(&root.join("marketplaces")).into_iter().collect();
    if let Some(o) = read_json(&root.join("known_marketplaces.json"))
        .as_ref()
        .and_then(|v| v.as_object())
    {
        for v in o.values() {
            if let Some(p) = v.get("installLocation").and_then(|p| p.as_str()) {
                markets.insert(PathBuf::from(p));
            }
        }
    }
    for mk in markets {
        for f in [".claude-plugin", ".grok-plugin"] {
            if let Some(list) = read_json(&mk.join(f).join("marketplace.json"))
                .as_ref()
                .and_then(|v| v.get("plugins"))
                .and_then(|v| v.as_array())
            {
                for p in list {
                    out.extend(p.get("name").and_then(|n| n.as_str()).and_then(usable));
                }
            }
        }
        if has_manifest(&mk) {
            add_plugin_dir(&mut out, &mk);
        }
        for sub in ["plugins", "external_plugins"] {
            for d in subdirs(&mk.join(sub)) {
                add_plugin_dir(&mut out, &d);
            }
        }
    }
    for mk in subdirs(&root.join("cache")) {
        for name in subdirs(&mk) {
            out.extend(base(&name));
        }
    }
    for d in subdirs(&root) {
        if has_manifest(&d) {
            add_plugin_dir(&mut out, &d);
        }
    }
    out
}

/// The `name:` of a skill file's front matter, if it has one.
fn front_matter_name(p: &Path) -> Option<String> {
    let t = read_capped(p, 64 << 10)?;
    let mut lines = t.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for l in lines {
        let l = l.trim();
        if l == "---" {
            break;
        }
        if let Some(v) = l.strip_prefix("name:") {
            return usable(v.trim().trim_matches(|c| c == '"' || c == '\''));
        }
    }
    None
}

/// The user skills Grok finds outside its own home and outside Claude's and Cursor's folders
/// (those two are switched off by environment): `~/.agents/skills/<name>/SKILL.md` and the flat
/// commands in `~/.agents/commands`. Folder and front-matter names both, as a superset.
pub fn user_skill_names(user_home: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for d in subdirs(&user_home.join(".agents/skills")) {
        out.extend(base(&d));
        out.extend(front_matter_name(&d.join("SKILL.md")));
    }
    if let Ok(rd) = std::fs::read_dir(user_home.join(".agents/commands")) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "md") {
                out.extend(p.file_stem().and_then(|s| usable(&s.to_string_lossy())));
                out.extend(front_matter_name(&p));
            }
        }
    }
    out
}

/// The user's own model choice from their Grok `config.toml` (`[models] default` and
/// `default_reasoning_effort`), so the lean build answers like the user's Grok. A default that
/// names a custom `[model.<id>]` entry (a gateway model the lean home does not define) is left out.
fn user_models(user_grok_home: &Path) -> toml::Table {
    let mut out = toml::Table::new();
    let Some(t) = read_capped(&user_grok_home.join("config.toml"), 4 << 20)
        .and_then(|s| toml::from_str::<toml::Table>(&s).ok())
    else {
        return out;
    };
    let custom = t.get("model").and_then(|m| m.as_table());
    let Some(models) = t.get("models").and_then(|m| m.as_table()) else {
        return out;
    };
    let plain = |s: &str, extra: &str| {
        !s.is_empty()
            && s.len() <= 80
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._".contains(c) || extra.contains(c))
    };
    if let Some(d) = models.get("default").and_then(|v| v.as_str()) {
        if plain(d, "") && !custom.is_some_and(|c| c.contains_key(d)) {
            out.insert("default".into(), d.into());
        }
    }
    if let Some(e) = models
        .get("default_reasoning_effort")
        .and_then(|v| v.as_str())
    {
        if plain(e, "") {
            out.insert("default_reasoning_effort".into(), e.into());
        }
    }
    out
}

/// The lean `config.toml`.
pub fn config_text(
    models: toml::Table,
    plugins: &BTreeSet<String>,
    skills: &BTreeSet<String>,
) -> String {
    let list = |s: &BTreeSet<String>| {
        let mut t = toml::Table::new();
        t.insert(
            "disabled".into(),
            toml::Value::Array(s.iter().cloned().map(toml::Value::String).collect()),
        );
        toml::Value::Table(t)
    };
    let mut cfg = toml::Table::new();
    // the official marketplace counts as already installed, so Grok does not install it (and its
    // skills) into aura's Grok home on first use
    let mut mk = toml::Table::new();
    mk.insert("official_marketplace_auto_installed".into(), true.into());
    mk.insert("default_skills_installs_purged".into(), true.into());
    cfg.insert("marketplace".into(), toml::Value::Table(mk));
    cfg.insert("models".into(), toml::Value::Table(models));
    cfg.insert("plugins".into(), list(plugins));
    cfg.insert("skills".into(), list(skills));
    format!(
        "# Written by aura for the lean Grok build; rewritten at every launch.\n{}",
        toml::to_string(&cfg).unwrap_or_default()
    )
}

/// Put `text` at `home/name`: unchanged when that is already a regular file with this text, else
/// written to a new private temp file (`O_CREAT|O_EXCL|O_NOFOLLOW`, 0600) and renamed over it,
/// so a symlink planted there is replaced, never followed.
fn put(home: &Path, name: &str, text: &str) -> Result<(), String> {
    let path = home.join(name);
    if let Ok(m) = std::fs::symlink_metadata(&path) {
        if m.file_type().is_file()
            && fsx::mode_bits(&path).is_none_or(|b| b == 0o600)
            && std::fs::read_to_string(&path).is_ok_and(|t| t == text)
        {
            return Ok(());
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = home.join(format!(".{name}.aura-{}-{nanos}", std::process::id()));
    let written = fsx::create_new_private_file(&tmp).and_then(|mut f| {
        f.write_all(text.as_bytes())?;
        f.sync_all()
    });
    let done = written.and_then(|_| std::fs::rename(&tmp, &path));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done.map_err(|e| format!("cannot write {name} in aura's Grok home ({e})"))
}

/// The user's agent id (`agent_id` in the user's Grok home) when it is a plain id, so the lean
/// Grok is the same machine to xAI (telemetry and experiment buckets) as the user's own.
fn agent_id(user_grok_home: &Path) -> Option<String> {
    let t = read_capped(&user_grok_home.join("agent_id"), 128)?;
    let t = t.trim();
    (t.len() >= 8 && t.len() <= 64 && t.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
        .then(|| t.to_string())
}

/// What a lean launch adds to the agent's environment.
#[derive(Debug, Clone)]
pub struct Lean {
    pub home: PathBuf,
    pub env: Vec<(String, String)>,
    pub plugins: usize,
    pub skills: usize,
}

/// Make aura's Grok home ready for a launch and return the environment that points Grok at it.
/// Fails closed: a home that is not a private directory of yours, a refused entry in it, or a
/// user Grok home or login path inside it starts nothing.
pub fn prepare() -> Result<Lean, String> {
    let home = aura_grok_home()?;
    let user = user_grok_home();
    let auth = user_auth_path();
    if inside(&user, &home) || inside(&auth, &home) {
        return Err(format!(
            "the user's Grok home or login file ({}) points into aura's Grok home; the lean build uses the login of your own Grok, never one of its own",
            auth.display()
        ));
    }
    check_home(&home)?;
    let uh = paths::home();
    let plugins = plugin_names(&uh);
    let skills = user_skill_names(&uh);
    put(
        &home,
        "config.toml",
        &config_text(user_models(&user), &plugins, &skills),
    )?;
    put(&home, "managed_config.toml", MANAGED)?;
    let mut env = vec![
        ("GROK_HOME".to_string(), home.to_string_lossy().into_owned()),
        (
            "GROK_AUTH_PATH".to_string(),
            auth.to_string_lossy().into_owned(),
        ),
        (
            "GROK_CURSOR_SKILLS_ENABLED".to_string(),
            "false".to_string(),
        ),
    ];
    if let Some(id) = agent_id(&user) {
        env.push(("GROK_AGENT_ID".into(), id));
    }
    Ok(Lean {
        home,
        env,
        plugins: plugins.len(),
        skills: skills.len(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_with_control_characters_are_never_written() {
        assert_eq!(usable("  ecc "), Some("ecc".into()));
        assert_eq!(usable("a\"b]"), Some("a\"b]".into()));
        assert_eq!(usable("a\nb"), None);
        assert_eq!(usable("a\u{7f}"), None);
        assert_eq!(usable(""), None);
        assert_eq!(usable(&"x".repeat(201)), None);
    }

    #[test]
    fn the_config_is_valid_toml_whatever_the_names() {
        let names: BTreeSet<String> = ["a\"]\n[mcp_servers.x]", "b\\", "ünï", "plain"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let t = config_text(toml::Table::new(), &names, &names);
        let v: toml::Table = toml::from_str(&t).unwrap();
        assert!(v.get("mcp_servers").is_none());
        let got: BTreeSet<String> = v["plugins"]["disabled"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap().to_string())
            .collect();
        assert_eq!(got, names);
    }

    #[test]
    fn only_the_lean_build_of_grok_is_lean() {
        assert!(is_lean("grok", "lean"));
        assert!(!is_lean("grok", "default"));
        assert!(!is_lean("claude", "lean"));
    }
}
