//! What an agent loads into its context window by itself, derived by aura for an agent that does
//! not report it: its instruction (memory) files and their sizes, its skills, custom agents and
//! commands, its MCP servers (names only, through [`crate::mcpconfig`]) and its compaction rule.
//! The conventions come from the agent's own docs or source, one `[context]` table per manifest
//! (`agents/*.toml`), each with its proof.
//!
//! A session's folder is untrusted (a cloned repo can hold symlinks, FIFOs, huge files, deep trees),
//! so (the adversarial pass):
//! - only the places a manifest names are looked at, never a path from a request or an event;
//! - every path is canonicalised and must stay inside its base: the user's home for `~/` entries,
//!   aura's home for `{aura}/`, the top of the project walk for project entries; a symlink that
//!   leaves its base is skipped;
//! - only regular files count, and a file's size comes from its metadata; the only bytes ever read
//!   are the first 4 KiB of a skill, agent or command file, for the length of its name and
//!   description (never returned);
//! - every walk and listing is bounded (folder levels, entries per folder, files, depth).
//!
//! What leaves this module: instruction file paths (`~/` for the home, as Claude Code shows them),
//! counts and token estimates.

use crate::event::{ContextCount, ContextFile};
use crate::manifest::{ContextConv, McpConfig, Walk};
use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Project folder levels walked at most.
const MAX_DEPTH: usize = 64;
/// Entries looked at in one folder listing.
const MAX_LIST: usize = 4096;
/// Instruction files kept.
const MAX_FILES: usize = 500;
/// Skills, agents or commands counted (each).
const MAX_ITEMS: usize = 5000;
/// Bytes read from a skill, agent or command file for its frontmatter.
const HEAD_BYTES: u64 = 4096;
/// Folder levels below a `**` glob.
const GLOB_DEPTH: usize = 6;
/// Folder levels of a commands folder (namespaced commands such as `git/commit.toml`).
const COMMAND_DEPTH: usize = 3;

/// Tokens in `n` bytes or characters of text: one per four, rounded up (the rule Qwen Code's own
/// estimator uses, `TOKEN_TO_CHAR_RATIO = 4`, and Claude Code's rough count). An estimate.
pub fn est_tokens(n: u64) -> u64 {
    n.div_ceil(4)
}

/// What aura found. `None`: the agent has no convention aura knows for it (or the build is one
/// aura does not derive for); `Some` with nothing in it: aura looked and there is none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Derived {
    pub memory: Option<Vec<ContextFile>>,
    pub skills: Option<ContextCount>,
    pub agents: Option<ContextCount>,
    pub commands: Option<ContextCount>,
    /// MCP server names from the agent's config files.
    pub mcp: Option<Vec<String>>,
    /// The compaction rule: a share of the window, and the tokens it keeps free at least.
    pub compaction: Option<(f64, Option<u64>)>,
}

impl Derived {
    /// Where the agent compacts in a window of `window` tokens: `ratio × window`, or earlier when
    /// that leaves fewer than `reserve` tokens free. `None` without a rule or a window.
    pub fn threshold(&self, window: u64) -> Option<u64> {
        let (ratio, reserve) = self.compaction?;
        if window == 0 {
            return None;
        }
        let by_ratio = (ratio * window as f64).floor() as u64;
        Some(match reserve {
            Some(r) if r < window => by_ratio.min(window - r),
            _ => by_ratio,
        })
    }
}

/// Where to look: the user's home, aura's home and the session's folder.
pub struct Places<'a> {
    pub user_home: &'a Path,
    pub aura_home: &'a Path,
    pub cwd: &'a Path,
}

