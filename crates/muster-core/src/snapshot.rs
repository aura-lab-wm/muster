//! Per-turn work tree snapshots and undo, with plain git plumbing.
//!
//! A snapshot is a commit object holding the whole work tree (tracked files as they are on disk,
//! plus untracked files not excluded by `.gitignore`), kept alive by a ref under
//! `refs/muster/<session>/<label>`. It is built through a private temporary index, so HEAD, the
//! real index, the stash and the working files are never touched by taking one.
//!
//! Everything here treats the repository as hostile (an agent can write to it): every git
//! command runs with hooks, fsmonitor, system and global config switched off; files are hashed
//! with `--no-filters`, so no clean/smudge/process filter runs; ref updates never follow a
//! symbolic ref; and undo writes and deletes through directory file descriptors opened with
//! `O_NOFOLLOW` (Unix), or through ancestors that are opened without following reparse points,
//! checked and pinned (Windows), so a swapped-in symlink or junction cannot redirect it outside
//! the work tree.
//!
//! On Unix a snapshot reads again only the files whose stat data changed since this process last
//! hashed them (the stat cache, `snapshot_cache.rs`: same device, inode, type and mode, size,
//! modification and status-change times, and never an entry that was racy when it was hashed).
//! The stat data is read through the same directory descriptors, without following a link, and a
//! file that is read is opened through them with `O_NOFOLLOW`. Undo always reads every file. The
//! files a cold snapshot must read are hashed in batches sized from the descriptor limit, which
//! muster raises at start (`proc::raise_open_file_limit`), on up to four git processes at once.

use crate::sanitize;
use anyhow::{anyhow, bail, Context, Result};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

/// Snapshots are written under `refs/muster/`. Snapshots taken before the product was renamed sit
/// under `refs/aura/`: they are still read (listed, undone to, pruned) and never written.
const REF_NS: &str = "refs/muster/";
const LEGACY_REF_NS: &str = "refs/aura/";

fn ref_name(session: &str, label: &str) -> Result<String> {
    if !valid_part(session, 64) {
        bail!("session id {session:?} is not usable in a ref name");
    }
    if !valid_part(label, 40) {
        bail!("snapshot label {label:?} is not usable in a ref name");
    }
    Ok(format!("{REF_NS}{session}/{label}"))
}

/// The name a snapshot of `session`/`label` had before the rename.
fn legacy_ref_name(session: &str, label: &str) -> Result<String> {
    ref_name(session, label).map(|n| format!("{LEGACY_REF_NS}{}", &n[REF_NS.len()..]))
}

fn git_command(cwd: &Path) -> Command {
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
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_AUTHOR_NAME", "muster")
        .env("GIT_AUTHOR_EMAIL", "muster@localhost")
        .env("GIT_COMMITTER_NAME", "muster")
        .env("GIT_COMMITTER_EMAIL", "muster@localhost")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    c
}

