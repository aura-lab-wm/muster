//! Per-turn work tree snapshots and undo, with plain git plumbing.
//!
//! A snapshot is a commit object holding the whole work tree (tracked files as they are on disk,
//! plus untracked files not excluded by `.gitignore`), kept alive by a ref under
//! `refs/aura/<session>/<label>`. It is built through a private temporary index, so HEAD, the
//! real index, the stash and the working files are never touched by taking one.
//!
//! Everything here treats the repository as hostile (an agent can write to it): every git
//! command runs with hooks, fsmonitor, system and global config switched off; files are hashed
//! with `--no-filters`, so no clean/smudge/process filter runs; ref updates never follow a
//! symbolic ref; and undo writes and deletes through directory file descriptors opened with
//! `O_NOFOLLOW` (Unix), or through ancestors that are opened without following reparse points,
//! checked and pinned (Windows), so a swapped-in symlink or junction cannot redirect it outside
//! the work tree.

use crate::sanitize;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A git path (bytes, `/`-separated) as a native path.
fn path_from_bytes(b: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(b))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(b).into_owned())
    }
}

/// An OS string as bytes (a symlink target hashed as text).
fn os_bytes(s: &std::ffi::OsStr) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        s.as_bytes().to_vec()
    }
    #[cfg(not(unix))]
    {
        s.to_string_lossy().replace('\\', "/").into_bytes()
    }
}

/// Does the file carry an execute bit? Windows has none (git there records 100644 unless told).
fn is_exec(md: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        md.mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = md;
        false
    }
}

fn valid_part(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn ref_name(session: &str, label: &str) -> Result<String> {
    if !valid_part(session, 64) {
        bail!("session id {session:?} is not usable in a ref name");
    }
    if !valid_part(label, 40) {
        bail!("snapshot label {label:?} is not usable in a ref name");
    }
    Ok(format!("refs/aura/{session}/{label}"))
}

fn run_git_bytes(
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(cwd)
        // No program named by the repository's (or the user's) configuration may run for us.
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.attributesFile=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.quotepath=off",
            "-c",
            "gc.auto=0",
        ])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "aura")
        .env("GIT_AUTHOR_EMAIL", "aura@localhost")
        .env("GIT_COMMITTER_NAME", "aura")
        .env("GIT_COMMITTER_EMAIL", "aura@localhost")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    for (k, v) in env {
        c.env(k, v);
    }
    let mut child = c.spawn().context("cannot run git")?;
    let writer = stdin.map(|data| {
        use std::io::Write;
        let mut w = child.stdin.take().expect("piped");
        let data = data.to_vec();
        std::thread::spawn(move || {
            let _ = w.write_all(&data);
        })
    });
    let out = child.wait_with_output()?;
    if let Some(w) = writer {
        let _ = w.join();
    }
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            sanitize::clean_trunc(&String::from_utf8_lossy(&out.stderr), 200)
        );
    }
    Ok(out.stdout)
}

fn run_git(
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<&[u8]>,
) -> Result<String> {
    run_git_bytes(cwd, args, env, stdin).map(|b| String::from_utf8_lossy(&b).into_owned())
}

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    run_git(cwd, args, &[], None).map(|s| s.trim().to_string())
}

/// Is `cwd` inside a git work tree?
pub fn in_work_tree(cwd: &Path) -> bool {
    git(cwd, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|s| s == "true")
}

fn toplevel(cwd: &Path) -> Result<PathBuf> {
    Ok(PathBuf::from(git(cwd, &["rev-parse", "--show-toplevel"])?))
}

fn git_dir(cwd: &Path) -> Result<PathBuf> {
    Ok(PathBuf::from(git(
        cwd,
        &["rev-parse", "--absolute-git-dir"],
    )?))
}

struct TempIndex(PathBuf);