/// A manifest path entry is well formed: relative inside its base (no `..`, no root, no drive),
/// and a glob only as the last component (`*<suffix>`), optionally after one `**`.
pub fn check_entry(entry: &str) -> Result<(), &'static str> {
    let (_, rest) = scope_of(entry);
    for alt in rest.split('|') {
        if alt.is_empty() {
            return Err("an empty path");
        }
        if alt.starts_with(['/', '\\']) || alt.contains(':') || alt.contains('~') {
            return Err("not a relative path");
        }
        let parts: Vec<&str> = alt.split(['/', '\\']).collect();
        for (i, p) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            if p.is_empty() || *p == "." || *p == ".." {
                return Err("an empty, `.` or `..` component");
            }
            if *p == "**" {
                if i + 2 != parts.len() {
                    return Err("`**` only right before the last component");
                }
            } else if p.contains('*') && !(last && p.starts_with('*') && !p[1..].contains('*')) {
                return Err("a glob other than a last `*<suffix>`");
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Scope {
    User,
    Aura,
    Each,
    Root,
    Cwd,
}

fn scope_of(entry: &str) -> (Scope, &str) {
    if let Some(r) = entry.strip_prefix("~/") {
        (Scope::User, r)
    } else if let Some(r) = entry.strip_prefix("{aura}/") {
        (Scope::Aura, r)
    } else if let Some(r) = entry.strip_prefix("root:") {
        (Scope::Root, r)
    } else if let Some(r) = entry.strip_prefix("cwd:") {
        (Scope::Cwd, r)
    } else {
        (Scope::Each, entry)
    }
}

fn canon(p: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(p).ok()
}

/// The nearest folder at or above `dir` that holds a `.git` (folder or file).
fn project_root(dir: &Path) -> Option<PathBuf> {
    let mut d = Some(dir);
    for _ in 0..MAX_DEPTH {
        let here = d?;
        if std::fs::symlink_metadata(here.join(".git")).is_ok() {
            return Some(here.to_path_buf());
        }
        d = here.parent();
    }
    None
}

/// The project folders of a session, canonical.
struct Project {
    /// What every project path must stay inside: the first folder of the walk.
    top: PathBuf,
    /// The project root, or the cwd when there is none.
    root: PathBuf,
    cwd: PathBuf,
    /// The walk, broad to specific.
    dirs: Vec<PathBuf>,
}

fn project(walk: Walk, cwd: &Path, home: Option<&Path>) -> Project {
    // the home folder or the filesystem root is no project root (Grok's rule; Qwen treats a home
    // cwd on its own too)
    let root = project_root(cwd).filter(|r| Some(r.as_path()) != home && r.parent().is_some());
    let chain = |top: &Path| -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = cwd
            .ancestors()
            .take(MAX_DEPTH)
            .take_while(|a| a.starts_with(top))
            .map(Path::to_path_buf)
            .collect();
        v.reverse();
        v
    };
    let dirs = match (walk, &root) {
        (Walk::Cwd, _) => vec![cwd.to_path_buf()],
        (Walk::RootAndCwd, Some(r)) if r != cwd => vec![r.clone(), cwd.to_path_buf()],
        (Walk::RootAndCwd, _) => vec![cwd.to_path_buf()],
        (Walk::RootToCwd | Walk::RootOrHomeToCwd, Some(r)) => chain(r),
        (Walk::RootOrHomeToCwd, None) => match home {
            Some(h) if cwd.starts_with(h) => chain(h),
            _ => vec![cwd.to_path_buf()],
        },
        (Walk::RootToCwd, None) => vec![cwd.to_path_buf()],
    };
    let dirs = if dirs.is_empty() {
        vec![cwd.to_path_buf()]
    } else {
        dirs
    };
    Project {
        top: dirs[0].clone(),
        root: root.unwrap_or_else(|| cwd.to_path_buf()),
        cwd: cwd.to_path_buf(),
        dirs,
    }
}

/// Of two folders where one holds the other, the one that holds it (the walk's top and the project
/// root: a `cwd` walk starts below the root, a home walk above it).
fn outer(a: &Path, b: &Path) -> PathBuf {
    if a.starts_with(b) {
        b.to_path_buf()
    } else {
        a.to_path_buf()
    }
}

/// The canonical form of `p` when it exists and stays inside `base` (`base` is canonical).
fn inside(p: &Path, base: &Path) -> Option<PathBuf> {
    canon(p).filter(|c| c.starts_with(base))
}

/// A regular file inside `base`: the path as the agent names it (a link keeps its own name), and
/// its size. Confined by its canonical form.
fn regular_file(p: &Path, base: &Path) -> Option<(PathBuf, u64)> {
    let c = inside(p, base)?;
    let m = std::fs::metadata(&c).ok()?;
    m.is_file().then(|| (p.to_path_buf(), m.len()))
}

/// The file's name as the folder lists it: on a case-insensitive disk `Agents.md` finds
/// `AGENTS.md`, and the page shows the file's own name.
fn on_disk_name(c: PathBuf) -> PathBuf {
    let (Some(dir), Some(name)) = (c.parent(), c.file_name().and_then(|n| n.to_str())) else {
        return c;
    };
    let names = list(dir);
    if names.iter().any(|(n, _)| n == name) {
        return c;
    }
    match names.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
        Some((n, _)) => dir.join(n),
        None => c,
    }
}

/// One key per file on disk: two names of the same file (a case-insensitive disk, a hard link,
/// a symlink inside the project) count once.
fn identity(p: &Path) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(m) = std::fs::metadata(p) {
            return format!("{}:{}", m.dev(), m.ino());
        }
    }
    p.to_string_lossy().to_lowercase()
}

fn folder(p: &Path, base: &Path) -> Option<PathBuf> {
    inside(p, base).filter(|c| c.is_dir())
}

