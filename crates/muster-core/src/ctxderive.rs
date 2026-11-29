//! What an agent loads into its context window by itself, derived by muster for an agent that does
//! not report it: its instruction (memory) files and their sizes, its skills, custom agents and
//! commands, its MCP servers (names only, through [`crate::mcpconfig`]) and its compaction rule.
//! The conventions come from the agent's own docs or source, one `[context]` table per manifest
//! (`agents/*.toml`), each with its proof.
//!
//! A session's folder is untrusted (a cloned repo can hold symlinks, FIFOs, huge files, deep trees),
//! so (the adversarial pass):
//! - only the places a manifest names are looked at, never a path from a request or an event;
//! - every path is canonicalised and must stay inside its base: the user's home for `~/` entries,
//!   muster's home for `{muster}/`, the top of the project walk for project entries; a symlink that
//!   leaves its base is skipped;
//! - only regular files count, and a file's size comes from its metadata; the only bytes ever read
//!   are the first 4 KiB of a skill, agent or command file, for the length of its name and
//!   description (never returned);
//! - every walk and listing is bounded (folder levels, entries per folder, files, depth);
//! - a walk lists a folder once (by its identity on disk), again only with more levels left below
//!   it, so links back to a folder or many links to one folder do not multiply the work;
//! - one derivation lists at most [`MAX_DIRS`] folders and looks at [`MAX_ENTRIES`] entries in
//!   all its walks (a [`Budget`]); once spent, the walks stop with what they found.
//!
//! What leaves this module: instruction file paths (`~/` for the home, as Claude Code shows them),
//! skill names, source folders and paths, counts and token estimates.

use crate::event::{ContextCount, ContextFile};
use crate::manifest::{ContextConv, McpConfig, Walk};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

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
/// Folder listings one derivation makes at most, in all its walks.
const MAX_DIRS: usize = 2_000;
/// Folder entries one derivation looks at most, in all its listings.
const MAX_ENTRIES: usize = 20_000;

/// Tokens in `n` bytes or characters of text: one per four, rounded up (the rule Qwen Code's own
/// estimator uses, `TOKEN_TO_CHAR_RATIO = 4`, and Claude Code's rough count). An estimate.
pub fn est_tokens(n: u64) -> u64 {
    n.div_ceil(4)
}

/// What muster found. `None`: the agent has no convention muster knows for it (or the build is one
/// muster does not derive for); `Some` with nothing in it: muster looked and there is none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Derived {
    pub memory: Option<Vec<ContextFile>>,
    /// Disk paths behind display labels, kept off the wire. None means two files share a masked label.
    pub memory_paths: BTreeMap<String, Option<PathBuf>>,
    pub skills: Option<ContextCount>,
    pub skill_items: Vec<InventoryItem>,
    pub agent_items: Vec<InventoryItem>,
    pub command_items: Vec<InventoryItem>,
    pub agents: Option<ContextCount>,
    pub commands: Option<ContextCount>,
    /// MCP server names from the agent's config files.
    pub mcp: Option<Vec<String>>,
    /// The compaction rule: a share of the window, and the tokens it keeps free at least.
    pub compaction: Option<(f64, Option<u64>)>,
}

/// One entry found during the count. Only a drawer needs its sanitized display name.
#[derive(Debug, Clone)]
pub struct InventoryItem {
    name: String,
    display_name: OnceLock<String>,
    pub path: String,
    pub source: &'static str,
    pub tokens: u64,
}

impl PartialEq for InventoryItem {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.path == other.path
            && self.source == other.source
            && self.tokens == other.tokens
    }
}

impl InventoryItem {
    pub fn display_name(&self) -> &str {
        self.display_name
            .get_or_init(|| crate::sanitize::mask_trunc(&self.name, 256))
    }
}

impl Derived {
    /// Where the agent compacts in a window of `window` tokens: `ratio × window`, or earlier when
    /// that leaves fewer than `reserve` tokens free. `None` without a rule or a window.
    pub fn threshold(&self, window: u64) -> Option<u64> {
        let (ratio, reserve) = self.compaction?;
        if window == 0 {
            return None;
        }
        let by_ratio = (ratio * window as f64).round() as u64;
        Some(match reserve {
            Some(r) if r < window => by_ratio.min(window - r),
            _ => by_ratio,
        })
    }
}

/// Where to look: the user's home, muster's home and the session's folder.
pub struct Places<'a> {
    pub user_home: &'a Path,
    pub muster_home: &'a Path,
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
    Muster,
    Each,
    Root,
    Cwd,
}