fn run_git_bytes(
    cwd: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    stdin: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let mut c = git_command(cwd);
    c.args(args).stdin(if stdin.is_some() {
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

fn git_directory(cwd: &Path, arg: &str) -> Result<PathBuf> {
    let bytes = run_git_bytes(cwd, &["rev-parse", arg], &[], None)?;
    let path = bytes.strip_suffix(b"\n").unwrap_or(&bytes);
    // The temporary index path is also passed to Git through an environment value.
    Ok(PathBuf::from(
        std::str::from_utf8(path).context("Git directory is not representable as UTF-8")?,
    ))
}

fn toplevel(cwd: &Path) -> Result<PathBuf> {
    git_directory(cwd, "--show-toplevel")
}

pub(crate) fn git_dir(cwd: &Path) -> Result<PathBuf> {
    git_directory(cwd, "--absolute-git-dir")
}

#[cfg(unix)]
const UNCONFIRMED_GROUP: &str = "muster-unconfirmed-group-";

/// Signal zero observes group membership without sending a signal. A recycled group id can
/// delay recovery, but cannot release the guard while the original members are still present.
#[cfg(unix)]
pub fn process_group_gone(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 1 {
        return false;
    }
    // SAFETY: a positive, range-checked process group, signal zero, no pointers.
    unsafe {
        libc::kill(-pid, 0) < 0
            && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

/// An unconfirmed process group can outlive the server holding its lease. Record its id in
/// this worktree's Git directory so a later Undo observes the same guard.
#[cfg(unix)]
pub fn mark_unconfirmed_group(cwd: &Path, pid: u32) -> Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if pid <= 1 || pid > i32::MAX as u32 {
        bail!("invalid agent process group");
    }
    let dir = git_dir(cwd)?;
    let name = format!(
        "{UNCONFIRMED_GROUP}{pid}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let chain = fsops::open_chain(&dir, &[], false)?.context("missing Git directory")?;
    chain.open_file(&name, fsops::Open::Append)?;
    Ok(dir.join(name))
}

#[cfg(unix)]
fn check_unconfirmed_groups(dir: &Path) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file = entry.file_name();
        let Some(suffix) = file
            .to_str()
            .and_then(|s| s.strip_prefix(UNCONFIRMED_GROUP))
        else {
            continue;
        };
        let mut parts = suffix.split('-');
        let (Some(pid), Some(owner), Some(seq), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Ok(pid), Ok(_), Ok(_)) =
            (pid.parse::<u32>(), owner.parse::<u32>(), seq.parse::<u64>())
        else {
            continue;
        };
        if !process_group_gone(pid) {
            bail!("an agent process group could not be confirmed stopped in this worktree");
        }
        // A watcher in another process can remove the same expired guard.
        if let Err(e) = std::fs::remove_file(entry.path()) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(e.into());
            }
        }
    }
    Ok(())
}

/// All sessions in one Git worktree share this lock across processes. Turns may overlap each
/// other; [`crate::turnlog`] records which did, so an undo can name them. An undo requires
/// exclusive ownership, including while its recovery ref is created.
fn worktree_lock(cwd: &Path, exclusive: bool) -> Result<std::fs::File> {
    lock_in(&git_dir(cwd)?, exclusive)
}

/// [`worktree_lock`] of the worktree whose Git directory is `dir`.
pub(crate) fn lock_in(dir: &Path, exclusive: bool) -> Result<std::fs::File> {
    let chain = fsops::open_chain(dir, &[], false)?.context("missing Git directory")?;
    let file = chain.open_file("muster-worktree.lock", fsops::Open::Append)?;
    let lock = if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    match lock {
        Ok(()) => {
            #[cfg(unix)]
            if exclusive {
                check_unconfirmed_groups(dir)?;
            }
            Ok(file)
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            bail!("a turn or undo is running in this worktree")
        }
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Hold this handle from before delivering a turn to the agent until its end is recorded.
pub fn turn_lease(cwd: &Path) -> Result<std::fs::File> {
    worktree_lock(cwd, false)
}

struct TempIndex(PathBuf);

impl TempIndex {
    #[cfg(windows)]
    fn new(cwd: &Path) -> Result<TempIndex> {
        Ok(Self::in_dir(&git_dir(cwd)?))
    }

    /// A fresh name in the Git directory `dir`; the file is removed when this is dropped.
    fn in_dir(dir: &Path) -> TempIndex {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        TempIndex(dir.join(format!("muster-index-{}-{n}", std::process::id())))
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

/// The work tree's top level and its Git directory: one `rev-parse` for both, unless either
/// path holds a line feed (then one call each, as [`toplevel`] and [`git_dir`] make them).
fn locate(cwd: &Path) -> Result<(PathBuf, PathBuf)> {
    let both = run_git_bytes(
        cwd,
        &["rev-parse", "--show-toplevel", "--absolute-git-dir"],
        &[],
        None,
    )?;
    let lines: Vec<&[u8]> = both.split(|c| *c == b'\n').collect();
    if let [top, dir, b""] = lines.as_slice() {
        if !top.is_empty() && !dir.is_empty() {
            let path = |b: &[u8]| {
                std::str::from_utf8(b)
                    .map(PathBuf::from)
                    .context("Git directory is not representable as UTF-8")
            };
            return Ok((path(top)?, path(dir)?));
        }
    }
    Ok((toplevel(cwd)?, git_dir(cwd)?))
}

/// The tree object of the work tree as it is on disk right now: every file git tracks (even one
/// a later `.gitignore` rule matches) plus every untracked file the ignore rules do not exclude.
/// Files are hashed without filters, so what is stored is what is on disk. On Unix a file whose
/// stat data is unchanged since this process hashed it is not read again (`snapshot_cache.rs`).
pub fn work_tree_id(cwd: &Path) -> Result<String> {
    let (top, git_dir) = locate(cwd)?;
    let root = Dir::worktree_root(&top)?;
    tree_at(&top, &git_dir, &root, Reuse::Cached)
}

/// Whether a snapshot may take a blob id from the stat cache (Unix; Windows always hashes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reuse {
    /// For a file or symlink whose stat data is unchanged: the snapshots of a turn.
    Cached,
    /// Never; every entry is read and hashed, and the cache is refreshed with what was read.
    /// Undo: the tree it checks for unseen edits and saves for redo is what is on disk.
    Rehash,
}

/// Paths to capture, and (mode, blob) for the paths not hashed here (submodule commits).
#[cfg(unix)]
struct Listed {
    paths: Vec<Vec<u8>>,
    gitlinks: BTreeMap<Vec<u8>, String>,
}

/// What `git ls-files` lists (both listings at once): the index's paths (even one a later
/// `.gitignore` rule matches) and the untracked paths the ignore rules do not exclude.
#[cfg(unix)]
fn list_entries(top: &Path) -> Result<Listed> {
    let (cached, others) = std::thread::scope(|s| {
        let others = s.spawn(|| {
            run_git_bytes(
                top,
                &["ls-files", "-z", "--others", "--exclude-standard"],
                &[],
                None,
            )
        });
        let cached = run_git_bytes(top, &["ls-files", "-z", "-s"], &[], None);
        (cached, others.join().expect("ls-files thread"))
    });
    let (cached, others) = (cached?, others?);
    let mut gitlinks: BTreeMap<Vec<u8>, String> = BTreeMap::new();
    let mut paths: Vec<Vec<u8>> = Vec::new();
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
    for p in nul_split(&others) {
        if !p.ends_with(b"/") {
            paths.push(p.to_vec());
        }
    }
    paths.sort();
    paths.dedup();
    Ok(Listed { paths, gitlinks })
}

/// Unix: through the work tree's stat cache, which is locked for the whole snapshot.
#[cfg(unix)]
fn tree_at(top: &Path, git_dir: &Path, root: &Dir, reuse: Reuse) -> Result<String> {
    let slot = cache::of_tree(cache::Key::of(top, &root.stat_self()?));
    let mut held = slot.lock().unwrap_or_else(|e| e.into_inner());
    let (tree, _) = tree_with(top, git_dir, root, reuse, &mut held, cache::now())?;
    let len = held.entries.len();
    drop(held);
    cache::settle(&slot, len);
    Ok(tree)
}

/// What one snapshot did (tests read it).
#[cfg(unix)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Work {
    /// Files and symlinks whose blob id came from the cache.
    reused: usize,
    /// Files read and hashed by git.
    hashed: usize,
    /// Symlinks whose text was read and hashed.
    links: usize,
    /// Entries the cache holds for the next snapshot.
    kept: usize,
    /// The tree could not be written with ids from the cache, so everything was read again.
    retried: bool,
}

/// The snapshot, with `held` as the work tree's cache; `start` (ns since the epoch) is a moment
/// no later than the first file read, against which entries are judged racy.
#[cfg(unix)]
fn tree_with(
    top: &Path,
    git_dir: &Path,
    root: &Dir,
    reuse: Reuse,
    held: &mut cache::TreeCache,
    start: i128,
) -> Result<(String, Work)> {
    let listed = list_entries(top)?;
    // Stat data may stand for content only on a filesystem that keeps it trustworthy, and only
    // on the root's own device (a mount below the root is hashed every time).
    let trusted = if root.keeps_trusted_stat() {
        cache::Stat::of(&root.stat_self()?).map(|s| s.dev())
    } else {
        None
    };
    let prior = (reuse == Reuse::Cached).then_some(held.entries.as_slice());
    let mut got = collect(top, root, &listed.paths, prior, trusted, start)?;
    let tree = match write_tree(top, git_dir, &index_info(&listed, &got)?) {
        Ok(tree) => tree,
        // A cached id may name an object the store no longer has (pruned, or another
        // repository at this path since): read every file again, once.
        Err(_) if got.work.reused > 0 => {
            held.entries.clear();
            got = collect(top, root, &listed.paths, None, trusted, start)?;
            got.work.retried = true;
            write_tree(top, git_dir, &index_info(&listed, &got)?)?
        }
        Err(e) => return Err(e),
    };
    held.entries = got.fresh;
    Ok((tree, got.work))
}

/// The captured files and symlinks, in path order: (index in the listed paths, mode, blob id).
#[cfg(unix)]
struct Collected {
    found: Vec<(usize, &'static str, cache::Oid)>,
    /// The cache for the next snapshot (sorted by path): the entries that may be reused then.
    fresh: Vec<(Box<[u8]>, cache::Entry)>,
    work: Work,
}

/// A file opened for hashing: where its id goes, and its stat data when it was opened.
#[cfg(unix)]
struct Pending {
    at: usize,
    file: std::fs::File,
    before: Option<cache::Stat>,
}

/// One captured entry, in path order: its id once known, and what the cache keeps for it.
#[cfg(unix)]
struct Found {
    path: usize,
    mode: &'static str,
    oid: Option<cache::Oid>,
    keep: Option<cache::Entry>,
}

#[cfg(unix)]
struct Gather {
    trusted: Option<u64>,
    start: i128,
    found: Vec<Found>,
    work: Work,
}

#[cfg(unix)]
impl Gather {
    /// The entry the cache may keep for a path, when it can stand for the content next time.
    fn keepable(&self, entry: cache::Entry) -> Option<cache::Entry> {
        (Some(entry.stat.dev()) == self.trusted && entry.stat.settled(self.start)).then_some(entry)
    }

    /// Record the ids git returned for a batch, and keep each entry whose stat data did not
    /// change while git read the file.
    fn hashed(&mut self, batch: Vec<Pending>, ids: Result<Vec<cache::Oid>>) -> Result<()> {
        use std::os::fd::AsRawFd;
        for (p, oid) in batch.into_iter().zip(ids?) {
            let after = fsops::fstat_fd(p.file.as_raw_fd())?;
            let mode = if after.st_mode & 0o111 != 0 {
                "100755"
            } else {
                "100644"
            };
            let keep = match (p.before, cache::Stat::of(&after)) {
                (Some(before), Some(after)) if before == after => {
                    self.keepable(cache::Entry { stat: before, oid })
                }
                _ => None,
            };
            let f = &mut self.found[p.at];
            (f.mode, f.oid, f.keep) = (mode, Some(oid), keep);
            self.work.hashed += 1;
        }
        Ok(())
    }
}

/// How cold snapshots hash: files per git process, and git processes at once. The descriptors
/// held open at once ((workers + 1) x batch with workers, else one batch) stay within an eighth
/// of the process's descriptor limit, so other snapshots and the server keep room; with workers,
/// the files are spread evenly over them (the last batch is not left to hash alone). `muster`'s
/// `main` and `muster_server::start` raise the soft limit toward 10240 first
/// ([`crate::proc::raise_open_file_limit`]): at macOS's default of 256 this would be one git
/// process at a time with 32 files.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HashPlan {
    batch: usize,
    workers: usize,
}

#[cfg(unix)]
impl HashPlan {
    fn here(files: usize) -> HashPlan {
        let mut lim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit fills the struct it is given.
        let soft = if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) } == 0 {
            lim.rlim_cur
        } else {
            0
        };
        let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
        HashPlan::for_limits(usize::try_from(soft).unwrap_or(usize::MAX), cpus, files)
    }

    fn for_limits(soft: usize, cpus: usize, files: usize) -> HashPlan {
        let budget = (soft / 8).max(32);
        let workers = cpus.min(4).min((budget / 64).saturating_sub(1));
        if workers >= 2 {
            let most = (budget / (workers + 1)).min(1024);
            HashPlan {
                batch: files.div_ceil(workers).clamp(32, most),
                workers,
            }
        } else {
            HashPlan {
                batch: budget.min(1024),
                workers: 1,
            }
        }
    }
}

/// Walk every listed path below `root` and give each file and symlink its blob id: from `prior`
/// (the cache) when the stat data allows it, else by reading it (files in batches through
/// descriptors opened without following a link, symlinks with `readlinkat`).
#[cfg(unix)]
fn collect(
    top: &Path,
    root: &Dir,
    paths: &[Vec<u8>],
    prior: Option<&cache::Entries>,
    trusted: Option<u64>,
    start: i128,
) -> Result<Collected> {
    use std::os::fd::AsRawFd;
    debug_assert!(prior.is_none_or(|p| p.windows(2).all(|w| w[0].0 < w[1].0)));
    let plan = HashPlan::here(paths.len());
    let mut g = Gather {
        trusted,
        start,
        found: Vec::new(),
        work: Work::default(),
    };
    let mut walk = Walk {
        root,
        held: Vec::new(),
    };
    let mut cursor = 0;
    let mut pending: Vec<Pending> = Vec::new();
    let hash = |batch: &[Pending]| {
        let files: Vec<&std::fs::File> = batch.iter().map(|p| &p.file).collect();
        hash_open_files(top, &files)
    };
    std::thread::scope(|s| -> Result<()> {
        let mut running = std::collections::VecDeque::new();
        // A full batch goes to git: at once with one worker, else to a git process of its own
        // beside the others (the oldest is waited for when all workers are busy).
        let mut submit = |g: &mut Gather, batch: Vec<Pending>| -> Result<()> {
            if plan.workers < 2 {
                let ids = hash(&batch);
                return g.hashed(batch, ids);
            }
            if running.len() >= plan.workers {
                let (done, ids) = join_hash(running.pop_front().expect("running"));
                g.hashed(done, ids)?;
            }
            running.push_back(s.spawn(move || {
                let ids = hash(&batch);
                (batch, ids)
            }));
            Ok(())
        };
        for (i, p) in paths.iter().enumerate() {
            let parts = components(p)?;
            let (leaf, parents) = parts.split_last().expect("validated path");
            let Some(dir) = walk.enter(parents)? else {
                continue;
            };
            match dir.stat_leaf(leaf)? {
                Leaf::Absent | Leaf::Directory | Leaf::Special => {}
                Leaf::File(st) => {
                    let seen = cache::Stat::of(&st);
                    if let Some(e) = cache::reusable(prior, &mut cursor, p, seen, trusted) {
                        let exec = e.stat.mode() & 0o111 != 0;
                        g.found.push(Found {
                            path: i,
                            mode: if exec { "100755" } else { "100644" },
                            oid: Some(e.oid),
                            keep: g.keepable(e),
                        });
                        g.work.reused += 1;
                        continue;
                    }
                    let file = dir.open_leaf_file(leaf)?;
                    let before = cache::Stat::of(&fsops::fstat_fd(file.as_raw_fd())?);
                    g.found.push(Found {
                        path: i,
                        mode: "",
                        oid: None,
                        keep: None,
                    });
                    let at = g.found.len() - 1;
                    pending.push(Pending { at, file, before });
                    if pending.len() >= plan.batch {
                        submit(&mut g, std::mem::take(&mut pending))?;
                    }
                }
                Leaf::Link(st) => {
                    let seen = cache::Stat::of(&st);
                    if let Some(e) = cache::reusable(prior, &mut cursor, p, seen, trusted) {
                        g.found.push(Found {
                            path: i,
                            mode: "120000",
                            oid: Some(e.oid),
                            keep: g.keepable(e),
                        });
                        g.work.reused += 1;
                        continue;
                    }
                    let target = dir.read_leaf_link(leaf)?;
                    // Kept only if the same link (same inode, same times) is there after the read.
                    let again = match dir.stat_leaf(leaf)? {
                        Leaf::Link(st) => cache::Stat::of(&st),
                        _ => None,
                    };
                    let sha = run_git(top, &["hash-object", "-w", "--stdin"], &[], Some(&target))?;
                    let oid = cache::Oid::parse(sha.trim())
                        .context("git returned an unexpected object id for a symlink")?;
                    let keep = seen
                        .filter(|s| Some(*s) == again)
                        .and_then(|stat| g.keepable(cache::Entry { stat, oid }));
                    g.found.push(Found {
                        path: i,
                        mode: "120000",
                        oid: Some(oid),
                        keep,
                    });
                    g.work.links += 1;
                }
            }
        }
        if !pending.is_empty() {
            submit(&mut g, std::mem::take(&mut pending))?;
        }
        while let Some(h) = running.pop_front() {
            let (done, ids) = join_hash(h);
            g.hashed(done, ids)?;
        }
        Ok(())
    })?;
    let mut found = Vec::with_capacity(g.found.len());
    let mut fresh = Vec::new();
    for f in g.found {
        if let Some(e) = f.keep.filter(|_| fresh.len() < cache::MAX_ENTRIES) {
            fresh.push((paths[f.path].clone().into_boxed_slice(), e));
        }
        found.push((f.path, f.mode, f.oid.expect("every opened file was hashed")));
    }
    g.work.kept = fresh.len();
    Ok(Collected {
        found,
        fresh,
        work: g.work,
    })
}

#[cfg(unix)]
type Hashed = (Vec<Pending>, Result<Vec<cache::Oid>>);

#[cfg(unix)]
fn join_hash(h: std::thread::ScopedJoinHandle<'_, Hashed>) -> Hashed {
    h.join().expect("hash thread")
}

/// The directories on the way to each path, opened once for all the paths below them (paths
/// come sorted, so each directory's paths are consecutive). Each is opened relative to the one
/// above it with `O_NOFOLLOW`, as [`Dir::capture_parent`] does for every path on its own.
#[cfg(unix)]
struct Walk<'a> {
    root: &'a Dir,
    /// The directories of the last path, from the top: each one's name and the directory, or
    /// `None` when it was missing or not a directory (then it is the last one held).
    held: Vec<(Vec<u8>, Option<Dir>)>,
}