/// The entries of a folder, sorted by name, at most [`MAX_LIST`].
fn list(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut v: Vec<(String, PathBuf)> = rd
        .take(MAX_LIST)
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            Some((name, e.path()))
        })
        .collect();
    v.sort();
    v
}

/// Files an entry names under `base` (each confined to `confine`), in order.
fn files_of(base: &Path, rest: &str, confine: &Path, out: &mut Vec<(PathBuf, u64)>) {
    for alt in rest.split('|') {
        let before = out.len();
        expand(base, alt, confine, out);
        if out.len() > before {
            return;
        }
    }
}

fn expand(base: &Path, alt: &str, confine: &Path, out: &mut Vec<(PathBuf, u64)>) {
    let parts: Vec<&str> = alt.split(['/', '\\']).collect();
    let Some((last, dirs)) = parts.split_last() else {
        return;
    };
    let Some(suffix) = last.strip_prefix('*') else {
        if let Some(f) = regular_file(&base.join(alt), confine) {
            out.push(f);
        }
        return;
    };
    let deep = dirs.last() == Some(&"**");
    let dir: PathBuf = dirs
        .iter()
        .filter(|d| **d != "**")
        .fold(base.to_path_buf(), |p, d| p.join(d));
    let Some(dir) = folder(&dir, confine) else {
        return;
    };
    glob(
        &dir,
        suffix,
        if deep { GLOB_DEPTH } else { 0 },
        confine,
        out,
    );
}

fn glob(dir: &Path, suffix: &str, depth: usize, confine: &Path, out: &mut Vec<(PathBuf, u64)>) {
    for (name, p) in list(dir) {
        if out.len() >= MAX_FILES {
            return;
        }
        if name.starts_with('.') {
            continue;
        }
        if name.ends_with(suffix) {
            if let Some(f) = regular_file(&p, confine) {
                out.push(f);
                continue;
            }
        }
        if depth > 0 {
            if let Some(d) = folder(&p, confine) {
                glob(&d, suffix, depth - 1, confine, out);
            }
        }
    }
}

/// `~/...` for a path in the home folder, the path otherwise (no `\\?\` prefix on Windows).
fn shown(p: &Path, home: Option<&Path>) -> String {
    let s = |p: &Path| {
        let t = p.to_string_lossy().into_owned();
        t.strip_prefix(r"\\?\").map(str::to_string).unwrap_or(t)
    };
    match home.and_then(|h| p.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", s(rest).replace('\\', "/")),
        None => s(p),
    }
}

/// Listing tokens already counted, by file, size and modification time: a folder of hundreds of
/// skills is read once, later derivations only look at the files' metadata.
type Memo = std::sync::Mutex<std::collections::HashMap<(PathBuf, String, u64, u128), u64>>;
const MAX_MEMO: usize = 20_000;

fn memo() -> &'static Memo {
    static M: std::sync::OnceLock<Memo> = std::sync::OnceLock::new();
    M.get_or_init(Default::default)
}

/// The token count a listing entry (skill, agent, command) costs: its name and description as the
/// agent lists them, from the file's frontmatter (`name:`/`description:` or TOML `name =`).
fn listing_tokens(file: &Path, fallback: &str) -> u64 {
    let Ok(m) = std::fs::metadata(file) else {
        return est_tokens(fallback.chars().count() as u64 + 4);
    };
    let mtime = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    let key = (file.to_path_buf(), fallback.to_string(), m.len(), mtime);
    if let Some(n) = memo().lock().ok().and_then(|c| c.get(&key).copied()) {
        return n;
    }
    let n = listing_tokens_read(file, fallback);
    if let Ok(mut c) = memo().lock() {
        if c.len() >= MAX_MEMO {
            c.clear();
        }
        c.insert(key, n);
    }
    n
}

fn listing_tokens_read(file: &Path, fallback: &str) -> u64 {
    let mut raw = Vec::new();
    if let Some(f) = open_regular(file) {
        let _ = f.take(HEAD_BYTES).read_to_end(&mut raw);
    }
    // the cut at 4 KiB can split a character: read what is text
    let head = String::from_utf8_lossy(&raw);
    let (mut name, mut desc): (Option<String>, Option<String>) = (None, None);
    let lines: Vec<&str> = head.lines().take(120).collect();
    let mut i = 0;
    while i < lines.len() {
        let l = lines[i].trim();
        if let Some(v) = value_of(l, "name") {
            name.get_or_insert(v.to_string());
        } else if let Some(v) = value_of(l, "description") {
            if desc.is_none() {
                let mut d = v.to_string();
                if matches!(v, "" | ">" | ">-" | "|" | "|-") {
                    // a folded or literal block: the indented lines that follow
                    d.clear();
                    while i + 1 < lines.len()
                        && lines[i + 1].starts_with([' ', '\t'])
                        && !lines[i + 1].trim().is_empty()
                    {
                        i += 1;
                        d.push_str(lines[i].trim());
                        d.push(' ');
                    }
                }
                desc = Some(d);
            }
        }
        i += 1;
    }
    let n = name.as_deref().unwrap_or(fallback).chars().count();
    let d = desc.as_deref().map_or(0, |d| d.chars().count());
    est_tokens((n + d + 4) as u64)
}

