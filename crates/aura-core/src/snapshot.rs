//! Per-turn work tree snapshots and undo, with plain git plumbing.
//!
//! A snapshot is a commit object holding the whole work tree (tracked files as they are on disk,
//! plus untracked files, minus what `.gitignore` excludes), kept alive by a ref under
//! `refs/aura/<session>/<label>`. It is built through a private temporary index, so HEAD, the
//! real index, the stash and the working files are never touched by taking one.

use crate::sanitize;
use anyhow::{anyhow, bail, Context, Result};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

fn run_git(
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<&[u8]>,
) -> Result<String> {
    let mut c = Command::new("git");
    c.arg("-C")
        .arg(cwd)
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.quotepath=off",
            // a repo's own config must not be able to run a program for aura's git calls
            "-c",
            "core.fsmonitor=false",
        ])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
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
    if let Some(data) = stdin {
        use std::io::Write;
        child.stdin.take().expect("piped").write_all(data)?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        bail!(
            "git {} failed: {}",
            args.first().copied().unwrap_or(""),
            sanitize::clean_trunc(&String::from_utf8_lossy(&out.stderr), 200)
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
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

/// The tree object of the work tree as it is on disk right now.
pub fn work_tree_id(cwd: &Path) -> Result<String> {
    let idx = TempIndex::new(cwd)?;
    run_git(cwd, &["add", "-A", "--", ":/"], &idx.env(), None)?;
    Ok(run_git(cwd, &["write-tree"], &idx.env(), None)?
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub ref_name: String,
    pub commit: String,
    pub tree: String,
}

/// Record the work tree as `refs/aura/<session>/<label>`. Replaces a ref of the same name.
pub fn snapshot(cwd: &Path, session: &str, label: &str) -> Result<Snapshot> {
    let name = ref_name(session, label)?;
    let tree = work_tree_id(cwd)?;
    let commit = commit_tree(cwd, &tree, &format!("aura snapshot {session} {label}"))?;
    git(cwd, &["update-ref", &name, &commit])?;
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

/// The snapshot refs of a session (or of every session), oldest first.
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
            "--format=%(refname)\t%(objectname)\t%(tree)",
            &pat,
        ],
    )?;
    let mut v: Vec<SnapRef> = out
        .lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let (r, c, t) = (p.next()?, p.next()?, p.next()?);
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
    let target_ref = ref_name(session, target)?;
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
        if path.starts_with('/') || path.split('/').any(|c| c == ".." || c == ".git") {
            bail!("refusing a snapshot path that leaves the work tree: {path:?}");
        }
        match status {
            "D" => to_delete.push(path.to_string()),
            _ => to_write.push(path.to_string()),
        }
    }
    for p in &to_delete {
        let full = top.join(p);
        match std::fs::remove_file(&full) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => bail!("cannot remove {p}: {e}"),
        }
        let mut dir = full.parent().map(Path::to_path_buf);
        while let Some(d) = dir {
            if d == top || std::fs::remove_dir(&d).is_err() {
                break;
            }
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    if !to_write.is_empty() {
        let idx = TempIndex::new(cwd)?;
        run_git(&top, &["read-tree", &snap_tree], &idx.env(), None)?;
        let mut list = Vec::new();
        for p in &to_write {
            list.extend_from_slice(p.as_bytes());
            list.push(0);
        }
        run_git(
            &top,
            &["checkout-index", "-f", "-z", "--stdin"],
            &idx.env(),
            Some(&list),
        )?;
    }
    Ok(UndoReport {
        target: target.to_string(),
        restored: to_write.len(),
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
}