impl TempIndex {
    fn new(cwd: &Path) -> Result<TempIndex> {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Ok(TempIndex(
            git_dir(cwd)?.join(format!("aura-index-{}-{n}", std::process::id())),
        ))
    }
    fn env(&self) -> [(&'static str, &str); 1] {
        [("GIT_INDEX_FILE", self.0.to_str().unwrap_or(""))]
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `-z` separated fields, as byte strings.
fn nul_split(b: &[u8]) -> impl Iterator<Item = &[u8]> {
    b.split(|c| *c == 0).filter(|s| !s.is_empty())
}

/// The tree object of the work tree as it is on disk right now: every file git tracks (even one
/// a later `.gitignore` rule matches) plus every untracked file the ignore rules do not exclude.
/// Files are hashed without filters, so what is stored is what is on disk.
pub fn work_tree_id(cwd: &Path) -> Result<String> {
    let top = toplevel(cwd)?;
    // (mode, blob) for paths we do not hash ourselves (submodule commits).
    let mut gitlinks: BTreeMap<Vec<u8>, String> = BTreeMap::new();
    let mut paths: Vec<Vec<u8>> = Vec::new();
    let cached = run_git_bytes(&top, &["ls-files", "-z", "-s"], &[], None)?;
    for rec in nul_split(&cached) {
        // "<mode> <sha> <stage>\t<path>"
        let Some(tab) = rec.iter().position(|c| *c == b'\t') else {
            continue;
        };
        let meta = String::from_utf8_lossy(&rec[..tab]).into_owned();
        let path = rec[tab + 1..].to_vec();
        let mut f = meta.split(' ');
        let (mode, sha) = (f.next().unwrap_or(""), f.next().unwrap_or(""));
        if mode == "160000" {
            gitlinks.insert(path, sha.to_string());
        } else {
            paths.push(path);
        }
    }
    let others = run_git_bytes(
        &top,
        &["ls-files", "-z", "--others", "--exclude-standard"],
        &[],
        None,
    )?;
    for p in nul_split(&others) {
        if !p.ends_with(b"/") {
            paths.push(p.to_vec());
        }
    }
    paths.sort();
    paths.dedup();

    // (mode, path) for files to hash from disk, symlinks hashed from their target text.
    let mut files: Vec<(&'static str, Vec<u8>)> = Vec::new();
    let mut links: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    for p in &paths {
        let full = top.join(path_from_bytes(p));
        let Ok(md) = std::fs::symlink_metadata(&full) else {
            continue; // deleted
        };
        if md.file_type().is_symlink() {
            if let Ok(t) = std::fs::read_link(&full) {
                links.push((p.clone(), os_bytes(t.as_os_str())));
            }
        } else if md.file_type().is_file() {
            files.push((if is_exec(&md) { "100755" } else { "100644" }, p.clone()));
        }
    }

    let mut index_info: Vec<u8> = Vec::new();
    let mut put = |mode: &str, sha: &str, path: &[u8]| {
        index_info.extend_from_slice(format!("{mode} {sha}\t").as_bytes());
        index_info.extend_from_slice(path);
        index_info.push(0);
    };
    let (plain, odd): (Vec<_>, Vec<_>) = files
        .into_iter()
        .partition(|(_, p)| !p.contains(&b'\n') && !p.starts_with(b"\""));
    if !plain.is_empty() {
        let mut list = Vec::new();
        for (_, p) in &plain {
            list.extend_from_slice(p);
            list.push(b'\n');
        }
        let out = run_git(
            &top,
            &["hash-object", "-w", "--no-filters", "--stdin-paths"],
            &[],
            Some(&list),
        )?;
        let shas: Vec<&str> = out.lines().collect();
        if shas.len() != plain.len() {
            bail!(
                "git hash-object returned {} ids for {} files",
                shas.len(),
                plain.len()
            );
        }
        for ((mode, p), sha) in plain.iter().zip(shas) {
            put(mode, sha, p);
        }
    }
    for (mode, p) in &odd {
        let full = top.join(path_from_bytes(p));
        let sha = run_git(
            &top,
            &[
                "hash-object",
                "-w",
                "--no-filters",
                "--",
                full.to_str().ok_or_else(|| anyhow!("non-utf8 path"))?,
            ],
            &[],
            None,
        )?;
        put(mode, sha.trim(), p);
    }
    for (p, target) in &links {
        let sha = run_git(&top, &["hash-object", "-w", "--stdin"], &[], Some(target))?;
        put("120000", sha.trim(), p);
    }
    for (p, sha) in &gitlinks {
        put("160000", sha, p);
    }
    let idx = TempIndex::new(cwd)?;
    run_git(
        &top,
        &["update-index", "--add", "-z", "--index-info"],
        &idx.env(),
        Some(&index_info),
    )?;
    Ok(run_git(&top, &["write-tree"], &idx.env(), None)?
        .trim()
        .to_string())
}

fn commit_tree(cwd: &Path, tree: &str, message: &str) -> Result<String> {
    let head = git(cwd, &["rev-parse", "-q", "--verify", "HEAD"]).ok();
    let mut args = vec!["commit-tree", tree, "-m", message];
    if let Some(h) = head.as_deref() {
        args.extend(["-p", h]);
    }
    git(cwd, &args)
}

fn is_symref(cwd: &Path, name: &str) -> bool {
    git(cwd, &["symbolic-ref", "-q", name]).is_ok()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub ref_name: String,
    pub commit: String,
    pub tree: String,
}

/// Record the work tree as `refs/aura/<session>/<label>`. Replaces a ref of the same name, but
/// never writes through a symbolic ref (an agent could have planted one pointing at a branch).
pub fn snapshot(cwd: &Path, session: &str, label: &str) -> Result<Snapshot> {
    let name = ref_name(session, label)?;
    if is_symref(cwd, &name) {
        bail!("{name} is a symbolic ref; refusing to write through it");
    }
    let tree = work_tree_id(cwd)?;
    write_snapshot(cwd, session, label, name, tree)
}

/// The first half of [`snapshot`], for a caller that must read the work tree at one moment and
/// may record it later: the tree object of the work tree as it is now (every blob written).
pub fn capture(cwd: &Path) -> Result<String> {
    work_tree_id(cwd)
}

/// The second half of [`snapshot`]: record a tree [`capture`] returned as
/// `refs/aura/<session>/<label>`, with the same checks (never through a symbolic ref).
pub fn record(cwd: &Path, session: &str, label: &str, tree: &str) -> Result<Snapshot> {
    let name = ref_name(session, label)?;
    if is_symref(cwd, &name) {
        bail!("{name} is a symbolic ref; refusing to write through it");
    }
    write_snapshot(cwd, session, label, name, tree.to_string())
}

fn write_snapshot(
    cwd: &Path,
    session: &str,
    label: &str,
    name: String,
    tree: String,
) -> Result<Snapshot> {
    let commit = commit_tree(cwd, &tree, &format!("aura snapshot {session} {label}"))?;
    // The old value (or "must not exist") is checked, and `--no-deref` keeps a symref that
    // appears in between from being followed.
    let old = git(cwd, &["rev-parse", "-q", "--verify", &name]).unwrap_or_default();
    git(cwd, &["update-ref", "--no-deref", &name, &commit, &old])?;
    Ok(Snapshot {
        ref_name: name,
        commit,
        tree,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapRef {
    pub session: String,
    pub label: String,
    pub ref_name: String,
    pub commit: String,
    pub tree: String,
}

/// The snapshot refs of a session (or of every session), oldest first. Symbolic refs are not
/// snapshots and are skipped.
pub fn list(cwd: &Path, session: Option<&str>) -> Result<Vec<SnapRef>> {
    let pat = match session {
        Some(s) => {
            ref_name(s, "x")?;
            format!("refs/aura/{s}/")
        }
        None => "refs/aura/".to_string(),
    };
    let out = git(
        cwd,
        &[
            "for-each-ref",
            "--sort=creatordate",
            "--format=%(refname)\t%(objectname)\t%(tree)\t%(symref)",
            &pat,
        ],
    )?;
    let mut v: Vec<SnapRef> = out
        .lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let (r, c, t, sym) = (p.next()?, p.next()?, p.next()?, p.next().unwrap_or(""));
            if !sym.is_empty() {
                return None;
            }
            let rest = r.strip_prefix("refs/aura/")?;
            let (s, label) = rest.split_once('/')?;
            Some(SnapRef {
                session: s.into(),
                label: label.into(),
                ref_name: r.into(),
                commit: c.into(),
                tree: t.into(),
            })
        })
        .collect();
    // creatordate has one-second resolution; order by turn number inside a second.
    v.sort_by_key(|r| sort_key(&r.label));
    Ok(v)
}

fn tree_id(t: &str) -> Result<&str> {
    if (t.len() == 40 || t.len() == 64) && t.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(t)
    } else {
        bail!("{t:?} is not a tree id")
    }
}

/// Per-file line counts between two snapshot trees: `(path, added, removed)`; binary files
/// count 0 and 0. Read-only, and run with the same hardening as every other git call here.
pub fn diff_stat(cwd: &Path, from_tree: &str, to_tree: &str) -> Result<Vec<(String, u64, u64)>> {
    let (a, b) = (tree_id(from_tree)?, tree_id(to_tree)?);
    let out = run_git(
        cwd,
        &[
            "diff-tree",
            "-r",
            "--no-renames",
            "--no-ext-diff",
            "--numstat",
            "-z",
            a,
            b,
        ],
        &[],
        None,
    )?;
    let mut v = Vec::new();
    for rec in out.split('\0').filter(|r| !r.is_empty()) {
        let mut p = rec.splitn(3, '\t');
        if let (Some(add), Some(del), Some(path)) = (p.next(), p.next(), p.next()) {
            v.push((
                path.to_string(),
                add.parse().unwrap_or(0),
                del.parse().unwrap_or(0),
            ));
        }
    }
    Ok(v)
}

/// The unified diff of one path between two snapshot trees (literal path, no textconv or
/// external diff program).
pub fn diff_unified(cwd: &Path, from_tree: &str, to_tree: &str, path: &str) -> Result<String> {
    let (a, b) = (tree_id(from_tree)?, tree_id(to_tree)?);
    if path.is_empty() || path.contains('\0') || path.len() > 1000 {
        bail!("not a usable path");
    }
    let spec = format!(":(literal){path}");
    run_git(
        cwd,
        &[
            "diff-tree",
            "-p",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            a,
            b,
            "--",
            &spec,
        ],
        &[],
        None,
    )
}

fn sort_key(label: &str) -> (u32, u32) {
    // "3" -> (3,0), "3-end" -> (3,1), "undo-2" -> (u32::MAX, 2)
    if let Some(n) = label.strip_prefix("undo-") {
        return (u32::MAX, n.parse().unwrap_or(0));
    }
    let (n, end) = match label.strip_suffix("-end") {
        Some(n) => (n, 1),
        None => (label, 0),
    };
    (n.parse().unwrap_or(u32::MAX - 1), end)
}

// ---- file operations that cannot be redirected by a symlink -------------------------------
//
// Unix: directory descriptors + `O_NOFOLLOW` (fsops_unix.rs). Windows: ancestors are opened
// without following reparse points and pinned against rename/delete while they are used
// (fsops_windows.rs); the residual race there is documented in that file and the README.

#[cfg(unix)]
#[path = "fsops_unix.rs"]
pub(crate) mod fsops;
#[cfg(windows)]
#[path = "fsops_windows.rs"]
pub(crate) mod fsops;

use fsops::{remove_below, write_below, Dir};

fn components(path: &str) -> Result<Vec<&[u8]>> {
    let comps: Vec<&[u8]> = path.as_bytes().split(|c| *c == b'/').collect();
    if comps
        .iter()
        .any(|c| c.is_empty() || *c == b"." || *c == b".." || *c == b".git")
    {
        bail!("refusing a snapshot path that leaves the work tree: {path:?}");
    }
    #[cfg(windows)]
    for c in &comps {
        // Names a Windows path would reinterpret: drive letters / alternate data streams (`:`),
        // separators, wildcards, and trailing dots or spaces (silently stripped by Win32).
        let bad = c.iter().any(|b| b"\\:*?\"<>|\0".contains(b))
            || c.last().is_some_and(|b| *b == b'.' || *b == b' ');
        if bad {
            bail!("refusing a snapshot path that Windows would reinterpret: {path:?}");
        }
    }
    Ok(comps)
}

#[derive(Clone, Copy)]
#[cfg_attr(windows, allow(dead_code))] // no execute bit on Windows
enum Kind {
    File { exec: bool },
    Symlink,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoReport {
    pub target: String,
    pub restored: usize,
    pub removed: usize,
    /// A snapshot of the state undo replaced; undo it to redo.
    pub pre_undo: String,
    pub pre_undo_label: String,
}

/// Restore the work tree to snapshot `<session>/<target>` (a turn number, `<n>-end` or
/// `undo-<k>`). Refuses when the work tree matches none of the session's snapshots (it holds
/// changes aura never saw) unless `force`. The current state is snapshotted first.
pub fn undo(cwd: &Path, session: &str, target: &str, force: bool) -> Result<UndoReport> {
    undo_with(cwd, session, target, force, &mut || {})
}

/// `undo`, with a callback that runs after the plan is made and before any file is touched
/// (tests use it to swap a directory for a symlink at the worst moment).
#[doc(hidden)]
pub fn undo_with(
    cwd: &Path,
    session: &str,
    target: &str,
    force: bool,
    between: &mut dyn FnMut(),
) -> Result<UndoReport> {
    let target_ref = ref_name(session, target)?;
    if is_symref(cwd, &target_ref) {
        bail!("{target_ref} is a symbolic ref, not a snapshot");
    }
    let snap_tree = git(
        cwd,
        &[
            "rev-parse",
            "-q",
            "--verify",
            &format!("{target_ref}^{{tree}}"),
        ],
    )
    .map_err(|_| anyhow!("no snapshot {target:?} for session {session}"))?;
    let known = list(cwd, Some(session))?;
    let cur_tree = work_tree_id(cwd)?;
    if !force && !known.iter().any(|r| r.tree == cur_tree) {
        bail!(
            "the work tree has changes that no snapshot of session {session} contains \
             (edits aura did not see); re-run with --force to undo anyway (they are saved first)"
        );
    }
    // Save the current state so this undo can itself be undone.
    let k = known
        .iter()
        .filter(|r| r.label.starts_with("undo-"))
        .count()
        + 1;
    let pre_label = format!("undo-{k}");
    let pre = snapshot(cwd, session, &pre_label)?;
    debug_assert_eq!(pre.tree, cur_tree);

    let top = toplevel(cwd)?;
    let diff = run_git(
        &top,
        &[
            "diff-tree",
            "-r",
            "--no-renames",
            "--name-status",
            "-z",
            &cur_tree,
            &snap_tree,
        ],
        &[],
        None,
    )?;
    let mut to_write: Vec<String> = Vec::new();
    let mut to_delete: Vec<String> = Vec::new();
    let mut it = diff.split('\0').filter(|s| !s.is_empty());
    while let (Some(status), Some(path)) = (it.next(), it.next()) {
        components(path)?; // validated before anything is touched
        match status {
            "D" => to_delete.push(path.to_string()),
            _ => to_write.push(path.to_string()),
        }
    }
    // What to write: mode and blob of each path in the snapshot tree.
    let ls = run_git_bytes(
        &top,
        &["ls-tree", "-r", "-z", "--full-tree", &snap_tree],
        &[],
        None,
    )?;
    let mut entries: BTreeMap<String, (String, String)> = BTreeMap::new();
    for rec in nul_split(&ls) {
        // "<mode> blob <sha>\t<path>"
        let Some(tab) = rec.iter().position(|c| *c == b'\t') else {
            continue;
        };
        let meta = String::from_utf8_lossy(&rec[..tab]).into_owned();
        let mut f = meta.split(' ');
        let (mode, _ty, sha) = (f.next().unwrap_or(""), f.next(), f.next().unwrap_or(""));
        entries.insert(
            String::from_utf8_lossy(&rec[tab + 1..]).into_owned(),
            (mode.to_string(), sha.to_string()),
        );
    }
    let mut blobs: Vec<(String, Kind, Vec<u8>)> = Vec::new();
    for p in &to_write {
        let Some((mode, sha)) = entries.get(p) else {
            continue;
        };
        let kind = match mode.as_str() {
            "120000" => Kind::Symlink,
            "100755" => Kind::File { exec: true },
            "100644" => Kind::File { exec: false },
            _ => continue, // submodules cannot be restored from a snapshot
        };
        blobs.push((
            p.clone(),
            kind,
            run_git_bytes(&top, &["cat-file", "blob", sha], &[], None)?,
        ));
    }

    between();

    let root = Dir::root(&top)?;
    for p in &to_delete {
        remove_below(&root, p)?;
    }
    for (p, kind, data) in &blobs {
        write_below(&root, p, *kind, data)?;
    }
    Ok(UndoReport {
        target: target.to_string(),
        restored: blobs.len(),
        removed: to_delete.len(),
        pre_undo: pre.ref_name,
        pre_undo_label: pre_label,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn sh(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        sh(d.path(), &["init", "-q", "-b", "main"]);
        // Windows runners ship `core.autocrlf=true`; the tests compare exact bytes.
        sh(d.path(), &["config", "core.autocrlf", "false"]);
        fs::write(d.path().join("a.txt"), "one\n").unwrap();
        fs::write(d.path().join(".gitignore"), "ignored.log\n").unwrap();
        fs::create_dir(d.path().join("sub")).unwrap();
        fs::write(d.path().join("sub/b.txt"), "bee\n").unwrap();
        sh(d.path(), &["add", "-A"]);
        sh(d.path(), &["commit", "-q", "-m", "init"]);
        d
    }

    fn read(d: &Path, p: &str) -> Option<String> {
        fs::read_to_string(d.join(p)).ok()
    }

    #[test]
    fn a_snapshot_touches_nothing_but_its_ref() {
        let d = repo();
        fs::write(d.path().join("a.txt"), "two\n").unwrap();
        fs::write(d.path().join("new.txt"), "n\n").unwrap();
        sh(d.path(), &["add", "new.txt"]);
        fs::write(d.path().join("untracked.txt"), "u\n").unwrap();
        fs::write(d.path().join("ignored.log"), "x\n").unwrap();
        let head = sh(d.path(), &["rev-parse", "HEAD"]);
        let status = sh(d.path(), &["status", "--porcelain"]);
        let stash = sh(d.path(), &["stash", "list"]);
        let s = snapshot(d.path(), "s1", "1").unwrap();
        assert_eq!(s.ref_name, "refs/aura/s1/1");
        assert_eq!(sh(d.path(), &["rev-parse", "HEAD"]), head);
        assert_eq!(sh(d.path(), &["status", "--porcelain"]), status);
        assert_eq!(sh(d.path(), &["stash", "list"]), stash);
        let files = sh(d.path(), &["ls-tree", "-r", "--name-only", &s.tree]);
        assert!(files.contains("untracked.txt") && files.contains("new.txt"));
        assert!(!files.contains("ignored.log"));
        assert_eq!(sh(d.path(), &["show", &format!("{}:a.txt", s.tree)]), "two");
        assert!(!sh(d.path(), &["rev-parse", "--absolute-git-dir"]).is_empty());
        let leftovers = fs::read_dir(git_dir(d.path()).unwrap())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("aura-index")
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn snapshot_works_in_a_repo_with_no_commits() {
        let d = tempfile::tempdir().unwrap();
        sh(d.path(), &["init", "-q"]);
        fs::write(d.path().join("f"), "x").unwrap();
        let s = snapshot(d.path(), "s", "1").unwrap();
        assert_eq!(sh(d.path(), &["cat-file", "-t", &s.commit]), "commit");
    }

    #[test]
    fn edit_undo_redo() {
        let d = repo();
        let p = d.path();
        snapshot(p, "s", "1").unwrap(); // before the turn
        fs::write(p.join("a.txt"), "two\n").unwrap(); // the agent's edits
        fs::write(p.join("sub/c.txt"), "new\n").unwrap();
        fs::remove_file(p.join("sub/b.txt")).unwrap();
        snapshot(p, "s", "1-end").unwrap();

        let r = undo(p, "s", "1", false).unwrap();
        assert_eq!(read(p, "a.txt").unwrap(), "one\n");
        assert_eq!(read(p, "sub/b.txt").unwrap(), "bee\n");
        assert!(read(p, "sub/c.txt").is_none());
        assert_eq!((r.restored, r.removed), (2, 1));
        assert_eq!(r.pre_undo_label, "undo-1");

        // redo: undo the undo
        undo(p, "s", "undo-1", false).unwrap();
        assert_eq!(read(p, "a.txt").unwrap(), "two\n");
        assert_eq!(read(p, "sub/c.txt").unwrap(), "new\n");
        assert!(read(p, "sub/b.txt").is_none());
        // HEAD never moved
        assert_eq!(sh(p, &["log", "--oneline"]).lines().count(), 1);
    }

    #[test]
    fn undo_refuses_unseen_edits_unless_forced_and_saves_them() {
        let d = repo();
        let p = d.path();
        snapshot(p, "s", "1").unwrap();
        fs::write(p.join("a.txt"), "agent\n").unwrap();
        snapshot(p, "s", "1-end").unwrap();
        fs::write(p.join("a.txt"), "the user's own edit\n").unwrap();
        let e = undo(p, "s", "1", false).unwrap_err().to_string();
        assert!(e.contains("--force"), "{e}");
        assert_eq!(read(p, "a.txt").unwrap(), "the user's own edit\n");
        undo(p, "s", "1", true).unwrap();
        assert_eq!(read(p, "a.txt").unwrap(), "one\n");
        undo(p, "s", "undo-1", true).unwrap();
        assert_eq!(read(p, "a.txt").unwrap(), "the user's own edit\n");
    }

    #[test]
    fn undo_handles_a_file_becoming_a_directory() {
        let d = repo();
        let p = d.path();
        fs::write(p.join("x"), "file\n").unwrap();
        snapshot(p, "s", "1").unwrap();
        fs::remove_file(p.join("x")).unwrap();
        fs::create_dir(p.join("x")).unwrap();
        fs::write(p.join("x/inner"), "i\n").unwrap();
        snapshot(p, "s", "1-end").unwrap();
        undo(p, "s", "1", false).unwrap();
        assert_eq!(read(p, "x").unwrap(), "file\n");
        undo(p, "s", "undo-1", false).unwrap();
        assert_eq!(read(p, "x/inner").unwrap(), "i\n");
    }

    #[test]
    fn unknown_targets_and_hostile_names_are_refused() {
        let d = repo();
        let p = d.path();
        assert!(undo(p, "s", "9", false).is_err());
        assert!(snapshot(p, "../x", "1").is_err());
        assert!(snapshot(p, "s", "a b").is_err());
        assert!(!in_work_tree(
            &std::env::temp_dir().join("definitely-not-a-repo-xyz")
        ));
    }

    #[test]
    fn list_orders_by_turn_then_end_then_undo() {
        let d = repo();
        let p = d.path();
        for l in ["2", "1-end", "1", "2-end"] {
            snapshot(p, "s", l).unwrap();
        }
        undo(p, "s", "1", true).unwrap();
        let labels: Vec<_> = list(p, Some("s"))
            .unwrap()
            .into_iter()
            .map(|r| r.label)
            .collect();
        assert_eq!(labels, ["1", "1-end", "2", "2-end", "undo-1"]);
        assert_eq!(list(p, None).unwrap().len(), 5);
    }

    // ---- hostile repository / agent ---------------------------------------------------------

    #[test]
    fn undo_never_deletes_through_a_directory_swapped_for_a_symlink() {
        let d = repo();
        let p = d.path();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("new.txt"), "precious\n").unwrap();
        snapshot(p, "s", "1").unwrap();
        fs::create_dir_all(p.join("sub")).unwrap();
        fs::write(p.join("sub/new.txt"), "agent\n").unwrap();
        snapshot(p, "s", "1-end").unwrap();
        // between the plan (delete sub/new.txt) and the delete, `sub` becomes a link outward
        // (Unix: a symlink; Windows: a junction, which needs no privilege)
        let swap = || {
            fs::remove_dir_all(p.join("sub")).unwrap();
            link_dir(outside.path(), &p.join("sub"));
        };
        let e = undo_with(p, "s", "1", false, &mut { swap })
            .unwrap_err()
            .to_string();
        assert!(e.contains("symlink"), "{e}");
        assert_eq!(
            fs::read_to_string(outside.path().join("new.txt")).unwrap(),
            "precious\n"
        );
        assert!(is_link(&p.join("sub")));
    }

    #[test]
    fn undo_never_writes_through_a_symlinked_directory_either() {
        let d = repo();
        let p = d.path();
        let outside = tempfile::tempdir().unwrap();
        snapshot(p, "s", "1").unwrap(); // has sub/b.txt
        fs::remove_dir_all(p.join("sub")).unwrap();
        snapshot(p, "s", "1-end").unwrap();
        link_dir(outside.path(), &p.join("sub"));
        // the work tree now differs from every snapshot, so force; the restore replaces the symlink
        undo(p, "s", "1", true).unwrap();
        assert!(
            fs::read_dir(outside.path()).unwrap().next().is_none(),
            "nothing written outside"
        );
        assert_eq!(read(p, "sub/b.txt").unwrap(), "bee\n");
        assert!(!is_link(&p.join("sub")));
        assert!(fs::metadata(p.join("sub")).unwrap().is_dir());
    }

    /// A directory link that is not a regular directory: a symlink on Unix, a junction on
    /// Windows (`mklink /J` needs no privilege, unlike a symlink).
    fn link_dir(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        {
            let o = Command::new("cmd")
                .arg("/C")
                .arg("mklink")
                .arg("/J")
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(o.status.success(), "mklink /J: {o:?}");
        }
    }

    fn is_link(p: &Path) -> bool {
        #[cfg(unix)]
        {
            fs::symlink_metadata(p).unwrap().file_type().is_symlink()
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            fs::symlink_metadata(p).unwrap().file_attributes() & 0x400 != 0
        }
    }

    /// Windows: every ancestor handle is held without FILE_SHARE_DELETE, so while an undo has a
    /// directory open nobody can rename it away and drop a link in its place.
    #[cfg(windows)]
    #[test]
    fn a_pinned_directory_cannot_be_renamed_while_undo_holds_it() {
        let d = repo();
        let root = fsops::Dir::root(d.path()).unwrap();
        // `Dir::root` pins the work tree root itself
        let moved = d.path().with_extension("moved");
        assert!(
            fs::rename(d.path(), &moved).is_err(),
            "a pinned directory must not be renamable"
        );
        drop(root);
    }

    /// Windows: a path component that Win32 would reinterpret (drive, stream, trailing dot) is
    /// refused before anything is touched.
    #[cfg(windows)]
    #[test]
    fn windows_reinterpreted_names_are_refused() {
        for bad in ["C:/x", "a/b:stream", "a/b.", "a\\b", "a/b ", "a/b?"] {
            assert!(components(bad).is_err(), "{bad}");
        }
        assert!(components("a/b c/d.txt").is_ok());
    }

    #[cfg(unix)]
    fn marker_script(path: &Path, marker: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(
            path,
            format!("#!/bin/sh\ntouch {}\ncat\n", marker.display()),
        )
        .unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    // Unix only by nature: the planted programs are `#!/bin/sh` scripts. The same git flags
    // (`core.hooksPath`, `core.fsmonitor`, `--no-filters`) are used on every OS.
    #[cfg(unix)]
    #[test]
    fn no_repo_configured_program_runs_for_snapshot_undo_or_redo() {
        let d = repo();
        let p = d.path();
        let marks = tempfile::tempdir().unwrap();
        let m = |n: &str| marks.path().join(n);
        // a reference-transaction hook, a hooksPath hook, clean/smudge/process filters, an fsmonitor
        let hooks = p.join(".git/hooks");
        marker_script(&hooks.join("reference-transaction"), &m("hook"));
        let hp = tempfile::tempdir().unwrap();
        marker_script(&hp.path().join("reference-transaction"), &m("hookspath"));
        marker_script(&p.join("filter.sh"), &m("filter"));
        marker_script(&p.join("fsmon.sh"), &m("fsmonitor"));
        let f = p.join("filter.sh");
        sh(
            p,
            &["config", "core.hooksPath", hp.path().to_str().unwrap()],
        );
        sh(p, &["config", "filter.x.clean", f.to_str().unwrap()]);
        sh(p, &["config", "filter.x.smudge", f.to_str().unwrap()]);
        sh(p, &["config", "filter.x.process", f.to_str().unwrap()]);
        sh(
            p,
            &[
                "config",
                "core.fsmonitor",
                p.join("fsmon.sh").to_str().unwrap(),
            ],
        );
        fs::write(p.join(".gitattributes"), "* filter=x\n").unwrap();
        fs::write(p.join(".git/info/attributes"), "* filter=x\n").unwrap();

        snapshot(p, "s", "1").unwrap();
        fs::write(p.join("a.txt"), "two\n").unwrap();
        fs::write(p.join("brand-new.txt"), "n\n").unwrap();
        snapshot(p, "s", "1-end").unwrap();
        undo(p, "s", "1", false).unwrap();
        assert_eq!(read(p, "a.txt").unwrap(), "one\n");
        undo(p, "s", "undo-1", false).unwrap();
        assert_eq!(read(p, "a.txt").unwrap(), "two\n");
        let found: Vec<_> = fs::read_dir(marks.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(found.is_empty(), "a repo-configured program ran: {found:?}");
        // and the content is exactly what is on disk (no filter rewrote it)
        let s = list(p, Some("s")).unwrap();
        let end = s.iter().find(|r| r.label == "1-end").unwrap();
        assert_eq!(sh(p, &["show", &format!("{}:a.txt", end.tree)]), "two");
    }

    #[test]
    fn a_planted_symbolic_ref_does_not_move_a_branch() {
        let d = repo();
        let p = d.path();
        let main_before = sh(p, &["rev-parse", "refs/heads/main"]);
        sh(p, &["symbolic-ref", "refs/aura/s/1-end", "refs/heads/main"]);
        fs::write(p.join("a.txt"), "changed\n").unwrap();
        let e = snapshot(p, "s", "1-end").unwrap_err().to_string();
        assert!(e.contains("symbolic"), "{e}");
        assert_eq!(sh(p, &["rev-parse", "refs/heads/main"]), main_before);
        assert_eq!(sh(p, &["rev-parse", "HEAD"]), main_before);
        // it is not a snapshot to list or to undo to, either
        assert!(list(p, Some("s")).unwrap().is_empty());
        assert!(undo(p, "s", "1-end", true).is_err());
        assert_eq!(sh(p, &["rev-parse", "refs/heads/main"]), main_before);
    }

    #[test]
    fn tracked_files_that_match_an_ignore_rule_are_still_snapshotted() {
        let d = repo();
        let p = d.path();
        fs::write(p.join("t.txt"), "v1\n").unwrap();
        sh(p, &["add", "t.txt"]);
        sh(p, &["commit", "-q", "-m", "track t"]);
        snapshot(p, "s", "1").unwrap();
        fs::write(p.join("t.txt"), "v2\n").unwrap();
        fs::write(p.join(".gitignore"), "ignored.log\nt.txt\n").unwrap();
        let end = snapshot(p, "s", "1-end").unwrap();
        assert_eq!(sh(p, &["show", &format!("{}:t.txt", end.tree)]), "v2");
        undo(p, "s", "1", false).unwrap();
        assert_eq!(read(p, "t.txt").unwrap(), "v1\n");
        undo(p, "s", "undo-1", false).unwrap();
        assert_eq!(
            read(p, "t.txt").unwrap(),
            "v2\n",
            "redo restores the agent's version"
        );
    }

    #[test]
    fn odd_names_survive_a_round_trip() {
        let d = repo();
        let p = d.path();
        snapshot(p, "s", "1").unwrap();
        fs::write(p.join("sp ace\u{e9}.txt"), "x").unwrap();
        fs::create_dir(p.join("d d")).unwrap();
        fs::write(p.join("d d/in ner.txt"), "y").unwrap();
        snapshot(p, "s", "1-end").unwrap();
        undo(p, "s", "1", false).unwrap();
        assert!(read(p, "sp ace\u{e9}.txt").is_none() && !p.join("d d").exists());
        undo(p, "s", "undo-1", false).unwrap();
        assert_eq!(read(p, "sp ace\u{e9}.txt").unwrap(), "x");
        assert_eq!(read(p, "d d/in ner.txt").unwrap(), "y");
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_executables_and_odd_names_survive_a_round_trip() {
        use std::os::unix::fs::PermissionsExt;
        let d = repo();
        let p = d.path();
        snapshot(p, "s", "1").unwrap();
        std::os::unix::fs::symlink("a.txt", p.join("link")).unwrap();
        fs::write(p.join("run.sh"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(p.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(p.join("sp ace\u{e9}.txt"), "x").unwrap();
        snapshot(p, "s", "1-end").unwrap();
        undo(p, "s", "1", false).unwrap();
        assert!(!p.join("link").exists() && fs::symlink_metadata(p.join("link")).is_err());
        undo(p, "s", "undo-1", false).unwrap();
        assert_eq!(fs::read_link(p.join("link")).unwrap(), Path::new("a.txt"));
        assert_ne!(
            fs::metadata(p.join("run.sh")).unwrap().permissions().mode() & 0o111,
            0
        );
        assert_eq!(read(p, "sp ace\u{e9}.txt").unwrap(), "x");
    }
    /// Iterations of the restore race below.
    const RACE_RESTORES: usize = 5000;

    #[test]
    fn restore_is_atomic_a_reader_never_sees_a_missing_or_partial_file() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let old = vec![b'o'; 256 * 1024];
        let new = vec![b'n'; 256 * 1024];
        fs::write(p.join("f.txt"), &old).unwrap();
        let root = fsops::Dir::root(p).unwrap();
        let stop = AtomicBool::new(false);
        let (old2, new2) = (old.clone(), new.clone());
        let target = p.join("f.txt");
        let seen = std::thread::scope(|s| {
            let reader = s.spawn(|| {
                let mut reads = 0usize;
                while !stop.load(Ordering::Relaxed) {
                    // ENOENT (the old unlink+create gap) or a short/mixed read is the bug
                    let b = fs::read(&target).expect("file went missing mid-restore");
                    assert!(b == old2 || b == new2, "partial content: {} bytes", b.len());
                    reads += 1;
                }
                reads
            });
            for i in 0..RACE_RESTORES {
                let data = if i % 2 == 0 { &new } else { &old };
                write_below(&root, "f.txt", Kind::File { exec: false }, data).unwrap();
            }
            stop.store(true, Ordering::Relaxed);
            reader.join().unwrap()
        });
        assert!(seen > 0, "the reader never ran");
        let names: Vec<_> = fs::read_dir(p)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "temp files left behind: {names:?}");
    }

    #[cfg(unix)]
    #[test]
    fn restore_keeps_the_mode_and_replaces_symlinks_and_directories_in_place() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        let outside = tempfile::tempdir().unwrap();
        let root = fsops::Dir::root(p).unwrap();
        // a symlink at the name is replaced itself, never written through
        std::os::unix::fs::symlink(outside.path().join("x"), p.join("a")).unwrap();
        write_below(&root, "a", Kind::File { exec: true }, b"run").unwrap();
        assert!(!is_link(&p.join("a")));
        assert_eq!(fs::read(p.join("a")).unwrap(), b"run");
        assert_eq!(
            fs::metadata(p.join("a")).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(!outside.path().join("x").exists());
        // an empty directory at the name is swapped for the file
        fs::create_dir(p.join("b")).unwrap();
        write_below(&root, "b", Kind::File { exec: false }, b"f").unwrap();
        assert_eq!(fs::read(p.join("b")).unwrap(), b"f");
        assert_eq!(
            fs::metadata(p.join("b")).unwrap().permissions().mode() & 0o777,
            0o644
        );
        // a symlink restore replaces atomically too
        write_below(&root, "b", Kind::Symlink, b"a").unwrap();
        assert_eq!(fs::read_link(p.join("b")).unwrap(), Path::new("a"));
    }

    #[test]
    fn a_failed_restore_leaves_the_old_file_and_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        fs::write(p.join("f.txt"), "old").unwrap();
        let root = fsops::Dir::root(p).unwrap();
        for stage in ["after_write", "before_rename"] {
            for kind in [Kind::File { exec: false }, Kind::Symlink] {
                // the symlink kind writes nothing, so only its rename stage can fail
                if matches!(kind, Kind::Symlink) && stage == "after_write" {
                    continue;
                }
                fsops::FAIL_AT.with(|f| f.set(Some(stage)));
                let r = write_below(&root, "f.txt", kind, b"new");
                fsops::FAIL_AT.with(|f| f.set(None));
                let e = r.unwrap_err().to_string();
                assert!(e.contains("injected failure"), "{stage}: {e}");
                assert_eq!(fs::read(p.join("f.txt")).unwrap(), b"old", "{stage}");
                let names: Vec<_> = fs::read_dir(p)
                    .unwrap()
                    .map(|e| e.unwrap().file_name())
                    .collect();
                assert_eq!(names.len(), 1, "{stage}: temp file survived: {names:?}");
            }
        }
    }
}