/// Open a file for reading only if what was opened is a regular file. On Unix the open does not
/// block: a file swapped for a FIFO after the folder was listed cannot hang the reader.
fn open_regular(file: &Path) -> Option<std::fs::File> {
    let mut o = std::fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NONBLOCK);
    }
    let f = o.open(file).ok()?;
    f.metadata().ok()?.is_file().then_some(f)
}

fn value_of<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.strip_prefix(key)?.trim_start();
    let rest = rest.strip_prefix(':').or_else(|| rest.strip_prefix('='))?;
    Some(rest.trim().trim_matches(|c| c == '"' || c == '\''))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Skills,
    Agents,
    Commands,
}

/// Items (skills, agents, commands) in the folders a list of entries names, by name (the first
/// folder with a name wins, as the agents do).
fn items(entries: &[String], kind: Kind, b: &Bases) -> Option<ContextCount> {
    if entries.is_empty() {
        return None;
    }
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut tokens = 0u64;
    for e in entries {
        for (dir, confine) in b.folders(e) {
            match kind {
                Kind::Skills => {
                    for (name, p) in list(&dir) {
                        if seen.len() >= MAX_ITEMS {
                            break;
                        }
                        if name.starts_with('.') || seen.contains(&name) {
                            continue;
                        }
                        let Some(d) = folder(&p, &confine) else {
                            continue;
                        };
                        if let Some((f, _)) = regular_file(&d.join("SKILL.md"), &confine) {
                            tokens += listing_tokens(&f, &name);
                            seen.insert(name);
                        }
                    }
                }
                Kind::Agents | Kind::Commands => {
                    let exts: &[&str] = if kind == Kind::Agents {
                        &["md", "toml", "yaml", "yml"]
                    } else {
                        &["md", "toml"]
                    };
                    let depth = if kind == Kind::Agents {
                        0
                    } else {
                        COMMAND_DEPTH
                    };
                    files_in(&dir, "", exts, depth, &confine, &mut seen, &mut tokens);
                }
            }
        }
    }
    Some(ContextCount {
        count: seen.len() as u64,
        tokens,
    })
}

fn files_in(
    dir: &Path,
    prefix: &str,
    exts: &[&str],
    depth: usize,
    confine: &Path,
    seen: &mut BTreeSet<String>,
    tokens: &mut u64,
) {
    for (name, p) in list(dir) {
        if seen.len() >= MAX_ITEMS {
            return;
        }
        if name.starts_with('.') {
            continue;
        }
        let stem = exts.iter().find_map(|x| {
            name.strip_suffix(x)
                .and_then(|s| s.strip_suffix('.'))
                .filter(|s| !s.is_empty())
        });
        if let Some(stem) = stem {
            let key = format!("{prefix}{}", stem.trim_end_matches(".agent"));
            if !seen.contains(&key) {
                if let Some((f, _)) = regular_file(&p, confine) {
                    *tokens += listing_tokens(&f, &key);
                    seen.insert(key);
                }
            }
        } else if depth > 0 {
            if let Some(d) = folder(&p, confine) {
                files_in(
                    &d,
                    &format!("{prefix}{name}:"),
                    exts,
                    depth - 1,
                    confine,
                    seen,
                    tokens,
                );
            }
        }
    }
}

/// The canonical bases entries resolve against.
struct Bases {
    home: Option<PathBuf>,
    aura: Option<PathBuf>,
    project: Option<Project>,
}

impl Bases {
    /// (base folder, confine) pairs a FILE entry is looked up in, in order.
    fn file_bases(&self, scope: Scope) -> Vec<(PathBuf, PathBuf)> {
        match scope {
            Scope::User => self.home.iter().map(|h| (h.clone(), h.clone())).collect(),
            Scope::Aura => self.aura.iter().map(|h| (h.clone(), h.clone())).collect(),
            Scope::Each => self
                .project
                .iter()
                .flat_map(|p| p.dirs.iter().map(|d| (d.clone(), p.top.clone())))
                .collect(),
            Scope::Root => self
                .project
                .iter()
                .map(|p| (p.root.clone(), outer(&p.top, &p.root)))
                .collect(),
            Scope::Cwd => self
                .project
                .iter()
                .map(|p| (p.cwd.clone(), p.top.clone()))
                .collect(),
        }
    }