fn scope_of(entry: &str) -> (Scope, &str) {
    if let Some(r) = entry.strip_prefix("~/") {
        (Scope::User, r)
    } else if let Some(r) = entry
        .strip_prefix("{muster}/")
        .or_else(|| entry.strip_prefix("{aura}/"))
    {
        // `{aura}`: the placeholder an overlay written before the rename may still use.
        (Scope::Muster, r)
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
    let metadata = regular_metadata(p, base)?;
    Some((p.to_path_buf(), metadata.len()))
}

fn regular_metadata(p: &Path, base: &Path) -> Option<std::fs::Metadata> {
    let metadata = std::fs::metadata(inside(p, base)?).ok()?;
    metadata.is_file().then_some(metadata)
}

/// The file's name as the folder lists it: on a case-insensitive disk `Agents.md` finds
/// `AGENTS.md`, and the page shows the file's own name. A folder is listed once per derivation.
fn on_disk_name(c: PathBuf, w: &Budget) -> PathBuf {
    let (Some(dir), Some(name)) = (c.parent(), c.file_name().and_then(|n| n.to_str())) else {
        return c;
    };
    let mut memo = w.names.borrow_mut();
    let names = memo
        .entry(dir.to_path_buf())
        .or_insert_with(|| w.list(dir).into_iter().map(|(n, _)| n).collect());
    if names.iter().any(|n| n == name) {
        return c;
    }
    match names.iter().find(|n| n.eq_ignore_ascii_case(name)) {
        Some(n) => dir.join(n),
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

/// The file-system work one derivation may do, shared by all its walks: a repo can hold a wide
/// tree, so every folder listed and every entry looked at counts, and once either is spent no
/// folder is listed any more (the walks keep what they found).
struct Budget {
    dirs: Cell<usize>,
    entries: Cell<usize>,
    /// Folder -> its names, for [`on_disk_name`] (a folder of many instruction files is listed
    /// once, not once per file).
    names: RefCell<HashMap<PathBuf, Vec<String>>>,
}

impl Budget {
    fn new(dirs: usize, entries: usize) -> Budget {
        Budget {
            dirs: Cell::new(dirs),
            entries: Cell::new(entries),
            names: RefCell::default(),
        }
    }

    /// The entries of a folder, sorted by name: at most [`MAX_LIST`] and what is left of the
    /// budget; none once the budget is spent.
    fn list(&self, dir: &Path) -> Vec<(String, PathBuf)> {
        let (dirs, left) = (self.dirs.get(), self.entries.get());
        if dirs == 0 || left == 0 {
            return Vec::new();
        }
        self.dirs.set(dirs - 1);
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut seen = 0usize;
        let mut v: Vec<(String, PathBuf)> = Vec::new();
        for e in rd.take(MAX_LIST.min(left)) {
            seen += 1;
            let Ok(e) = e else {
                continue;
            };
            if let Some(name) = e.file_name().to_str() {
                v.push((name.to_string(), e.path()));
            }
        }
        self.entries.set(left - seen);
        v.sort();
        v
    }
}

/// The folders one walk listed, by identity on disk, with the levels the walk had left below
/// each: a folder reached again (a link back to it, many links to it) is listed again only with
/// more levels left, so each folder is listed at most once per level whatever the links.
type Visited = HashMap<String, usize>;

/// `true` the first time a walk reaches `dir` with `depth` levels left below it.
fn first_visit(visited: &mut Visited, dir: &Path, depth: usize) -> bool {
    let id = identity(dir);
    if visited.get(&id).is_some_and(|d| *d >= depth) {
        return false;
    }
    visited.insert(id, depth);
    true
}

/// Files an entry names under `base` (each confined to `confine`), in order.
fn files_of(base: &Path, rest: &str, confine: &Path, w: &Budget, out: &mut Vec<(PathBuf, u64)>) {
    for alt in rest.split('|') {
        let before = out.len();
        expand(base, alt, confine, w, out);
        if out.len() > before {
            return;
        }
    }
}

fn expand(base: &Path, alt: &str, confine: &Path, w: &Budget, out: &mut Vec<(PathBuf, u64)>) {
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
    let mut walk = Glob {
        suffix,
        confine,
        w,
        visited: Visited::new(),
    };
    walk.glob(&dir, if deep { GLOB_DEPTH } else { 0 }, out);
}

/// One `*<suffix>` walk below a folder.
struct Glob<'a> {
    suffix: &'a str,
    confine: &'a Path,
    w: &'a Budget,
    visited: Visited,
}

impl Glob<'_> {
    fn glob(&mut self, dir: &Path, depth: usize, out: &mut Vec<(PathBuf, u64)>) {
        if !first_visit(&mut self.visited, dir, depth) {
            return;
        }
        let (suffix, confine) = (self.suffix, self.confine);
        for (name, p) in self.w.list(dir) {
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
                    self.glob(&d, depth - 1, out);
                }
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
fn listing_tokens(file: &Path, fallback: &str, m: &std::fs::Metadata) -> u64 {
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
pub(crate) fn open_regular(file: &Path) -> Option<std::fs::File> {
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

/// Keep the exact entries behind each count, including the first match in manifest order.
fn inventory(
    entries: &[String],
    kind: Kind,
    b: &Bases,
    w: &Budget,
) -> (Option<ContextCount>, Vec<InventoryItem>) {
    if entries.is_empty() {
        return (None, Vec::new());
    }
    let mut found = BTreeMap::new();
    for entry in entries {
        let source = if entry.starts_with("~/") {
            "User"
        } else if entry.starts_with("{muster}") || entry.starts_with("{aura}") {
            "Muster"
        } else {
            "Project"
        };
        for (dir, confine) in b.folders(entry) {
            let (exts, depth): (&[&str], usize) = match kind {
                Kind::Skills => {
                    for (name, p) in w.list(&dir) {
                        if found.len() >= MAX_ITEMS {
                            break;
                        }
                        if name.starts_with('.') || found.contains_key(&name) {
                            continue;
                        }
                        if let Some(folder) = folder(&p, &confine) {
                            let file = folder.join("SKILL.md");
                            if let Some(m) = regular_metadata(&file, &confine) {
                                let tokens = listing_tokens(&file, &name, &m);
                                found.insert(name, (file, source, tokens));
                            }
                        }
                    }
                    continue;
                }
                Kind::Agents => (&["md", "toml", "yaml", "yml"], 0),
                Kind::Commands => (&["md", "toml"], COMMAND_DEPTH),
            };
            Files {
                exts,
                confine: &confine,
                w,
                visited: Visited::new(),
                found: &mut found,
                source,
            }
            .files_in(&dir, "", depth);
        }
    }
    let count = ContextCount {
        count: found.len() as u64,
        tokens: found.values().map(|(_, _, tokens)| tokens).sum(),
    };
    let items = found
        .into_iter()
        .map(|(name, (file, source, tokens))| InventoryItem {
            name,
            display_name: OnceLock::new(),
            path: shown(&file, b.home.as_deref()),
            source,
            tokens,
        })
        .collect();
    (Some(count), items)
}

/// One walk of an agents or commands folder: files with one of `exts`, by name (`git:commit` for
/// `git/commit.toml`).
struct Files<'a> {
    exts: &'a [&'a str],
    confine: &'a Path,
    w: &'a Budget,
    visited: Visited,
    found: &'a mut BTreeMap<String, (PathBuf, &'static str, u64)>,
    source: &'static str,
}

impl Files<'_> {
    fn files_in(&mut self, dir: &Path, prefix: &str, depth: usize) {
        if !first_visit(&mut self.visited, dir, depth) {
            return;
        }
        for (name, p) in self.w.list(dir) {
            if self.found.len() >= MAX_ITEMS {
                return;
            }
            if name.starts_with('.') {
                continue;
            }
            let stem = self.exts.iter().find_map(|x| {
                name.strip_suffix(x)
                    .and_then(|s| s.strip_suffix('.'))
                    .filter(|s| !s.is_empty())
            });
            if let Some(stem) = stem {
                let key = format!("{prefix}{}", stem.trim_end_matches(".agent"));
                if !self.found.contains_key(&key) {
                    if let Some(m) = regular_metadata(&p, self.confine) {
                        let tokens = listing_tokens(&p, &key, &m);
                        self.found.insert(key, (p, self.source, tokens));
                    }
                }
            } else if depth > 0 {
                if let Some(d) = folder(&p, self.confine) {
                    self.files_in(&d, &format!("{prefix}{name}:"), depth - 1);
                }
            }
        }
    }
}

/// The canonical bases entries resolve against.
struct Bases {
    home: Option<PathBuf>,
    muster: Option<PathBuf>,
    project: Option<Project>,
}

impl Bases {
    /// (base folder, confine) pairs a FILE entry is looked up in, in order.
    fn file_bases(&self, scope: Scope) -> Vec<(PathBuf, PathBuf)> {
        match scope {
            Scope::User => self.home.iter().map(|h| (h.clone(), h.clone())).collect(),
            Scope::Muster => self.muster.iter().map(|h| (h.clone(), h.clone())).collect(),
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

/// Everything muster can tell about what the agent loads by itself, for one session. Its work on
/// the file system is bounded whatever the folders hold (see the module doc).
pub fn derive(conv: Option<&ContextConv>, mcp: &[McpConfig], build: &str, at: &Places) -> Derived {
    derive_with(conv, mcp, build, at, &Budget::new(MAX_DIRS, MAX_ENTRIES))
}

fn derive_with(
    conv: Option<&ContextConv>,
    mcp: &[McpConfig],
    build: &str,
    at: &Places,
    w: &Budget,
) -> Derived {
    if (conv.is_none() && mcp.is_empty())
        || conv.is_some_and(|c| c.skip_builds.iter().any(|b| b == build))
    {
        return Derived::default();
    }
    let home = canon(at.user_home);
    let walk = conv.map(|c| c.walk).unwrap_or_default();
    let b = Bases {
        muster: canon(at.muster_home),
        project: canon(at.cwd)
            .filter(|c| c.is_dir())
            .map(|cwd| project(walk, &cwd, home.as_deref())),
        home,
    };
    let mut d = Derived {
        mcp: (!mcp.is_empty()).then(|| mcp_names(mcp, &b, w)),
        ..Derived::default()
    };
    let Some(c) = conv else {
        return d;
    };
    if !c.memory_user.is_empty() || !c.memory_project.is_empty() {
        d.memory = Some(memory(c, &b, w, &mut d.memory_paths));
    }
    (d.skills, d.skill_items) = inventory(&c.skills, Kind::Skills, &b, w);
    (d.agents, d.agent_items) = inventory(&c.agents, Kind::Agents, &b, w);
    (d.commands, d.command_items) = inventory(&c.commands, Kind::Commands, &b, w);
    d.compaction = c.compaction_ratio.map(|r| (r, c.compaction_reserve));
    d
}

fn memory(
    c: &ContextConv,
    b: &Bases,
    w: &Budget,
    paths: &mut BTreeMap<String, Option<PathBuf>>,
) -> Vec<ContextFile> {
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
                        Scope::User | Scope::Muster => false,
                    };
                    if here {
                        by_base.push((dir.clone(), p.top.clone(), rest));
                    }
                }
            }
        }
        for (base, confine, rest) in by_base {
            let mut found = Vec::new();
            files_of(&base, rest, &confine, w, &mut found);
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
                let disk_path = on_disk_name(path, w);
                let raw = shown(&disk_path, b.home.as_deref());
                if crate::denylist::is_banned(&raw) {
                    continue;
                }
                let shown = crate::sanitize::mask_trunc(&raw, 400);
                paths
                    .entry(shown.clone())
                    .and_modify(|p| *p = None)
                    .or_insert(Some(disk_path));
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

fn mcp_names(files: &[McpConfig], b: &Bases, w: &Budget) -> Vec<String> {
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
            files_of(&base, rest, &confine, w, &mut found);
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

    #[test]
    fn the_home_placeholder_has_both_names() {
        assert_eq!(scope_of("{muster}/a/b"), (Scope::Muster, "a/b"));
        // An overlay written before the rename.
        assert_eq!(scope_of("{aura}/a/b"), (Scope::Muster, "a/b"));
    }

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
        muster: PathBuf,
        repo: PathBuf,
        sub: PathBuf,
    }

    fn fx() -> Fx {
        let d = tempfile::tempdir().unwrap();
        let root = canon(d.path()).unwrap();
        let home = root.join("home");
        let muster = root.join("muster");
        let repo = home.join("src/app");
        let sub = repo.join("pkg/web");
        for p in [&home, &muster, &sub] {
            std::fs::create_dir_all(p).unwrap();
        }
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        Fx {
            _d: d,
            home,
            muster,
            repo,
            sub,
        }
    }

    fn at(f: &Fx) -> Places<'_> {
        Places {
            user_home: &f.home,
            muster_home: &f.muster,
            cwd: &f.sub,
        }
    }

    #[test]
    fn counts_leave_drawer_names_unformatted_until_they_are_displayed() {
        let f = fx();
        let name = "sk-or-v1-0123456789abcdef0123456789abcdef";
        write(&f.repo.join("skills").join(name).join("SKILL.md"), "demo");
        let c = conv(r#"skills = ["skills"]"#);
        let d = derive(Some(&c), &[], "default", &at(&f));
        assert_eq!(d.skills.unwrap().count, 1);
        let row = &d.skill_items[0];
        let untouched = row.clone();
        assert!(row.display_name.get().is_none());
        assert_eq!(row.display_name(), "[redacted]");
        assert_eq!(row, &untouched);
        assert!(std::ptr::eq(row.display_name(), row.display_name()));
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

    /// A symlink that leaves its base is skipped (a repo cannot point muster at a file outside it,
    /// nor a home entry outside the home); a FIFO, a folder or a missing file is no file; a
    /// planted huge file is counted from its size, never read.
    #[test]
    fn hostile_paths_are_confined_and_never_read() {
        let f = fx();
        let outside = f.muster.join("secret.txt");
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
        // Windows refuses control characters in a file name: the shown name has nothing to clean there
        let hostile = if cfg!(windows) {
            "ab.md"
        } else {
            "a\u{1b}[2Jb.md"
        };
        write(&rules.join(hostile), "x");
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

    /// A build muster does not derive for gives nothing; an agent with no conventions gives nothing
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

    /// `derive` on its own thread: `None` when it did not end within `secs` (the thread is left).
    #[cfg(unix)]
    fn derive_within(c: ContextConv, f: &Fx, secs: u64) -> Option<Derived> {
        let (home, muster, cwd) = (f.home.clone(), f.muster.clone(), f.sub.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let at = Places {
                user_home: &home,
                muster_home: &muster,
                cwd: &cwd,
            };
            let _ = tx.send(derive(Some(&c), &[], "default", &at));
        });
        rx.recv_timeout(std::time::Duration::from_secs(secs)).ok()
    }

    /// A repo can plant symlink loops. Astra's case: 32 links to `.` in `.github/instructions/` and
    /// no matching file made the `**` glob list that folder 32^6 (over a billion) times; the cap on
    /// files found never fired. Each folder is listed once per walk now: the derivation ends at once.
    #[cfg(unix)]
    #[test]
    fn a_loop_of_links_with_no_match_ends_at_once() {
        let f = fx();
        let inst = f.repo.join(".github/instructions");
        std::fs::create_dir_all(&inst).unwrap();
        for i in 0..32 {
            std::os::unix::fs::symlink(".", inst.join(format!("l{i:02}"))).unwrap();
        }
        let c = conv(r#"memory_project = [".github/instructions/**/*.instructions.md"]"#);
        let t0 = std::time::Instant::now();
        let d = derive_within(c, &f, 20).expect("the derivation ends: no folder is walked twice");
        assert!(t0.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(d.memory, Some(vec![]));
    }

    /// The same links in a commands folder: every path through them was walked (32^3 listings) and
    /// counted as another command (`l00:l01:git:commit`, ...). One folder, one walk, one command.
    #[cfg(unix)]
    #[test]
    fn commands_behind_a_loop_of_links_count_once() {
        let f = fx();
        let cmds = f.repo.join(".qwen/commands");
        write(&cmds.join("git/commit.toml"), "description = \"c\"\n");
        for i in 0..32 {
            std::os::unix::fs::symlink(".", cmds.join(format!("l{i:02}"))).unwrap();
        }
        let c = conv(r#"commands = [".qwen/commands"]"#);
        let t0 = std::time::Instant::now();
        let d = derive_within(c, &f, 20).expect("the derivation ends");
        assert!(t0.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(d.commands.unwrap().count, 1, "git:commit, once");
    }

    /// Links that make no loop still multiply paths: folders each holding 32 links to the next are
    /// 32^6 paths to the last one. Visited folders stop that too (no match here either, so no cap
    /// on files found can cut the walk short).
    #[cfg(unix)]
    #[test]
    fn a_fan_of_links_is_walked_once() {
        let f = fx();
        let inst = f.repo.join(".github/instructions");
        std::fs::create_dir_all(&inst).unwrap();
        let mut prev = inst.clone();
        for level in 0..7 {
            let next = f.repo.join(format!(".chain/d{level}"));
            std::fs::create_dir_all(&next).unwrap();
            for i in 0..32 {
                std::os::unix::fs::symlink(&next, prev.join(format!("x{i:02}"))).unwrap();
            }
            prev = next;
        }
        let c = conv(r#"memory_project = [".github/instructions/**/*.instructions.md"]"#);
        let t0 = std::time::Instant::now();
        let d = derive_within(c, &f, 20).expect("the derivation ends");
        assert!(t0.elapsed() < std::time::Duration::from_secs(2));
        assert_eq!(d.memory, Some(vec![]));
    }

    /// What the walk still finds: a link to a real subfolder (its file once), a folder reached
    /// first through a deeper path and then with more levels left (walked again for those levels),
    /// and a namespaced command.
    #[cfg(unix)]
    #[test]
    fn visited_folders_keep_every_file_the_walk_reaches() {
        let f = fx();
        let inst = f.repo.join(".github/instructions");
        write(&inst.join("real/b.instructions.md"), "y");
        std::os::unix::fs::symlink(inst.join("real"), inst.join("alias")).unwrap();
        // `a/1/2/3/4` is reached first 5 levels down through `a`, then 1 level down through
        // `zlink` (listed after `a`): its file 2 levels further is within the 6 levels only by
        // the short way, so a folder seen with fewer levels left is walked again
        let deep = inst.join("a/1/2/3/4");
        write(&deep.join("5/6/c.instructions.md"), "z");
        std::os::unix::fs::symlink(&deep, inst.join("zlink")).unwrap();
        let c = conv(
            r#"memory_project = [".github/instructions/**/*.instructions.md"]
               commands = [".qwen/commands"]"#,
        );
        write(
            &f.repo.join(".qwen/commands/git/commit.toml"),
            "description = \"c\"\n",
        );
        let d = derive_within(c, &f, 20).expect("the derivation ends");
        let mem: Vec<String> = d.memory.unwrap().into_iter().map(|m| m.path).collect();
        assert_eq!(mem.len(), 2, "{mem:?}");
        assert!(
            mem.iter().any(|p| p.ends_with("b.instructions.md")),
            "{mem:?}"
        );
        assert!(
            mem.iter().any(|p| p.ends_with("c.instructions.md")),
            "{mem:?}"
        );
        assert_eq!(d.commands.unwrap().count, 1);
    }

    /// A wide tree of real folders (no links) is bounded by the derivation's budget: once its
    /// listings are spent nothing more is listed, and what was found before stays. The default
    /// budget walks the same tree whole.
    #[test]
    fn the_budget_bounds_a_wide_tree() {
        let f = fx();
        let inst = f.repo.join(".github/instructions");
        for a in 0..6 {
            for b in 0..6 {
                std::fs::create_dir_all(inst.join(format!("a{a}/b{b}"))).unwrap();
            }
        }
        write(&inst.join("a0/first.instructions.md"), "x");
        write(&inst.join("z/last.instructions.md"), "y");
        let c = conv(r#"memory_project = [".github/instructions/**/*.instructions.md"]"#);
        let names = |w: &Budget| -> Vec<String> {
            derive_with(Some(&c), &[], "default", &at(&f), w)
                .memory
                .unwrap()
                .into_iter()
                .map(|m| m.path.rsplit('/').next().unwrap().to_string())
                .collect()
        };
        // instructions, a0 and its b0..b5: 8 listings, then the budget is spent
        let small = Budget::new(8, MAX_ENTRIES);
        assert_eq!(names(&small), ["first.instructions.md"]);
        assert_eq!(small.dirs.get(), 0);
        let few = Budget::new(MAX_DIRS, 5);
        assert!(
            names(&few).is_empty(),
            "5 entries of one listing, then none"
        );
        assert_eq!(few.entries.get(), 0);
        let all = Budget::new(MAX_DIRS, MAX_ENTRIES);
        assert_eq!(
            names(&all),
            ["first.instructions.md", "last.instructions.md"]
        );
        // the walk: 1 + 6 + 36 + z; then once more each folder holding a file found (for the
        // file's on-disk spelling)
        assert_eq!(MAX_DIRS - all.dirs.get(), 1 + 6 + 36 + 1 + 2);
    }

    #[test]
    fn manifest_entries_are_checked() {
        for ok in [
            "~/.codex/AGENTS.md",
            "AGENTS.override.md|AGENTS.md",
            "root:.grok/rules/*.md",
            ".github/instructions/**/*.instructions.md",
            "{muster}/dsh-home/AGENTS.md",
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