#[cfg(unix)]
impl Walk<'_> {
    /// The directory holding a leaf below `parents`; `None` = one of them is missing, or a file
    /// or a link (its former children are absent).
    fn enter(&mut self, parents: &[&[u8]]) -> Result<Option<&Dir>> {
        let same = self
            .held
            .iter()
            .zip(parents)
            .take_while(|(h, p)| h.0.as_slice() == **p)
            .count();
        self.held.truncate(same);
        for name in &parents[same..] {
            let dir = match self.held.last() {
                None => self.root.capture_parent(name)?,
                Some((_, Some(d))) => d.capture_parent(name)?,
                Some((_, None)) => return Ok(None),
            };
            self.held.push((name.to_vec(), dir));
        }
        Ok(match self.held.last() {
            None => Some(self.root),
            Some((_, d)) => d.as_ref(),
        })
    }
}

/// The blob ids of opened files, in order, from one `git hash-object -w --no-filters` that is
/// handed the descriptors themselves (`/dev/fd/N`): git reads the files that were opened.
#[cfg(unix)]
fn hash_open_files(cwd: &Path, files: &[&std::fs::File]) -> Result<Vec<cache::Oid>> {
    use std::os::{fd::AsRawFd, unix::process::CommandExt};
    let mut git = git_command(cwd);
    git.args(["hash-object", "-w", "--no-filters", "--"]);
    let fds: Vec<_> = files.iter().map(|f| f.as_raw_fd()).collect();
    for fd in &fds {
        git.arg(format!("/dev/fd/{fd}"));
    }
    // SAFETY: fcntl is async-signal-safe; each fd is owned through output(), and CLOEXEC
    // is cleared only in the child process, without touching any unrelated descriptors.
    unsafe {
        git.pre_exec(move || {
            for fd in &fds {
                if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
    let result = git.stdin(Stdio::null()).output()?;
    if !result.status.success() {
        bail!(
            "git could not hash opened files: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let ids = std::str::from_utf8(&result.stdout)?
        .lines()
        .map(|l| cache::Oid::parse(l).context("git returned an unexpected object id"))
        .collect::<Result<Vec<_>>>()?;
    if ids.len() != files.len() {
        bail!("git did not return an id for every opened file");
    }
    Ok(ids)
}

/// The `--index-info` input of a snapshot: the captured files and symlinks in path order, then
/// the submodule commits as the index holds them.
#[cfg(unix)]
fn index_info(listed: &Listed, got: &Collected) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for (i, mode, oid) in &got.found {
        index_entry(&mut out, mode, oid.as_str(), &listed.paths[*i]);
    }
    for (p, sha) in &listed.gitlinks {
        components(p)?;
        index_entry(&mut out, "160000", sha, p);
    }
    Ok(out)
}

/// The tree of `index_info`, built in a private temporary index (never the real one). Git
/// checks that every blob named exists in the object store.
#[cfg(unix)]
fn write_tree(top: &Path, git_dir: &Path, index_info: &[u8]) -> Result<String> {
    let idx = TempIndex::in_dir(git_dir);
    run_git(
        top,
        &["update-index", "--add", "-z", "--index-info"],
        &idx.env(),
        Some(index_info),
    )?;
    Ok(run_git(top, &["write-tree"], &idx.env(), None)?
        .trim()
        .to_string())
}

/// Windows: every file is hashed every time (no stat cache; the code as it was before it).
#[cfg(windows)]
fn tree_at(top: &Path, _git_dir: &Path, root: &Dir, _reuse: Reuse) -> Result<String> {
    // (mode, blob) for paths we do not hash ourselves (submodule commits).
    let mut gitlinks: BTreeMap<Vec<u8>, String> = BTreeMap::new();
    let mut paths: Vec<Vec<u8>> = Vec::new();
    let cached = run_git_bytes(top, &["ls-files", "-z", "-s"], &[], None)?;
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
        top,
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

    let mut index_info = Vec::new();
    let mut batch = Vec::new();
    let mut pinned_dirs = Vec::new();
    for p in paths {
        let mut parents = Vec::new();
        match capture_entry(root, &p, &mut parents)? {
            Some(BlobInput::File(file)) => {
                batch.push((p, file));
                // Windows hashes these names while every component is pinned against replacement.
                pinned_dirs.append(&mut parents);
                if batch.len() == 32 {
                    index_files(top, &mut batch, &mut index_info)?;
                    pinned_dirs.clear();
                }
            }
            Some(BlobInput::Link(target)) => {
                let sha = run_git(top, &["hash-object", "-w", "--stdin"], &[], Some(&target))?;
                index_entry(&mut index_info, "120000", sha.trim(), &p);
            }
            None | Some(BlobInput::Special) => {}
        }
    }
    index_files(top, &mut batch, &mut index_info)?;
    for (p, sha) in &gitlinks {
        components(p)?;
        index_entry(&mut index_info, "160000", sha, p);
    }
    let idx = TempIndex::new(top)?;
    run_git(
        top,
        &["update-index", "--add", "-z", "--index-info"],
        &idx.env(),
        Some(&index_info),
    )?;
    Ok(run_git(top, &["write-tree"], &idx.env(), None)?
        .trim()
        .to_string())
}

enum BlobInput {
    File(std::fs::File),
    Link(Vec<u8>),
    Special,
}

#[cfg(windows)]
fn capture_entry(root: &Dir, path: &[u8], chain: &mut Vec<Dir>) -> Result<Option<BlobInput>> {
    let parts = components(path)?;
    let (leaf, parents) = parts.split_last().expect("validated path");
    for parent in parents {
        let Some(dir) = chain.last().unwrap_or(root).capture_parent(parent)? else {
            return Ok(None);
        };
        chain.push(dir);
    }
    chain.last().unwrap_or(root).capture_leaf(leaf)
}

fn index_entry(out: &mut Vec<u8>, mode: &str, sha: &str, path: &[u8]) {
    out.extend_from_slice(format!("{mode} {sha}\t").as_bytes());
    out.extend_from_slice(path);
    out.push(0);
}

fn file_mode(file: &std::fs::File) -> Result<&'static str> {
    Ok(if is_exec(&file.metadata()?) {
        "100755"
    } else {
        "100644"
    })
}

fn hash_file(cwd: &Path, file: std::fs::File, write: bool) -> Result<String> {
    let mut git = git_command(cwd);
    git.arg("hash-object");
    if write {
        git.arg("-w");
    }
    let out = git.args(["--no-filters", "--stdin"]).stdin(file).output()?;
    if !out.status.success() {
        bail!(
            "git could not hash an opened file: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    Ok(std::str::from_utf8(&out.stdout)?.trim().to_owned())
}

/// Windows keeps the root, each ancestor and each leaf pinned without write/delete sharing until
/// the batch exits, so Git can read their names.
#[cfg(windows)]
fn index_files(
    cwd: &Path,
    batch: &mut Vec<(Vec<u8>, std::fs::File)>,
    out: &mut Vec<u8>,
) -> Result<()> {
    if batch.is_empty() {
        return Ok(());
    }
    // Git accepts C-quoted names on stdin, avoiding the Windows command-line length limit.
    use std::io::Write;
    let mut names = Vec::new();
    for (path, _) in batch.iter() {
        names.push(b'"');
        for &b in path {
            match b {
                b'"' | b'\\' | 0..=31 | 127 => write!(names, "\\{b:03o}")?,
                _ => names.push(b),
            }
        }
        names.extend_from_slice(b"\"\n");
    }
    let ids = run_git(
        cwd,
        &["hash-object", "-w", "--no-filters", "--stdin-paths"],
        &[],
        Some(&names),
    )?;
    if ids.lines().count() != batch.len() {
        bail!("git did not return an id for every pinned file");
    }
    for ((path, file), sha) in batch.drain(..).zip(ids.lines()) {
        index_entry(out, file_mode(&file)?, sha, &path);
    }
    Ok(())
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

/// Record the work tree as `refs/muster/<session>/<label>`. Replaces a ref of the same name, but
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
/// `refs/muster/<session>/<label>`, with the same checks (never through a symbolic ref).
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
    let commit = commit_tree(cwd, &tree, &format!("muster snapshot {session} {label}"))?;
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
    let pats: Vec<String> = match session {
        Some(s) => {
            ref_name(s, "x")?;
            vec![format!("{REF_NS}{s}/"), format!("{LEGACY_REF_NS}{s}/")]
        }
        None => vec![REF_NS.to_string(), LEGACY_REF_NS.to_string()],
    };
    let mut args = vec![
        "for-each-ref",
        "--sort=creatordate",
        "--format=%(refname)\t%(objectname)\t%(tree)\t%(symref)",
    ];
    args.extend(pats.iter().map(String::as_str));
    let out = git(cwd, &args)?;
    let mut v: Vec<SnapRef> = out
        .lines()
        .filter_map(|l| {
            let mut p = l.split('\t');
            let (r, c, t, sym) = (p.next()?, p.next()?, p.next()?, p.next().unwrap_or(""));
            if !sym.is_empty() {
                return None;
            }
            let rest = r
                .strip_prefix(REF_NS)
                .or_else(|| r.strip_prefix(LEGACY_REF_NS))?;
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
    // The same session and label under both names (not made by muster): the new name wins.
    let new_keys: Vec<(String, String)> = v
        .iter()
        .filter(|r| r.ref_name.starts_with(REF_NS))
        .map(|r| (r.session.clone(), r.label.clone()))
        .collect();
    v.retain(|r| {
        r.ref_name.starts_with(REF_NS) || !new_keys.contains(&(r.session.clone(), r.label.clone()))
    });
    Ok(v)
}

/// Delete snapshot ref `r`, only while it still points where `r` says (and with `--no-deref`, so a
/// symbolic ref planted in its place is not followed). Its objects stay until Git's own garbage
/// collection removes them.
pub fn delete(cwd: &Path, r: &SnapRef) -> Result<()> {
    let name = ref_name(&r.session, &r.label)?;
    if name != r.ref_name && legacy_ref_name(&r.session, &r.label)? != r.ref_name {
        bail!("{:?} is not a snapshot ref", r.ref_name);
    }
    git(
        cwd,
        &["update-ref", "--no-deref", "-d", &r.ref_name, &r.commit],
    )
    .map(|_| ())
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
    let out = run_git_bytes(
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
    let out = std::str::from_utf8(&out)
        .context("a changed path cannot be represented in the text diff")?;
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

#[cfg(unix)]
#[path = "snapshot_cache.rs"]
mod cache;

#[cfg(test)]
use fsops::write_below;
#[cfg(unix)]
use fsops::Leaf;
use fsops::{remove_checked, write_checked, Dir};

type CheckLeaf<'a> = dyn Fn(&Dir, &[u8]) -> Result<()> + 'a;

struct LeafGuard<'a> {
    replace: bool,
    check: &'a CheckLeaf<'a>,
}

impl LeafGuard<'_> {
    fn verify(&self, parent: &Dir, leaf: &[u8]) -> std::io::Result<()> {
        (self.check)(parent, leaf).map_err(std::io::Error::other)
    }

    #[cfg(test)]
    fn unchecked() -> Self {
        Self {
            replace: true,
            check: &|_, _| Ok(()),
        }
    }
}

fn check_expected_leaf(cwd: &Path, parent: &Dir, leaf: &[u8], mode: &str, sha: &str) -> Result<()> {
    let same = match parent.capture_leaf(leaf)? {
        None => mode == "000000",
        Some(BlobInput::Special) => false,
        Some(BlobInput::Link(target)) => {
            mode == "120000"
                && run_git(cwd, &["hash-object", "--stdin"], &[], Some(&target))?.trim() == sha
        }
        Some(BlobInput::File(file)) => {
            file_mode(&file)? == mode && hash_file(cwd, file, false)? == sha
        }
    };
    if !same {
        bail!("file, mode or symlink changed since undo was planned");
    }
    Ok(())
}

fn components<P: AsRef<[u8]> + ?Sized>(path: &P) -> Result<Vec<&[u8]>> {
    let bytes = path.as_ref();
    #[cfg(any(windows, target_vendor = "apple"))]
    std::str::from_utf8(bytes).context("snapshot path cannot be represented on this platform")?;
    let comps: Vec<&[u8]> = bytes.split(|c| *c == b'/').collect();
    if comps
        .iter()
        .any(|c| c.is_empty() || c.contains(&0) || *c == b"." || *c == b".." || *c == b".git")
    {
        bail!(
            "refusing a snapshot path that leaves the work tree: {:?}",
            String::from_utf8_lossy(bytes)
        );
    }
    #[cfg(windows)]
    for c in &comps {
        // Names a Windows path would reinterpret: drive letters / alternate data streams (`:`),
        // separators, wildcards, and trailing dots or spaces (silently stripped by Win32).
        let bad = c.eq_ignore_ascii_case(b".git")
            || c.iter().any(|b| b"\\:*?\"<>|\0".contains(b))
            || c.last().is_some_and(|b| *b == b'.' || *b == b' ');
        if bad {
            bail!(
                "refusing a snapshot path that Windows would reinterpret: {:?}",
                String::from_utf8_lossy(bytes)
            );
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
/// `undo-<k>`). Refuses unless `force` when the work tree matches none of the session's snapshots
/// (it holds changes muster never saw), and when a turn of another session ran in this work tree
/// while or after that snapshot was taken (see [`crate::turnlog`]): undo puts the whole tree back,
/// so it would revert that session's changes too. The current state is snapshotted first.
pub fn undo(cwd: &Path, session: &str, target: &str, force: bool) -> Result<UndoReport> {
    undo_confirmed(cwd, session, target, force, &[])
}

/// [`undo`], with the other sessions' work the user confirmed reverting (the keys
/// [`crate::turnlog::Shared::keys`] gives): it goes ahead when every such turn and undo is among
/// them, and a tree one of those sessions left counts as one the undo has seen.
pub fn undo_confirmed(
    cwd: &Path,
    session: &str,
    target: &str,
    force: bool,
    confirmed: &[String],
) -> Result<UndoReport> {
    undo_inner(cwd, session, target, force, confirmed, &mut || {})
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
    undo_inner(cwd, session, target, force, &[], between)
}

fn undo_inner(
    cwd: &Path,
    session: &str,
    target: &str,
    force: bool,
    confirmed: &[String],
    between: &mut dyn FnMut(),
) -> Result<UndoReport> {
    let _lease = worktree_lock(cwd, true)?;
    let mut target_ref = ref_name(session, target)?;
    if git(cwd, &["rev-parse", "-q", "--verify", &target_ref]).is_err() {
        // Not under the new name: a snapshot taken before the rename sits under the old one.
        let legacy = legacy_ref_name(session, target)?;
        if git(cwd, &["rev-parse", "-q", "--verify", &legacy]).is_ok() {
            target_ref = legacy;
        }
    }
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
    let own = list(cwd, Some(session))?;
    // Other sessions' work this undo would revert: refused unless forced or confirmed, and then
    // a tree those sessions left counts as seen too.
    let mut known = crate::turnlog::guard(cwd, session, target, force, confirmed)?;
    known.extend(own.iter().cloned());
    let (top, git_dir) = locate(cwd)?;
    let root = Dir::worktree_root(&top)?;
    // Every file is read again: what undo checks for unseen edits and saves for redo is what is
    // on disk, never an id taken on the word of stat data.
    let cur_tree = tree_at(&top, &git_dir, &root, Reuse::Rehash)?;
    if !force && !known.iter().any(|r| r.tree == cur_tree) {
        bail!(
            "the work tree has changes that no snapshot of session {session} contains \
             (edits muster did not see); re-run with --force to undo anyway (they are saved first)"
        );
    }
    let diff = run_git_bytes(
        &top,
        &[
            "diff-tree",
            "-r",
            "--no-renames",
            "--raw",
            "--no-abbrev",
            "-z",
            &cur_tree,
            &snap_tree,
        ],
        &[],
        None,
    )?;
    let mut fields = nul_split(&diff);
    let mut changes = Vec::new();
    while let Some(meta) = fields.next() {
        let path = fields.next().context("missing path in Git diff")?;
        components(path)?;
        let meta = std::str::from_utf8(meta)?
            .strip_prefix(':')
            .context("invalid Git diff header")?;
        let parts: Vec<_> = meta.split_ascii_whitespace().collect();
        let [before, after, old_sha, new_sha, _status] = parts.as_slice() else {
            bail!("invalid Git diff metadata");
        };
        let contents = match *after {
            "000000" => None,
            "160000" => bail!("cannot restore submodule changes"),
            mode => {
                let kind = match mode {
                    "120000" => Kind::Symlink,
                    "100755" => Kind::File { exec: true },
                    "100644" => Kind::File { exec: false },
                    _ => bail!("unsupported snapshot mode {mode}"),
                };
                Some((
                    kind,
                    run_git_bytes(&top, &["cat-file", "blob", new_sha], &[], None)?,
                ))
            }
        };
        if *before == "160000" {
            bail!("cannot restore submodule changes");
        }
        changes.push((path, *before, *old_sha, contents));
    }
    // Delete old leaves before creating replacements, including file-to-directory changes.
    changes.sort_by_key(|(_, _, _, contents)| contents.is_some());

    let last = own
        .iter()
        .filter_map(|r| r.label.strip_prefix("undo-")?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    let seq = last.checked_add(1).context("no available undo reference")?;
    let pre_label = format!("undo-{seq}");
    let name = ref_name(session, &pre_label)?;
    let commit = commit_tree(
        cwd,
        &cur_tree,
        &format!("muster snapshot {session} {pre_label}"),
    )?;
    // Empty old value means create only. Reuse the tree actually checked above for recovery.
    git(cwd, &["update-ref", "--no-deref", &name, &commit, ""])?;
    // In the work tree's turn log from here, even if it stops below: no turn runs beside it, and
    // a later undo to `pre_label` is placed by it.
    let _ = crate::turnlog::undone(cwd, session, target, &pre_label);
    between();
    let (mut restored, mut removed) = (0, 0);
    for (path, mode, sha, contents) in &changes {
        // The filesystem operation checks the same pinned parent it will mutate, after staging
        // the replacement. An uncoordinated writer can still race the final check and syscall
        // for an existing destination. For an absent destination the syscall enforces no-clobber.
        let guard = LeafGuard {
            replace: *mode != "000000",
            check: &|parent, leaf| check_expected_leaf(&top, parent, leaf, mode, sha),
        };
        let applied = match contents {
            Some((kind, data)) => write_checked(&root, path, *kind, data, &guard),
            None => remove_checked(&root, path, &guard),
        };
        if let Err(e) = applied {
            bail!("undo stopped at {:?}: {e:#}. Restored {restored}, removed {removed}. The pre-undo tree is saved as {name}", String::from_utf8_lossy(path));
        }
        if contents.is_some() {
            restored += 1;
        } else {
            removed += 1;
        }
    }
    Ok(UndoReport {
        target: target.to_string(),
        restored,
        removed,
        pre_undo: name,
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
        assert_eq!(s.ref_name, "refs/muster/s1/1");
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
                    .starts_with("muster-index")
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

    /// Move every snapshot ref of `d` to the namespace it had before the product was renamed.
    fn move_refs_to_legacy_namespace(p: &Path) {
        for r in list(p, None).unwrap() {
            let old = r.ref_name.replacen("refs/muster/", "refs/aura/", 1);
            sh(p, &["update-ref", &old, &r.commit]);
            sh(p, &["update-ref", "-d", &r.ref_name]);
        }
    }

    #[test]
    fn snapshots_under_the_old_namespace_are_listed_undone_and_deleted() {
        let d = repo();
        let p = d.path();
        let first = snapshot(p, "s", "1").unwrap();
        assert_eq!(first.ref_name, "refs/muster/s/1");
        fs::write(
            p.join("a.txt"),
            "agent
",
        )
        .unwrap();
        snapshot(p, "s", "1-end").unwrap();
        move_refs_to_legacy_namespace(p);
        assert!(sh(p, &["for-each-ref", "refs/muster/"]).is_empty());
        let names: Vec<String> = list(p, Some("s"))
            .unwrap()
            .into_iter()
            .map(|r| r.ref_name)
            .collect();
        assert_eq!(names, ["refs/aura/s/1", "refs/aura/s/1-end"]);
        // Undo to the old snapshot works, and its own save is written under the new name.
        undo(p, "s", "1", false).unwrap();
        assert_eq!(read(p, "a.txt").unwrap(), "one\n");
        assert!(!sh(p, &["rev-parse", "--verify", "refs/muster/s/undo-1"]).is_empty());
        assert!(sh(p, &["for-each-ref", "refs/aura/s/undo-1"]).is_empty());
        // New snapshots go to the new namespace only, beside the old ones.
        let next = snapshot(p, "s", "2").unwrap();
        assert_eq!(next.ref_name, "refs/muster/s/2");
        // Delete (prune) reaches an old ref.
        let old: Vec<SnapRef> = list(p, Some("s"))
            .unwrap()
            .into_iter()
            .filter(|r| r.ref_name.starts_with("refs/aura/"))
            .collect();
        assert_eq!(old.len(), 2);
        for r in &old {
            delete(p, r).unwrap();
        }
        assert!(sh(p, &["for-each-ref", "refs/aura/"]).is_empty());
        assert_eq!(list(p, None).unwrap().len(), 2); // undo-1 and 2
    }

    #[cfg(unix)]
    #[test]
    fn a_directory_replaced_by_a_link_is_stored_as_link_text() {
        let d = repo();
        fs::rename(d.path().join("sub"), d.path().join("new-location")).unwrap();
        std::os::unix::fs::symlink("new-location", d.path().join("sub")).unwrap();
        let tree = capture(d.path()).unwrap();
        assert_eq!(
            sh(d.path(), &["show", &format!("{tree}:sub")]),
            "new-location"
        );
        assert_eq!(
            sh(d.path(), &["show", &format!("{tree}:new-location/b.txt")]),
            "bee"
        );
        let files = sh(d.path(), &["ls-tree", "-r", "--name-only", &tree]);
        assert!(!files.lines().any(|name| name == "sub/b.txt"));
    }

    #[cfg(unix)]
    #[test]
    fn distinct_native_names_round_trip_without_aliasing() {
        use std::os::unix::ffi::OsStrExt;
        let d = repo();
        let raw = d.path().join(std::ffi::OsStr::from_bytes(b"changed-\xff"));
        let neighbor = d.path().join("changed-\u{fffd}");
        #[cfg(target_vendor = "apple")]
        if fs::write(&raw, b"before").is_err_and(|e| e.raw_os_error() == Some(libc::EILSEQ)) {
            // APFS cannot create this name, but Git can receive it in an old snapshot.
            // Include an ordinary change in the target and ensure preflight rejects the whole undo.
            fs::write(&neighbor, "neighbor").unwrap();
            let before = snapshot(d.path(), "s", "2").unwrap();
            let idx = TempIndex::in_dir(&git_dir(d.path()).unwrap());
            run_git(d.path(), &["read-tree", &before.tree], &idx.env(), None).unwrap();
            let sha = run_git(
                d.path(),
                &["hash-object", "-w", "--stdin"],
                &[],
                Some(b"target"),
            )
            .unwrap();
            let mut items = Vec::new();
            index_entry(&mut items, "100644", sha.trim(), b"a.txt");
            index_entry(&mut items, "100644", sha.trim(), b"changed-\xff");
            run_git(
                d.path(),
                &["update-index", "--add", "-z", "--index-info"],
                &idx.env(),
                Some(&items),
            )
            .unwrap();
            let target = run_git(d.path(), &["write-tree"], &idx.env(), None).unwrap();
            record(d.path(), "s", "1", target.trim()).unwrap();
            assert!(undo(d.path(), "s", "1", false)
                .unwrap_err()
                .to_string()
                .contains("represented"));
            assert_eq!(fs::read(&neighbor).unwrap(), b"neighbor");
            assert_eq!(fs::read(d.path().join("a.txt")).unwrap(), b"one\n");
            return;
        }
        fs::write(&raw, b"before").unwrap();
        fs::write(&neighbor, b"neighbor").unwrap();
        snapshot(d.path(), "s", "1").unwrap();
        fs::write(&raw, b"after").unwrap();
        snapshot(d.path(), "s", "1-end").unwrap();
        undo(d.path(), "s", "1", false).unwrap();
        assert_eq!(fs::read(&raw).unwrap(), b"before");
        assert_eq!(fs::read(&neighbor).unwrap(), b"neighbor");
        undo(d.path(), "s", "undo-1", false).unwrap();
        assert_eq!(fs::read(&raw).unwrap(), b"after");
        assert_eq!(fs::read(&neighbor).unwrap(), b"neighbor");
    }

    #[test]
    fn an_independent_editor_save_survives_a_partial_undo() {
        let d = repo();
        let p = d.path();
        snapshot(p, "s", "1").unwrap();
        fs::write(p.join("a.txt"), "agent-a").unwrap();
        fs::write(p.join("sub/b.txt"), "agent-b").unwrap();
        let end = snapshot(p, "s", "1-end").unwrap();
        let e = undo_with(p, "s", "1", false, &mut || {
            fs::write(p.join("sub/b.txt"), "saved in editor").unwrap();
        })
        .unwrap_err()
        .to_string();
        assert!(
            e.contains("Restored 1, removed 0") && e.contains("refs/muster/s/undo-1"),
            "{e}"
        );
        assert_eq!(read(p, "a.txt").as_deref(), Some("one\n"));
        assert_eq!(read(p, "sub/b.txt").as_deref(), Some("saved in editor"));
        assert_eq!(
            sh(p, &["rev-parse", "refs/muster/s/undo-1^{tree}"]),
            end.tree
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_new_undo_observes_an_unconfirmed_group_after_its_owner_exits() {
        use std::os::unix::process::CommandExt;
        let d = repo();
        snapshot(d.path(), "s", "1").unwrap();
        let mut child = Command::new("sh")
            .args(["-c", "read hold"])
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        // No in-memory lease or watcher exists. This is what a new invocation sees.
        let marker = mark_unconfirmed_group(d.path(), child.id()).unwrap();
        let stopped = undo(d.path(), "s", "1", false).unwrap_err().to_string();
        drop(child.stdin.take());
        child.wait().unwrap();
        assert!(
            stopped.contains("could not be confirmed stopped"),
            "{stopped}"
        );
        undo(d.path(), "s", "1", false).unwrap();
        assert!(!marker.exists(), "expired marker was not collected");
    }

    #[test]
    fn turns_and_restores_coordinate_across_subdirectories() {
        const CHILD_DIR: &str = "MUSTER_TEST_LOCKED_WORKTREE";
        if let Some(dir) = std::env::var_os(CHILD_DIR) {
            let dir = Path::new(&dir);
            assert!(turn_lease(dir).is_err());
            assert!(undo(dir, "s", "1", true).is_err());
            return;
        }
        let d = repo();
        let p = d.path();
        snapshot(p, "s", "1").unwrap();
        let turn = turn_lease(&p.join("sub")).unwrap();
        let second_turn = turn_lease(p).unwrap();
        assert!(undo(p, "s", "1", true).is_err());
        drop((turn, second_turn));
        let first = undo_with(p, "s", "1", false, &mut || {
            assert!(turn_lease(&p.join("sub")).is_err());
            assert!(undo(p, "s", "1", true).is_err());
            let child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "snapshot::tests::turns_and_restores_coordinate_across_subdirectories",
                ])
                .env(CHILD_DIR, p.join("sub"))
                .output()
                .unwrap();
            assert!(
                child.status.success(),
                "{}",
                String::from_utf8_lossy(&child.stdout)
            );
        })
        .unwrap();
        let second = undo(p, "s", "1", false).unwrap();
        assert_eq!(first.pre_undo_label, "undo-1");
        assert_eq!(second.pre_undo_label, "undo-2");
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
        for exclude_link in [false, true] {
            let d = repo();
            let p = d.path();
            let outside = tempfile::tempdir().unwrap();
            snapshot(p, "s", "1").unwrap(); // has sub/b.txt
            fs::remove_dir_all(p.join("sub")).unwrap();
            snapshot(p, "s", "1-end").unwrap();
            if exclude_link {
                fs::write(p.join(".git/info/exclude"), "sub\n").unwrap();
            }
            link_dir(outside.path(), &p.join("sub"));
            let result = undo(p, "s", "1", true);
            // Git on Unix lists the directory symlink as a leaf. Git for Windows can enumerate
            // a junction as a directory, leaving no link entry in the captured recovery tree.
            let saved = sh(p, &["ls-tree", "refs/muster/s/undo-1", "--", "sub"]);
            if exclude_link {
                assert!(saved.is_empty(), "the excluded link cannot be recovered");
            }
            match saved.split_whitespace().next() {
                Some("120000") => {
                    result.unwrap();
                    assert!(!is_link(&p.join("sub")));
                    assert_eq!(read(p, "sub/b.txt").unwrap(), "bee\n");
                }
                None => {
                    let error = result.unwrap_err().to_string();
                    assert!(error.contains("refusing to go through"), "{error}");
                    assert!(is_link(&p.join("sub")), "the unrecorded link must survive");
                }
                other => panic!("unexpected recovery entry for the link: {other:?}"),
            }
            assert!(
                fs::read_dir(outside.path()).unwrap().next().is_none(),
                "nothing written outside"
            );
        }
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
        sh(
            p,
            &["symbolic-ref", "refs/muster/s/1-end", "refs/heads/main"],
        );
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
    fn an_editor_save_during_staging_survives_undo() {
        let d = repo();
        let root = Dir::worktree_root(d.path()).unwrap();
        let sha = sh(d.path(), &["hash-object", "--no-filters", "a.txt"]);
        let target = d.path().join("a.txt");
        let is_staged = || {
            fs::read_dir(d.path()).unwrap().flatten().any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".muster-restore-")
            })
        };
        let guard = LeafGuard {
            replace: true,
            check: &|parent, leaf| {
                assert!(is_staged(), "verification must follow staging");
                fs::write(&target, b"editor save")?;
                check_expected_leaf(d.path(), parent, leaf, "100644", &sha)
            },
        };
        let result = write_checked(
            &root,
            "a.txt",
            Kind::File { exec: false },
            b"restore",
            &guard,
        );
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("changed since undo"));
        assert_eq!(fs::read(target).unwrap(), b"editor save");
        assert!(!is_staged());
    }

    #[test]
    fn an_absent_restore_never_overwrites_a_concurrent_creation() {
        let d = repo();
        let root = Dir::worktree_root(d.path()).unwrap();
        let target = d.path().join("new");
        for kind in [Kind::File { exec: false }, Kind::Symlink] {
            let guard = LeafGuard {
                replace: false,
                check: &|parent, leaf| {
                    check_expected_leaf(d.path(), parent, leaf, "000000", "")?;
                    fs::write(&target, b"new user file")?;
                    Ok(())
                },
            };
            assert!(write_checked(&root, "new", kind, b"a.txt", &guard).is_err());
            assert_eq!(fs::read(&target).unwrap(), b"new user file");
            fs::remove_file(&target).unwrap();
            assert!(!fs::read_dir(d.path()).unwrap().flatten().any(|e| e
                .file_name()
                .to_string_lossy()
                .starts_with(".muster-restore-")));
        }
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

    /// The incremental snapshot (Unix) against the snapshot as it was before it.
    #[cfg(unix)]
    mod incremental {
        use super::*;
        use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

        /// `tree_at` as it was before the stat cache (main at eda8cfb), kept as the oracle: every
        /// file hashed every time, each path's directories opened again from the root, 32 files
        /// per git process.
        fn old_tree_at(top: &Path, root: &Dir) -> Result<String> {
            // (mode, blob) for paths we do not hash ourselves (submodule commits).
            let mut gitlinks: BTreeMap<Vec<u8>, String> = BTreeMap::new();
            let mut paths: Vec<Vec<u8>> = Vec::new();
            let cached = run_git_bytes(top, &["ls-files", "-z", "-s"], &[], None)?;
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
                top,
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

            let mut index_info = Vec::new();
            let mut batch = Vec::new();
            for p in paths {
                let mut parents = Vec::new();
                match old_capture_entry(root, &p, &mut parents)? {
                    Some(BlobInput::File(file)) => {
                        batch.push((p, file));
                        if batch.len() == 32 {
                            old_index_files(top, &mut batch, &mut index_info)?;
                        }
                    }
                    Some(BlobInput::Link(target)) => {
                        let sha =
                            run_git(top, &["hash-object", "-w", "--stdin"], &[], Some(&target))?;
                        index_entry(&mut index_info, "120000", sha.trim(), &p);
                    }
                    None | Some(BlobInput::Special) => {}
                }
            }
            old_index_files(top, &mut batch, &mut index_info)?;
            for (p, sha) in &gitlinks {
                components(p)?;
                index_entry(&mut index_info, "160000", sha, p);
            }
            let idx = TempIndex::in_dir(&git_dir(top)?);
            run_git(
                top,
                &["update-index", "--add", "-z", "--index-info"],
                &idx.env(),
                Some(&index_info),
            )?;
            Ok(run_git(top, &["write-tree"], &idx.env(), None)?
                .trim()
                .to_string())
        }

        fn old_capture_entry(
            root: &Dir,
            path: &[u8],
            chain: &mut Vec<Dir>,
        ) -> Result<Option<BlobInput>> {
            let parts = components(path)?;
            let (leaf, parents) = parts.split_last().expect("validated path");
            for parent in parents {
                let Some(dir) = chain.last().unwrap_or(root).capture_parent(parent)? else {
                    return Ok(None);
                };
                chain.push(dir);
            }
            chain.last().unwrap_or(root).capture_leaf(leaf)
        }

        fn old_index_files(
            cwd: &Path,
            batch: &mut Vec<(Vec<u8>, std::fs::File)>,
            out: &mut Vec<u8>,
        ) -> Result<()> {
            if batch.is_empty() {
                return Ok(());
            }
            use std::os::{fd::AsRawFd, unix::process::CommandExt};
            let mut git = git_command(cwd);
            git.args(["hash-object", "-w", "--no-filters", "--"]);
            let fds: Vec<_> = batch.iter().map(|(_, f)| f.as_raw_fd()).collect();
            for fd in &fds {
                git.arg(format!("/dev/fd/{fd}"));
            }
            // SAFETY: as in the code this copies: fcntl in the child only.
            unsafe {
                git.pre_exec(move || {
                    for fd in &fds {
                        if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                    }
                    Ok(())
                });
            }
            let result = git.stdin(Stdio::null()).output()?;
            if !result.status.success() {
                bail!(
                    "git could not hash opened files: {}",
                    String::from_utf8_lossy(&result.stderr)
                );
            }
            let ids: Vec<_> = std::str::from_utf8(&result.stdout)?.lines().collect();
            if ids.len() != batch.len() {
                bail!("git did not return an id for every opened file");
            }
            for ((path, file), sha) in batch.drain(..).zip(ids) {
                index_entry(out, file_mode(&file)?, sha, &path);
            }
            Ok(())
        }

        /// Whether the temporary directories' filesystem is one the stat cache trusts (on any
        /// other, every file is hashed every time and the counts below do not apply).
        fn trusted_here(p: &Path) -> bool {
            let trusted = Dir::worktree_root(p).unwrap().keeps_trusted_stat();
            if !trusted {
                eprintln!("the stat cache is off on this filesystem: reuse not checked");
            }
            trusted
        }

        /// A start far enough after every file was written that no entry is racy.
        fn later() -> i128 {
            cache::now() + 10 * 1_000_000_000
        }

        /// A work tree with its own stat cache (never the process-wide one, which other tests
        /// share), snapshotted through [`tree_with`].
        struct Probe {
            dir: tempfile::TempDir,
            held: cache::TreeCache,
        }

        impl Probe {
            fn new(dir: tempfile::TempDir) -> Probe {
                Probe {
                    dir,
                    held: cache::TreeCache::default(),
                }
            }

            fn p(&self) -> &Path {
                self.dir.path()
            }

            fn take_at(&mut self, start: i128, reuse: Reuse) -> (String, Work) {
                let (top, git_dir) = locate(self.dir.path()).unwrap();
                let root = Dir::worktree_root(&top).unwrap();
                tree_with(&top, &git_dir, &root, reuse, &mut self.held, start).unwrap()
            }

            /// A snapshot with every entry settled, checked against the oracle.
            fn take(&mut self) -> (String, Work) {
                let (tree, work) = self.take_at(later(), Reuse::Cached);
                assert_eq!(
                    tree,
                    self.oracle(),
                    "the incremental tree differs from the old one"
                );
                (tree, work)
            }

            fn oracle(&self) -> String {
                let top = toplevel(self.dir.path()).unwrap();
                old_tree_at(&top, &Dir::worktree_root(&top).unwrap()).unwrap()
            }

            fn show(&self, tree: &str, path: &str) -> String {
                sh(self.p(), &["show", &format!("{tree}:{path}")])
            }

            fn entry(&self, tree: &str, path: &str) -> String {
                sh(self.p(), &["ls-tree", tree, "--", path])
            }
        }

        fn mkfifo(p: &Path) {
            let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
            // SAFETY: a NUL-terminated path.
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
        }

        fn set_mtime(p: &Path, t: std::time::SystemTime) {
            let f = fs::OpenOptions::new().write(true).open(p).unwrap();
            f.set_times(fs::FileTimes::new().set_modified(t)).unwrap();
        }

        /// The fixture: nested directories, an executable, symlinks (to a file, to a directory,
        /// dangling, absolute), empty and large files, CRLF text under a `text` attribute (never
        /// converted), names with spaces, unicode and a tab, untracked and ignored files, a tracked
        /// file a later rule ignores, a tracked file deleted, one replaced by a directory, one by a
        /// FIFO, one by a link, a directory replaced by a link, a submodule commit, a conflict.
        fn varied() -> tempfile::TempDir {
            let d = repo();
            let p = d.path();
            fs::create_dir_all(p.join("deep/er/est")).unwrap();
            fs::write(p.join("deep/er/est/leaf.txt"), "leaf\n").unwrap();
            fs::write(p.join("deep/top.txt"), "top\n").unwrap();
            fs::write(p.join("empty"), "").unwrap();
            fs::write(p.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
            fs::set_permissions(p.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
            fs::write(p.join("sp ace \u{e9}.txt"), "unicode\n").unwrap();
            fs::create_dir(p.join("dir with space")).unwrap();
            fs::write(p.join("dir with space/\u{65e5}\u{672c}.md"), "kanji\n").unwrap();
            fs::write(p.join("tab\there"), "tab\n").unwrap();
            fs::write(p.join("big.bin"), vec![7u8; 300_000]).unwrap();
            fs::write(p.join("crlf.txt"), "a\r\nb\r\n").unwrap();
            fs::write(p.join(".gitattributes"), "*.txt text eol=lf\n").unwrap();
            symlink("a.txt", p.join("link")).unwrap();
            symlink("/nonexistent/target", p.join("dangling")).unwrap();
            symlink("sub", p.join("dirlink")).unwrap();
            for f in [
                "gone.txt",
                "to-dir",
                "to-fifo",
                "to-link",
                "ignored-later.txt",
            ] {
                fs::write(p.join(f), format!("{f}\n")).unwrap();
            }
            fs::create_dir(p.join("olddir")).unwrap();
            fs::write(p.join("olddir/x.txt"), "x\n").unwrap();
            sh(p, &["add", "-A"]);
            sh(p, &["commit", "-q", "-m", "varied"]);
            // the work tree moves on from the index
            fs::write(
                p.join(".gitignore"),
                "ignored.log\nignored-later.txt\nbuild/\n",
            )
            .unwrap();
            fs::write(p.join("a.txt"), "edited\n").unwrap();
            fs::remove_file(p.join("gone.txt")).unwrap();
            fs::remove_file(p.join("to-dir")).unwrap();
            fs::create_dir(p.join("to-dir")).unwrap();
            fs::write(p.join("to-dir/inner.txt"), "inner\n").unwrap();
            fs::remove_file(p.join("to-fifo")).unwrap();
            mkfifo(&p.join("to-fifo"));
            fs::remove_file(p.join("to-link")).unwrap();
            symlink("a.txt", p.join("to-link")).unwrap();
            fs::rename(p.join("olddir"), p.join("olddir.moved")).unwrap();
            symlink("olddir.moved", p.join("olddir")).unwrap();
            fs::write(p.join("untracked.txt"), "u\n").unwrap();
            fs::write(p.join("ignored.log"), "ignored\n").unwrap();
            fs::create_dir(p.join("build")).unwrap();
            fs::write(p.join("build/out.o"), "obj\n").unwrap();
            #[cfg(target_os = "linux")]
            {
                use std::os::unix::ffi::OsStrExt;
                fs::write(p.join(std::ffi::OsStr::from_bytes(b"raw-\xff")), "raw\n").unwrap();
            }
            // a submodule commit and a three-way conflict, in the index only
            let head = sh(p, &["rev-parse", "HEAD"]);
            sh(
                p,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("160000,{head},vendor/lib"),
                ],
            );
            let blob = |text: &str| {
                let o = Command::new("git")
                    .arg("-C")
                    .arg(p)
                    .args(["hash-object", "-w", "--stdin"])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .spawn()
                    .and_then(|mut c| {
                        use std::io::Write;
                        c.stdin.take().unwrap().write_all(text.as_bytes())?;
                        c.wait_with_output()
                    })
                    .unwrap();
                String::from_utf8(o.stdout).unwrap().trim().to_string()
            };
            let stages: String = (1..=3)
                .map(|n| {
                    format!(
                        "100644 {} {n}\tconflict.txt\n",
                        blob(&format!("stage {n}\n"))
                    )
                })
                .collect();
            let mut c = Command::new("git")
                .arg("-C")
                .arg(p)
                .args(["update-index", "--index-info"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            {
                use std::io::Write;
                c.stdin
                    .take()
                    .unwrap()
                    .write_all(stages.as_bytes())
                    .unwrap();
            }
            assert!(c.wait().unwrap().success());
            fs::write(
                p.join("conflict.txt"),
                "<<<<<<< ours\n=======\n>>>>>>> theirs\n",
            )
            .unwrap();
            d
        }

        #[test]
        fn the_incremental_snapshot_equals_the_old_one_on_a_varied_tree() {
            let mut t = Probe::new(varied());
            let trusted = trusted_here(t.p());
            let (cold, w) = t.take();
            assert_eq!(w.reused, 0);
            assert!(w.hashed >= 18 && w.links == 5, "{w:?}");
            if trusted {
                assert_eq!(w.kept, w.hashed + w.links, "every entry settled is kept");
            }
            // what the tree holds, read back
            assert_eq!(
                t.entry(&cold, "run.sh").split_whitespace().next(),
                Some("100755")
            );
            assert_eq!(
                t.entry(&cold, "link").split_whitespace().next(),
                Some("120000")
            );
            assert_eq!(
                t.entry(&cold, "vendor/lib").split_whitespace().next(),
                Some("160000")
            );
            assert_eq!(t.show(&cold, "olddir"), "olddir.moved");
            assert_eq!(t.show(&cold, "to-dir/inner.txt"), "inner");
            for absent in [
                "gone.txt",
                "to-fifo",
                "olddir/x.txt",
                "ignored.log",
                "build/out.o",
            ] {
                assert!(t.entry(&cold, absent).is_empty(), "{absent}");
            }
            assert!(
                !t.entry(&cold, "ignored-later.txt").is_empty(),
                "tracked stays"
            );
            let crlf = sh(t.p(), &["cat-file", "-p", &format!("{cold}:crlf.txt")]);
            assert!(crlf.contains('\r'), "no filter converted the bytes");
            // warm: nothing is read again, and the tree is the same
            let (warm, w) = t.take();
            assert_eq!(warm, cold);
            if trusted {
                assert_eq!((w.hashed, w.links), (0, 0), "{w:?}");
                assert_eq!(w.reused, w.kept);
            }
            // undo's mode reads everything again, to the same tree
            let (full, w) = t.take_at(later(), Reuse::Rehash);
            assert_eq!(full, cold);
            assert_eq!(w.reused, 0);
            // a round of changes of every kind, against the warm cache
            let p = t.p().to_path_buf();
            fs::write(p.join("deep/top.txt"), "top, longer now\n").unwrap();
            fs::set_permissions(p.join("empty"), fs::Permissions::from_mode(0o755)).unwrap();
            fs::remove_file(p.join("deep/er/est/leaf.txt")).unwrap();
            fs::remove_file(p.join("link")).unwrap();
            symlink("sub/b.txt", p.join("link")).unwrap();
            fs::remove_file(p.join("untracked.txt")).unwrap();
            fs::create_dir(p.join("untracked.txt")).unwrap();
            fs::write(p.join("untracked.txt/now-a-dir"), "d\n").unwrap();
            fs::write(p.join("new file.txt"), "new\n").unwrap();
            let (changed, w) = t.take();
            assert_ne!(changed, cold);
            assert_eq!(t.show(&changed, "link"), "sub/b.txt");
            assert_eq!(
                t.entry(&changed, "empty").split_whitespace().next(),
                Some("100755")
            );
            assert!(t.entry(&changed, "deep/er/est/leaf.txt").is_empty());
            if trusted {
                assert_eq!((w.hashed, w.links), (4, 1), "{w:?}");
            }
        }

        /// The cold snapshot of a fresh fixture, then the warm one: the base of the rules below
        /// (`None` where the cache is off).
        fn primed() -> Option<Probe> {
            let mut t = Probe::new(repo());
            if !trusted_here(t.p()) {
                return None;
            }
            let (_, w) = t.take();
            assert_eq!((w.hashed, w.kept), (3, 3), "{w:?}");
            let (_, w) = t.take();
            assert_eq!((w.reused, w.hashed), (3, 0), "{w:?}");
            Some(t)
        }

        #[test]
        fn a_size_change_is_read_again() {
            let Some(mut t) = primed() else {
                return;
            };
            fs::write(t.p().join("a.txt"), "one and more\n").unwrap();
            let (tree, w) = t.take();
            assert_eq!((w.reused, w.hashed), (2, 1), "{w:?}");
            assert_eq!(t.show(&tree, "a.txt"), "one and more");
        }

        #[test]
        fn an_mtime_change_is_read_again() {
            let Some(mut t) = primed() else {
                return;
            };
            let f = t.p().join("a.txt");
            let old = fs::metadata(&f).unwrap();
            set_mtime(
                &f,
                old.modified().unwrap() - std::time::Duration::from_secs(60),
            );
            let (_, w) = t.take();
            assert_eq!((w.reused, w.hashed), (2, 1), "{w:?}");
        }

        #[test]
        fn a_ctime_only_change_by_chmod_or_utimes_is_read_again() {
            let Some(mut t) = primed() else {
                return;
            };
            let f = t.p().join("a.txt");
            let before = fs::metadata(&f).unwrap();
            // the same mode again, then the same modification time again: only ctime moves
            fs::set_permissions(&f, before.permissions()).unwrap();
            let (_, w) = t.take();
            assert_eq!((w.reused, w.hashed), (2, 1), "chmod: {w:?}");
            let (_, w) = t.take();
            assert_eq!((w.reused, w.hashed), (3, 0), "{w:?}");
            set_mtime(&f, before.modified().unwrap());
            let after = fs::metadata(&f).unwrap();
            assert_eq!(
                (after.mtime(), after.mtime_nsec()),
                (before.mtime(), before.mtime_nsec())
            );
            assert_eq!(
                (after.ino(), after.size(), after.mode()),
                (before.ino(), before.size(), before.mode())
            );
            let (_, w) = t.take();
            assert_eq!((w.reused, w.hashed), (2, 1), "utimes: {w:?}");
        }

        #[test]
        fn an_inode_change_by_rename_over_is_read_again() {
            let Some(mut t) = primed() else {
                return;
            };
            let f = t.p().join("a.txt");
            let before = fs::metadata(&f).unwrap();
            // same size, same modification time, other content, other inode
            let tmp = t.p().join("a.txt.tmp");
            fs::write(&tmp, "two\n").unwrap();
            set_mtime(&tmp, before.modified().unwrap());
            fs::rename(&tmp, &f).unwrap();
            let after = fs::metadata(&f).unwrap();
            assert_eq!(
                (after.size(), after.mtime(), after.mtime_nsec()),
                (before.size(), before.mtime(), before.mtime_nsec())
            );
            assert_ne!(after.ino(), before.ino());
            let (tree, w) = t.take();
            assert_eq!((w.reused, w.hashed), (2, 1), "{w:?}");
            assert_eq!(t.show(&tree, "a.txt"), "two");
        }

        #[test]
        fn a_racy_entry_is_not_kept_until_its_times_are_old_enough() {
            let mut t = Probe::new(repo());
            if !trusted_here(t.p()) {
                return;
            }
            fs::write(t.p().join("a.txt"), "just written\n").unwrap();
            // hashed at once (the real clock): every file was just written, so all are racy
            let (tree, w) = t.take_at(cache::now(), Reuse::Cached);
            assert_eq!(tree, t.oracle());
            assert_eq!(w.hashed, 3);
            assert!(
                cache::cached_in(&t.held, b"a.txt").is_none(),
                "a racy entry was kept"
            );
            // so it is read again, and kept once its snapshot starts late enough
            let (_, w) = t.take();
            assert!(w.hashed >= 1, "{w:?}");
            assert!(cache::cached_in(&t.held, b"a.txt").is_some());
            let (_, w) = t.take();
            assert_eq!((w.reused, w.hashed), (3, 0), "{w:?}");
        }

        #[test]
        fn a_symlink_swapped_in_for_a_cached_file_is_stored_as_a_link_never_followed() {
            let Some(mut t) = primed() else {
                return;
            };
            let outside = tempfile::tempdir().unwrap();
            let secret = outside.path().join("secret");
            fs::write(&secret, "precious\n").unwrap();
            fs::remove_file(t.p().join("a.txt")).unwrap();
            symlink(&secret, t.p().join("a.txt")).unwrap();
            let (tree, w) = t.take();
            assert_eq!((w.reused, w.hashed, w.links), (2, 0, 1), "{w:?}");
            assert_eq!(
                t.entry(&tree, "a.txt").split_whitespace().next(),
                Some("120000")
            );
            assert_eq!(t.show(&tree, "a.txt"), secret.to_str().unwrap());
            let all = sh(t.p(), &["ls-tree", "-r", &tree]);
            let leaked = sh(
                t.p(),
                &["hash-object", "--no-filters", secret.to_str().unwrap()],
            );
            assert!(!all.contains(&leaked), "the link target's content was read");
        }

        #[test]
        fn a_cached_directory_swapped_for_a_link_outward_is_never_followed() {
            let Some(mut t) = primed() else {
                return;
            };
            let outside = tempfile::tempdir().unwrap();
            fs::write(outside.path().join("b.txt"), "outside\n").unwrap();
            fs::remove_dir_all(t.p().join("sub")).unwrap();
            symlink(outside.path(), t.p().join("sub")).unwrap();
            let (tree, w) = t.take();
            assert_eq!(w.links, 1, "{w:?}");
            assert_eq!(t.show(&tree, "sub"), outside.path().to_str().unwrap());
            assert!(t.entry(&tree, "sub/b.txt").is_empty());
        }

        #[test]
        fn a_cached_file_replaced_by_a_directory_or_a_fifo() {
            let Some(mut t) = primed() else {
                return;
            };
            fs::remove_file(t.p().join("a.txt")).unwrap();
            fs::create_dir(t.p().join("a.txt")).unwrap();
            fs::write(t.p().join("a.txt/in"), "in\n").unwrap();
            fs::remove_file(t.p().join("sub/b.txt")).unwrap();
            mkfifo(&t.p().join("sub/b.txt")); // a reader of it would block for ever
            let (tree, w) = t.take();
            assert_eq!((w.reused, w.hashed), (1, 1), "{w:?}");
            assert_eq!(t.show(&tree, "a.txt/in"), "in");
            assert!(t.entry(&tree, "sub/b.txt").is_empty());
            assert!(cache::cached_in(&t.held, b"a.txt").is_none());
            assert!(cache::cached_in(&t.held, b"sub/b.txt").is_none());
        }

        #[test]
        fn deleted_files_leave_the_tree_and_the_cache() {
            let Some(mut t) = primed() else {
                return;
            };
            fs::remove_file(t.p().join("sub/b.txt")).unwrap();
            let (tree, w) = t.take();
            assert_eq!((w.reused, w.hashed, w.kept), (2, 0, 2), "{w:?}");
            assert!(t.entry(&tree, "sub/b.txt").is_empty());
            assert_eq!(t.held.entries.len(), 2);
            fs::write(t.p().join("sub/b.txt"), "bee\n").unwrap();
            let (_, w) = t.take();
            assert_eq!(
                (w.reused, w.hashed),
                (2, 1),
                "a path back is read again: {w:?}"
            );
        }

        #[test]
        fn a_cached_id_the_object_store_no_longer_has_is_read_again() {
            let Some(mut t) = primed() else {
                return;
            };
            // as if the blob had been pruned, or another repository were at this path
            let missing = cache::Oid::parse(&"deadbeef".repeat(5)).unwrap();
            for (_, e) in t.held.entries.iter_mut() {
                e.oid = missing;
            }
            let (tree, w) = t.take();
            assert!(w.retried, "{w:?}");
            assert_eq!((w.reused, w.hashed), (0, 3), "{w:?}");
            assert_eq!(t.show(&tree, "a.txt"), "one");
            assert!(t.held.entries.iter().all(|(_, e)| e.oid != missing));
        }

        #[test]
        fn a_file_written_while_git_read_it_is_not_kept() {
            let t = Probe::new(repo());
            let root = Dir::worktree_root(t.p()).unwrap();
            let file = root.open_leaf_file(b"a.txt").unwrap();
            use std::os::fd::AsRawFd;
            let before = cache::Stat::of(&fsops::fstat_fd(file.as_raw_fd()).unwrap());
            fs::write(t.p().join("a.txt"), "changed while it was read\n").unwrap();
            let mut g = Gather {
                trusted: before.map(|s| s.dev()),
                start: later(),
                found: vec![Found {
                    path: 0,
                    mode: "",
                    oid: None,
                    keep: None,
                }],
                work: Work::default(),
            };
            let ids = hash_open_files(t.p(), &[&file]);
            g.hashed(
                vec![Pending {
                    at: 0,
                    file,
                    before,
                }],
                ids,
            )
            .unwrap();
            assert!(g.found[0].oid.is_some());
            assert!(
                g.found[0].keep.is_none(),
                "an entry that changed while read was kept"
            );
        }

        #[test]
        fn undo_never_takes_an_id_on_the_word_of_stat_data() {
            let d = repo();
            let p = d.path();
            snapshot(p, "s", "1").unwrap();
            fs::write(p.join("a.txt"), "two\n").unwrap();
            let end = snapshot(p, "s", "1-end").unwrap();
            // an entry that lies: a.txt as it is now (its stat data) but the blob of "one"
            let top = toplevel(p).unwrap();
            let one = sh(p, &["rev-parse", "HEAD:a.txt"]);
            let st = fsops::Dir::worktree_root(&top)
                .unwrap()
                .stat_leaf(b"a.txt")
                .unwrap();
            let fsops::Leaf::File(st) = st else {
                panic!("a.txt is a file")
            };
            cache::plant(&top, b"a.txt", cache::Stat::of(&st).unwrap(), &one);
            // undo reads a.txt itself: it sees "two" (the 1-end tree), so it restores "one"
            undo(p, "s", "1", false).unwrap();
            assert_eq!(read(p, "a.txt").unwrap(), "one\n");
            assert_eq!(
                sh(p, &["rev-parse", "refs/muster/s/undo-1^{tree}"]),
                end.tree
            );
        }

        /// The end-to-end case the stat cache must not miss: between two snapshots a file's
        /// content changes with its size kept, and its modification time is put back.
        #[test]
        fn a_same_size_edit_with_its_mtime_put_back_is_snapshotted_and_undone() {
            let d = repo();
            let p = d.path();
            let f = p.join("a.txt");
            // old enough that the first snapshot keeps its entry (not racy)
            std::thread::sleep(std::time::Duration::from_millis(3_100));
            let first = snapshot(p, "s", "1").unwrap();
            let top = toplevel(p).unwrap();
            let kept = cache::cached(&top, b"a.txt");
            assert!(
                kept.is_some() || !trusted_here(p),
                "the first snapshot kept a.txt"
            );
            let before = fs::metadata(&f).unwrap();
            fs::write(&f, "two\n").unwrap(); // same size as "one\n"
            set_mtime(&f, before.modified().unwrap());
            let after = fs::metadata(&f).unwrap();
            assert_eq!(
                (
                    after.ino(),
                    after.size(),
                    after.mode(),
                    after.mtime(),
                    after.mtime_nsec()
                ),
                (
                    before.ino(),
                    before.size(),
                    before.mode(),
                    before.mtime(),
                    before.mtime_nsec()
                ),
                "only the content and the status-change time differ"
            );
            assert_ne!(
                (after.ctime(), after.ctime_nsec()),
                (before.ctime(), before.ctime_nsec())
            );
            let second = snapshot(p, "s", "1-end").unwrap();
            assert_eq!(sh(p, &["show", &format!("{}:a.txt", second.tree)]), "two");
            if kept.is_some() {
                assert_ne!(
                    cache::cached(&top, b"a.txt"),
                    kept,
                    "the stale entry is gone"
                );
            }
            undo(p, "s", "1", false).unwrap();
            assert_eq!(read(p, "a.txt").unwrap(), "one\n");
            assert_eq!(sh(p, &["show", &format!("{}:a.txt", first.tree)]), "one");
        }

        #[test]
        fn the_hash_plan_keeps_an_eighth_of_the_descriptor_limit() {
            let limits = [
                (256, 16),
                (1024, 2),
                (2048, 2),
                (20_000, 2),
                (1 << 20, 16),
                (0, 1),
            ];
            for (soft, cpus) in limits {
                for files in [0, 1, 742, 7_104, 1_000_000] {
                    let plan = HashPlan::for_limits(soft, cpus, files);
                    let held = if plan.workers > 1 {
                        (plan.workers + 1) * plan.batch
                    } else {
                        plan.batch
                    };
                    assert!(
                        held <= (soft / 8).max(32),
                        "{soft} {cpus} {files}: {plan:?}"
                    );
                    assert!((32..=1024).contains(&plan.batch), "{plan:?}");
                    assert!(plan.workers <= cpus.clamp(1, 4), "{plan:?}");
                }
            }
            let plan = |batch, workers| HashPlan { batch, workers };
            // macOS's default limit of 256: one git process at a time, 32 files, as before
            assert_eq!(HashPlan::for_limits(256, 16, 7_104), plan(32, 1));
            // here (20,000 and 2 vCPUs): Muster's 742 files in two halves at once; Django in 833s
            assert_eq!(HashPlan::for_limits(20_000, 2, 742), plan(371, 2));
            assert_eq!(HashPlan::for_limits(20_000, 2, 7_104), plan(833, 2));
        }
    }
}