    /// (folder, confine) pairs a FOLDER entry names, existing ones only: a plain project entry is
    /// looked up at the project root and in the cwd.
    fn folders(&self, entry: &str) -> Vec<(PathBuf, PathBuf)> {
        let (scope, rest) = scope_of(entry);
        let bases: Vec<(PathBuf, PathBuf)> = match scope {
            Scope::Each => self
                .project
                .iter()
                .flat_map(|p| {
                    let mut v = vec![(p.root.clone(), outer(&p.top, &p.root))];
                    if p.cwd != p.root {
                        v.push((p.cwd.clone(), p.top.clone()));
                    }
                    v
                })
                .collect(),
            s => self.file_bases(s),
        };
        let mut out: Vec<(PathBuf, PathBuf)> = Vec::new();
        for (base, confine) in bases {
            for alt in rest.split('|') {
                if let Some(d) = folder(&base.join(alt), &confine) {
                    if !out.iter().any(|(x, _)| *x == d) {
                        out.push((d, confine.clone()));
                    }
                    break;
                }
            }
        }
        out
    }
}

/// Everything aura can tell about what the agent loads by itself, for one session.
pub fn derive(conv: Option<&ContextConv>, mcp: &[McpConfig], build: &str, at: &Places) -> Derived {
    if conv.is_some_and(|c| c.skip_builds.iter().any(|b| b == build)) {
        return Derived::default();
    }
    let home = canon(at.user_home);
    let walk = conv.map(|c| c.walk).unwrap_or_default();
    let b = Bases {
        aura: canon(at.aura_home),
        project: canon(at.cwd)
            .filter(|c| c.is_dir())
            .map(|cwd| project(walk, &cwd, home.as_deref())),
        home,
    };
    let mut d = Derived {
        mcp: (!mcp.is_empty()).then(|| mcp_names(mcp, &b)),
        ..Derived::default()
    };
    let Some(c) = conv else {
        return d;
    };
    if !c.memory_user.is_empty() || !c.memory_project.is_empty() {
        d.memory = Some(memory(c, &b));
    }
    d.skills = items(&c.skills, Kind::Skills, &b);
    d.agents = items(&c.agents, Kind::Agents, &b);
    d.commands = items(&c.commands, Kind::Commands, &b);
    d.compaction = c.compaction_ratio.map(|r| (r, c.compaction_reserve));
    d
}

fn memory(c: &ContextConv, b: &Bases) -> Vec<ContextFile> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out: Vec<ContextFile> = Vec::new();
    let file_cap = c.memory_file_max_bytes.unwrap_or(u64::MAX);
    let mut project_left = c.memory_project_max_bytes.unwrap_or(u64::MAX);
    let mut add = |entries: &[String], user: bool, b: &Bases| {
        // project entries go folder by folder (root first), every entry in each folder
        let mut by_base: Vec<(PathBuf, PathBuf, &str)> = Vec::new();
        if user {
            for e in entries {
                let (scope, rest) = scope_of(e);
                for (base, confine) in b.file_bases(scope) {
                    by_base.push((base, confine, rest));
                }
            }
        } else if let Some(p) = &b.project {
            for dir in &p.dirs {
                for e in entries {
                    let (scope, rest) = scope_of(e);
                    let here = match scope {
                        Scope::Each => true,
                        Scope::Root => *dir == p.root,
                        Scope::Cwd => *dir == p.cwd,
                        Scope::User | Scope::Aura => false,
                    };
                    if here {
                        by_base.push((dir.clone(), p.top.clone(), rest));
                    }
                }
            }
        }
        for (base, confine, rest) in by_base {
            let mut found = Vec::new();
            files_of(&base, rest, &confine, &mut found);
            for (path, size) in found {
                // an empty file adds nothing (Codex skips an empty AGENTS.md)
                if size == 0 || out.len() >= MAX_FILES || !seen.insert(identity(&path)) {
                    continue;
                }
                let mut bytes = size.min(file_cap);
                if !user {
                    bytes = bytes.min(project_left);
                    project_left -= bytes;
                }
                // a folder or file name from a repo is untrusted text: control sequences and
                // secrets are cleaned, and a path naming the denylisted family is not shown
                let raw = shown(&on_disk_name(path), b.home.as_deref());
                if crate::denylist::is_banned(&raw) {
                    continue;
                }
                let shown = crate::sanitize::mask_trunc(&raw, 400);
                out.push(ContextFile {
                    path: shown,
                    kind: if user { "User" } else { "Project" }.into(),
                    tokens: est_tokens(bytes),
                });
            }
        }
    };
    add(&c.memory_user, true, b);
    add(&c.memory_project, false, b);
    out
}

fn mcp_names(files: &[McpConfig], b: &Bases) -> Vec<String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    for f in files {
        let (scope, rest) = scope_of(&f.path);
        let bases = match scope {
            // a plain project entry is the project root's file
            Scope::Each => b.file_bases(Scope::Root),
            s => b.file_bases(s),
        };
        for (base, confine) in bases {
            let mut found = Vec::new();
            files_of(&base, rest, &confine, &mut found);
            for (path, _) in found {
                names.extend(crate::mcpconfig::names_in_path(&path, &f.format));
            }
        }
    }
    names.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(toml_text: &str) -> ContextConv {
        toml::from_str(toml_text).unwrap()
    }

    fn write(p: &Path, text: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }

    struct Fx {
        _d: tempfile::TempDir,
        home: PathBuf,
        aura: PathBuf,
        repo: PathBuf,
        sub: PathBuf,
    }

    fn fx() -> Fx {
        let d = tempfile::tempdir().unwrap();
        let root = canon(d.path()).unwrap();
        let home = root.join("home");
        let aura = root.join("aura");
        let repo = home.join("src/app");
        let sub = repo.join("pkg/web");
        for p in [&home, &aura, &sub] {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        Fx {
            _d: d,
            home,
            aura,
            repo,
            sub,
        }
    }

    fn at(f: &Fx) -> Places<'_> {
        Places {
            user_home: &f.home,
            aura_home: &f.aura,
            cwd: &f.sub,
        }
    }

    /// The walk goes from the project root to the cwd; `a|b` takes the first that exists; globs
    /// take `*.md` files of a folder; sizes become tokens; the order is user, then root to cwd.
    #[test]
    fn instruction_files_follow_the_walk_and_the_alternatives() {
        let f = fx();
        write(&f.home.join(".codex/AGENTS.md"), &"x".repeat(400));
        write(&f.repo.join("AGENTS.override.md"), &"x".repeat(40));
        write(&f.repo.join("AGENTS.md"), "shadowed by the override");
        write(&f.repo.join("pkg/AGENTS.md"), &"x".repeat(8));
        write(&f.sub.join("AGENTS.md"), &"x".repeat(9));
        write(&f.repo.join(".grok/rules/b.md"), "bb");
        write(&f.repo.join(".grok/rules/a.md"), "a");
        write(&f.repo.join(".grok/rules/skip.txt"), "no");
        let c = conv(
            r#"memory_user = ["~/.codex/AGENTS.override.md|.codex/AGENTS.md"]
               memory_project = ["AGENTS.override.md|AGENTS.md", "root:.grok/rules/*.md"]"#,
        );
        let d = derive(Some(&c), &[], "default", &at(&f));
        let got: Vec<(String, String, u64)> = d
            .memory
            .unwrap()
            .into_iter()
            .map(|m| (m.path, m.kind, m.tokens))
            .collect();
        assert_eq!(
            got,
            [
                ("~/.codex/AGENTS.md".into(), "User".into(), 100),
                ("~/src/app/AGENTS.override.md".into(), "Project".into(), 10),
                ("~/src/app/.grok/rules/a.md".into(), "Project".into(), 1),
                ("~/src/app/.grok/rules/b.md".into(), "Project".into(), 1),
                ("~/src/app/pkg/AGENTS.md".into(), "Project".into(), 2),
                ("~/src/app/pkg/web/AGENTS.md".into(), "Project".into(), 3),
            ]
        );
    }

    /// No project root: the cwd alone (or, for Qwen's walk, the home folder down to the cwd);
    /// a root at the home folder is no root; `root-and-cwd` skips the folders between.
    #[test]
    fn the_walk_modes() {
        let f = fx();
        std::fs::remove_dir_all(f.repo.join(".git")).unwrap();
        for p in [&f.home, &f.repo, &f.repo.join("pkg"), &f.sub] {
            write(&p.join("QWEN.md"), "q");
        }
        let names = |walk: &str| {
            let c = conv(&format!(
                "walk = \"{walk}\"\nmemory_project = [\"QWEN.md\"]"
            ));
            derive(Some(&c), &[], "default", &at(&f))
                .memory
                .unwrap()
                .into_iter()
                .map(|m| m.path)
                .collect::<Vec<_>>()
        };
        assert_eq!(names("root-to-cwd"), ["~/src/app/pkg/web/QWEN.md"]);
        assert_eq!(names("cwd"), ["~/src/app/pkg/web/QWEN.md"]);
        assert_eq!(
            names("root-or-home-to-cwd"),
            [
                "~/QWEN.md",
                "~/src/app/QWEN.md",
                "~/src/app/pkg/QWEN.md",
                "~/src/app/pkg/web/QWEN.md"
            ]
        );
        // a .git at the home folder does not make the home the project root
        std::fs::create_dir_all(f.home.join(".git")).unwrap();
        assert_eq!(names("root-to-cwd"), ["~/src/app/pkg/web/QWEN.md"]);
        std::fs::create_dir_all(f.repo.join(".git")).unwrap();
        assert_eq!(
            names("root-and-cwd"),
            ["~/src/app/QWEN.md", "~/src/app/pkg/web/QWEN.md"]
        );
    }

    /// A symlink that leaves its base is skipped (a repo cannot point aura at a file outside it,
    /// nor a home entry outside the home); a FIFO, a folder or a missing file is no file; a
    /// planted huge file is counted from its size, never read.
    #[test]
    fn hostile_paths_are_confined_and_never_read() {
        let f = fx();
        let outside = f.aura.join("secret.txt");
        write(&outside, &"s".repeat(4000));
        write(&f.repo.join("real.md"), "ok");
        let c = conv(
            r#"memory_user = ["~/link.md", "~/CLAUDE.md"]
               memory_project = ["AGENTS.md", "CLAUDE.md", "GEMINI.md", "QWEN.md", "real.md"]"#,
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, f.home.join("link.md")).unwrap();
            std::os::unix::fs::symlink(&outside, f.repo.join("AGENTS.md")).unwrap();
            // a link inside the project to a file inside the project is fine
            std::os::unix::fs::symlink(f.repo.join("real.md"), f.sub.join("QWEN.md")).unwrap();
            let fifo = f.repo.join("GEMINI.md");
            let ok = std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .is_ok_and(|s| s.success());
            assert!(ok, "mkfifo");
        }
        std::fs::create_dir_all(f.repo.join("CLAUDE.md")).unwrap();
        // a big file: only its size is used (the test would take seconds if it were read)
        let big = std::fs::File::create(f.home.join("CLAUDE.md")).unwrap();
        big.set_len(400 << 20).unwrap();
        let t0 = std::time::Instant::now();
        let d = derive(Some(&c), &[], "default", &at(&f));
        assert!(t0.elapsed() < std::time::Duration::from_secs(2));
        let got: Vec<String> = d.memory.unwrap().into_iter().map(|m| m.path).collect();
        let want_last = "~/src/app/real.md";
        assert!(
            !got.iter()
                .any(|p| p.contains("secret") || p.contains("link")),
            "{got:?}"
        );
        assert_eq!(got[0], "~/CLAUDE.md");
        assert!(got.iter().any(|p| p == want_last), "{got:?}");
        assert!(!got.iter().any(|p| p.ends_with("GEMINI.md")), "{got:?}");
        assert!(
            !got.iter().any(|p| p.ends_with("src/app/CLAUDE.md")),
            "{got:?}"
        );
    }

    /// A rules file name from the repo is cleaned before it is shown, one naming the denylisted
    /// family is left out, and a SKILL.md that is a FIFO never blocks the count.
    #[test]
    fn shown_paths_are_cleaned_and_a_fifo_skill_does_not_block() {
        let f = fx();
        let rules = f.repo.join(".grok/rules");
        write(&rules.join("a\u{1b}[2Jb.md"), "x");
        write(
            &rules.join(format!("{}.md", crate::denylist::BANNED_FAMILY)),
            "x",
        );
        let c = conv(
            r#"memory_project = [".grok/rules/*.md"]
                        skills = ["~/skills"]"#,
        );
        #[cfg(unix)]
        {
            std::fs::create_dir_all(f.home.join("skills/s")).unwrap();
            let ok = std::process::Command::new("mkfifo")
                .arg(f.home.join("skills/s/SKILL.md"))
                .status()
                .is_ok_and(|s| s.success());
            assert!(ok, "mkfifo");
        }
        let d = derive(Some(&c), &[], "default", &at(&f));
        let got: Vec<String> = d.memory.unwrap().into_iter().map(|m| m.path).collect();
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(!got[0].chars().any(char::is_control), "{got:?}");
        assert_eq!(d.skills.unwrap().count, 0, "a FIFO is no skill");
        assert!(
            open_regular(&f.home).is_none(),
            "a folder is not opened as a file"
        );
    }

    /// Skills: a subfolder with a SKILL.md, counted once by name across roots, its listing tokens
    /// from the frontmatter; agents and commands: files, commands also in subfolders.
    #[test]
    fn skills_agents_and_commands_are_counted_with_listing_tokens() {
        let f = fx();
        let skill = |root: &Path, name: &str, desc: &str| {
            write(
                &root.join(name).join("SKILL.md"),
                &format!(
                    "---\nname: {name}\ndescription: {desc}\n---\n\n{}",
                    "body ".repeat(500)
                ),
            )
        };
        skill(&f.home.join(".qwen/skills"), "commit", &"d".repeat(36));
        skill(
            &f.home.join(".agents/skills"),
            "commit",
            "duplicate, not counted",
        );
        skill(&f.home.join(".agents/skills"), "review", "r");
        write(
            &f.home.join(".agents/skills/notes/README.md"),
            "no SKILL.md: not a skill",
        );
        write(
            &f.repo.join(".qwen/skills/deploy/SKILL.md"),
            "---\nname: deploy\ndescription: >-\n  folded line one\n  and two\n---\n",
        );
        write(
            &f.home.join(".qwen/agents/tester.md"),
            "---\nname: tester\ndescription: t\n---\n",
        );
        write(&f.repo.join(".qwen/agents/.hidden.md"), "x");
        write(
            &f.home.join(".qwen/commands/a.toml"),
            "description = \"x\"\nprompt = \"y\"\n",
        );
        write(
            &f.home.join(".qwen/commands/git/commit.toml"),
            "description = \"c\"\n",
        );
        let c = conv(
            r#"skills = ["~/.qwen/skills", "~/.agents/skills", ".qwen/skills"]
               agents = ["~/.qwen/agents", ".qwen/agents"]
               commands = ["~/.qwen/commands", ".qwen/commands"]
               compaction_ratio = 0.85
               compaction_reserve = 33000"#,
        );
        let d = derive(Some(&c), &[], "default", &at(&f));
        let s = d.skills.clone().unwrap();
        assert_eq!(s.count, 3, "commit, review, deploy");
        // commit: (6 + 36 + 4) / 4 -> 12; review: (6+1+4)/4 -> 3; deploy: (6 + 24 + 4)/4 -> 9
        assert_eq!(s.tokens, 12 + 3 + 9);
        assert_eq!(d.agents.clone().unwrap().count, 1);
        assert_eq!(d.commands.clone().unwrap().count, 2);
        assert!(d.memory.is_none(), "no memory convention: none");
        // Qwen's rule: 0.85 of the window, or the window less 33k when that is lower
        assert_eq!(d.threshold(1_000_000), Some(850_000));
        assert_eq!(d.threshold(200_000), Some(167_000));
        assert_eq!(d.threshold(0), None);
    }

    /// A build aura does not derive for gives nothing; an agent with no conventions gives nothing
    /// but its MCP names; MCP names come from the files, project ones only inside the project.
    #[test]
    fn skipped_builds_and_mcp_names() {
        let f = fx();
        write(
            &f.home.join(".kimi-code/mcp.json"),
            r#"{"mcpServers": {"docs": {"env": {"K": "FAKE-TOKEN-1"}}}}"#,
        );
        write(
            &f.repo.join(".mcp.json"),
            r#"{"mcpServers": {"repo-tool": {}}}"#,
        );
        write(
            &f.sub.join(".kimi-code/mcp.json"),
            r#"{"mcpServers": {"here": {}}}"#,
        );
        let mcp = vec![
            McpConfig {
                path: "~/.kimi-code/mcp.json".into(),
                format: "json-mcpServers".into(),
            },
            McpConfig {
                path: "root:.mcp.json".into(),
                format: "json-mcpServers".into(),
            },
            McpConfig {
                path: "cwd:.kimi-code/mcp.json".into(),
                format: "json-mcpServers".into(),
            },
        ];
        let d = derive(None, &mcp, "default", &at(&f));
        assert_eq!(d.mcp.clone().unwrap(), ["docs", "here", "repo-tool"]);
        assert!(d.memory.is_none() && d.skills.is_none() && d.compaction.is_none());
        let c = conv(
            r#"skip_builds = ["lean"]
                         memory_user = ["~/x.md"]"#,
        );
        assert_eq!(derive(Some(&c), &mcp, "lean", &at(&f)), Derived::default());
        assert!(derive(Some(&c), &mcp, "default", &at(&f)).memory.is_some());
    }

    #[test]
    fn manifest_entries_are_checked() {
        for ok in [
            "~/.codex/AGENTS.md",
            "AGENTS.override.md|AGENTS.md",
            "root:.grok/rules/*.md",
            ".github/instructions/**/*.instructions.md",
            "{aura}/dsh-home/AGENTS.md",
            "cwd:.kimi-code/mcp.json",
        ] {
            assert_eq!(check_entry(ok), Ok(()), "{ok}");
        }
        for bad in [
            "/etc/passwd",
            "~/../x",
            "a/../../b",
            "C:/x",
            "a/*/b.md",
            "a/**/b/*.md",
            "**",
            "",
            "a||b",
        ] {
            assert!(check_entry(bad).is_err(), "{bad}");
        }
    }
}
