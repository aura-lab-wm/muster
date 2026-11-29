//! Which sessions ran turns in one Git work tree, and in what order: an append-only log in the
//! work tree's own Git directory (`muster-turns.jsonl`, created 0600 and opened without following a
//! link), beside the lock that turns and undo already share (see [`snapshot::turn_lease`]).
//!
//! A snapshot holds the whole work tree. When several sessions work in one tree, what one of them
//! changes while another's turn runs lands in that turn's end snapshot, and an undo, which puts the
//! whole tree back, would revert it without a word. With this log an undo can tell which other
//! sessions ran a turn while, or after, the snapshot it restores was taken: it names them and
//! refuses unless the user confirms (see [`guard`]).
//!
//! One JSON object per line, each appended with one write:
//! - `begin`: turn `n` of a session starts. Written under the turn's shared lock, right before its
//!   start snapshot (`<n>`) is read.
//! - `end`: turn `n` ended. Written right before its end snapshot (`<n>-end`) is read.
//! - `release`: the session let go of the shared lock: none of its turns runs. Written while the
//!   lock is still held.
//! - `undo`: an undo restored `target` and saved the tree it replaced as `pre` (`undo-<k>`).
//!   Written under the exclusive lock, so no turn of any session ran at that point.
//!
//! The order of the lines is the order of the events; the clock in a line is only shown. The log
//! is advisory, like the snapshots themselves: anything that can write to the Git directory can
//! rewrite it. A line that does not parse is skipped, and only the last [`MAX_READ`] bytes are
//! read; a snapshot the log does not place counts as taken before every line (so every other
//! session in the log is named).

use crate::snapshot::{self, fsops, SnapRef};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// The log's name in the work tree's Git directory.
pub const LOG: &str = "muster-turns.jsonl";

/// The log's name before the product was renamed. It is still read (its lines come first) and never
/// written.
const LEGACY_LOG: &str = "aura-turns.jsonl";

/// How much of the log is read: its last 8 MiB (about 50,000 turns).
pub const MAX_READ: u64 = 8 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Op {
    Begin,
    End,
    Release,
    Undo,
}

/// One line of the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rec {
    pub op: Op,
    /// The session.
    pub s: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u32>,
    /// The agent (on `begin`), for the names an undo gives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// `undo`: the snapshot it restored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// `undo`: the snapshot of the tree it replaced (`undo-<k>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre: Option<String>,
    /// Milliseconds since the epoch; shown, never compared.
    #[serde(default)]
    pub t: u64,
}

/// A session id, or a snapshot label, as a ref name allows it (see `snapshot::ref_name`).
fn plain(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

impl Rec {
    fn valid(&self) -> bool {
        plain(&self.s, 64)
            && self.agent.as_deref().is_none_or(|a| plain(a, 40))
            && self.target.as_deref().is_none_or(|l| plain(l, 40))
            && self.pre.as_deref().is_none_or(|l| plain(l, 40))
            && match self.op {
                Op::Begin | Op::End => self.turn.is_some(),
                Op::Release => true,
                Op::Undo => self.pre.is_some(),
            }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Append one line to the log in Git directory `dir`.
fn append(dir: &Path, rec: &Rec) -> Result<()> {
    let chain = fsops::open_chain(dir, &[], false)?.context("missing Git directory")?;
    let mut f = chain
        .open_file(LOG, fsops::Open::Append)
        .context("cannot open the work tree's turn log")?;
    crate::fsx::ensure_private_file(&f)?;
    let mut line = serde_json::to_vec(rec)?;
    line.push(b'\n');
    // One write: lines from several processes never interleave (`O_APPEND`).
    f.write_all(&line)
        .context("cannot write the work tree's turn log")?;
    Ok(())
}

/// The log of the work tree `cwd` is in, oldest line first (see the module notes). No log yet is
/// an empty one.
pub fn read(cwd: &Path) -> Result<Vec<Rec>> {
    read_in(&snapshot::git_dir(cwd)?)
}

fn read_in(dir: &Path) -> Result<Vec<Rec>> {
    let Some(chain) = fsops::open_chain(dir, &[], false)? else {
        return Ok(vec![]);
    };
    let mut recs = read_log(&chain, LEGACY_LOG)?;
    recs.extend(read_log(&chain, LOG)?);
    Ok(recs)
}

fn read_log(chain: &fsops::Chain, name: &str) -> Result<Vec<Rec>> {
    let mut f = match chain.open_file(name, fsops::Open::Read) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).context("cannot read the work tree's turn log"),
    };
    let skip = f.metadata()?.len().saturating_sub(MAX_READ);
    f.seek(SeekFrom::Start(skip))?;
    let mut buf = Vec::new();
    f.take(MAX_READ).read_to_end(&mut buf)?;
    let mut text = &buf[..];
    if skip > 0 {
        // the first line was cut
        text = text
            .iter()
            .position(|b| *b == b'\n')
            .map_or(&[][..], |i| &text[i + 1..]);
    }
    Ok(parse(text))
}

/// The lines of a log that parse and name usable sessions and labels.
pub fn parse(text: &[u8]) -> Vec<Rec> {
    text.split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .filter_map(|l| serde_json::from_slice::<Rec>(l).ok())
        .filter(Rec::valid)
        .collect()
}

/// A session's hold on its work tree while its turns run: the worktree lock, shared with the
/// other sessions' turns (see [`snapshot::turn_lease`]), and the log its turns are written to.
/// Dropping it writes `release`, then lets go of the lock.
pub struct Lease {
    _lock: std::fs::File,
    dir: PathBuf,
    /// `None`: an id the log cannot hold (nothing is logged; the lock still is taken).
    session: Option<String>,
    agent: Option<String>,
}

impl Lease {
    /// Take the shared worktree lock of `cwd` for `session`'s turns (refused while an undo runs).
    pub fn acquire(cwd: &Path, session: &str, agent: &str) -> Result<Lease> {
        let dir = snapshot::git_dir(cwd)?;
        let lock = snapshot::lock_in(&dir, false)?;
        Ok(Lease {
            _lock: lock,
            dir,
            session: plain(session, 64).then(|| session.to_string()),
            agent: plain(agent, 40).then(|| agent.to_string()),
        })
    }

    fn log(&self, op: Op, turn: Option<u32>) -> Result<()> {
        let Some(s) = &self.session else {
            bail!("the session id is not usable in the turn log");
        };
        append(
            &self.dir,
            &Rec {
                op,
                s: s.clone(),
                turn,
                agent: (op == Op::Begin).then(|| self.agent.clone()).flatten(),
                target: None,
                pre: None,
                t: now_ms(),
            },
        )
    }

    /// Turn `turn` begins (before its start snapshot is read).
    pub fn begin(&self, turn: u32) -> Result<()> {
        self.log(Op::Begin, Some(turn))
    }

    /// Turn `turn` ended (before its end snapshot is read).
    pub fn end(&self, turn: u32) -> Result<()> {
        self.log(Op::End, Some(turn))
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // The lock is still held here: it goes with the fields, after this line.
        let _ = self.log(Op::Release, None);
    }
}

/// An undo of `session` restored `target` and saved the tree it replaced as `pre`: written under
/// the undo's exclusive lock, once `pre` exists.
pub(crate) fn undone(cwd: &Path, session: &str, target: &str, pre: &str) -> Result<()> {
    append(
        &snapshot::git_dir(cwd)?,
        &Rec {
            op: Op::Undo,
            s: session.to_string(),
            turn: None,
            agent: None,
            target: Some(target.to_string()),
            pre: Some(pre.to_string()),
            t: now_ms(),
        },
    )
}

/// Another session's work in the tree from the moment a snapshot was taken: what an undo to that
/// snapshot reverts besides the undone session's own turns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Shared {
    pub session: String,
    pub agent: Option<String>,
    /// Its turns that were running when the snapshot was taken, or ran after it.
    pub turns: Vec<u32>,
    /// Its undos after the snapshot (the `undo-<k>` each saved).
    pub undos: Vec<String>,
    /// One of those turns ran while the chosen turn ran (not only after it).
    pub during: bool,
    /// One of those turns has no recorded end (its process stopped without one).
    pub unknown_end: bool,
}

impl Shared {
    /// What confirming the undo names: `<session>/<turn>` and `<session>/undo-<k>`.
    pub fn keys(&self) -> Vec<String> {
        self.turns
            .iter()
            .map(|n| format!("{}/{n}", self.session))
            .chain(self.undos.iter().map(|u| format!("{}/{u}", self.session)))
            .collect()
    }

    /// `codex session 7f3a2b1c (turn 2, during this turn)`.
    pub fn describe(&self) -> String {
        let id: String = self.session.chars().take(8).collect();
        let who = match &self.agent {
            Some(a) => format!("{a} session {id}"),
            None => format!("session {id}"),
        };
        let mut what = Vec::new();
        if !self.turns.is_empty() {
            let n: Vec<String> = self.turns.iter().map(u32::to_string).collect();
            let s = if n.len() == 1 { "" } else { "s" };
            what.push(format!("turn{s} {}", n.join(", ")));
        }
        if !self.undos.is_empty() {
            let s = if self.undos.len() == 1 { "" } else { "s" };
            what.push(format!("{} undo{s}", self.undos.len()));
        }
        let when = if self.during {
            "during this turn"
        } else {
            "after it"
        };
        let end = if self.unknown_end {
            "; a turn's end was not recorded"
        } else {
            ""
        };
        format!("{who} ({}, {when}{end})", what.join(" and "))
    }
}

/// The line that took snapshot `label` of `session` (its last one).
fn marker(recs: &[Rec], session: &str, label: &str) -> Option<usize> {
    recs.iter().rposition(|r| {
        r.s == session
            && match r.op {
                Op::Begin => r.turn.is_some_and(|n| label == n.to_string()),
                Op::End => r.turn.is_some_and(|n| label == format!("{n}-end")),
                Op::Undo => r.pre.as_deref() == Some(label),
                Op::Release => false,
            }
    })
}

/// One turn as the log has it: the line it began on and the line that closed it (its end, its
/// session's release, or an undo, under which no turn runs). `None`: not in the log.
struct Span<'a> {
    session: &'a str,
    turn: u32,
    begin: Option<usize>,
    close: Option<usize>,
}

fn spans(recs: &[Rec]) -> Vec<Span<'_>> {
    let mut out: Vec<Span> = Vec::new();
    // the turns begun and not closed yet, as indices into `out`
    let mut open: Vec<usize> = Vec::new();
    for (i, r) in recs.iter().enumerate() {
        match r.op {
            Op::Begin => {
                out.push(Span {
                    session: &r.s,
                    turn: r.turn.unwrap_or_default(),
                    begin: Some(i),
                    close: None,
                });
                open.push(out.len() - 1);
            }
            Op::End => {
                let turn = r.turn.unwrap_or_default();
                match open
                    .iter()
                    .position(|&k| out[k].session == r.s && out[k].turn == turn)
                {
                    Some(j) => out[open.remove(j)].close = Some(i),
                    // its beginning is older than the part of the log that was read
                    None => out.push(Span {
                        session: &r.s,
                        turn,
                        begin: None,
                        close: Some(i),
                    }),
                }
            }
            Op::Release => open.retain(|&k| {
                let mine = out[k].session == r.s;
                if mine {
                    out[k].close = Some(i);
                }
                !mine
            }),
            Op::Undo => {
                for k in open.drain(..) {
                    out[k].close = Some(i);
                }
            }
        }
    }
    out
}

/// The other sessions' work an undo of `session` to its snapshot `label` would revert, from the
/// log `recs`, first named first. `refs` are the repository's snapshots: a turn whose start and end
/// snapshots hold the same tree left the tree as it found it and is not counted.
pub fn shared_since(recs: &[Rec], refs: &[SnapRef], session: &str, label: &str) -> Vec<Shared> {
    let at = marker(recs, session, label);
    // `None`: the log does not place the snapshot, so all of it counts as later
    let after = |i: Option<usize>| match (at, i) {
        (None, _) | (_, None) => true,
        (Some(p), Some(i)) => i > p,
    };
    // the chosen turn's own span, from its start snapshot to its end (or whatever closed it)
    let window = match (at, label.parse::<u32>()) {
        (Some(p), Ok(_)) => spans(recs)
            .into_iter()
            .find(|s| s.begin == Some(p))
            .map(|s| s.close.unwrap_or(usize::MAX)),
        _ => None,
    };
    let tree = |s: &str, l: &str| {
        refs.iter()
            .find(|r| r.session == s && r.label == l)
            .map(|r| r.tree.as_str())
    };
    let mut out: Vec<Shared> = Vec::new();
    let entry = |out: &mut Vec<Shared>, s: &str| -> usize {
        match out.iter().position(|x| x.session == s) {
            Some(i) => i,
            None => {
                out.push(Shared {
                    session: s.to_string(),
                    agent: recs
                        .iter()
                        .find(|r| r.s == s && r.agent.is_some())
                        .and_then(|r| r.agent.clone()),
                    turns: vec![],
                    undos: vec![],
                    during: false,
                    unknown_end: false,
                });
                out.len() - 1
            }
        }
    };
    for sp in spans(recs) {
        if sp.session == session || !after(sp.close) {
            continue;
        }
        let start = tree(sp.session, &sp.turn.to_string());
        if start.is_some() && start == tree(sp.session, &format!("{}-end", sp.turn)) {
            continue;
        }
        let i = entry(&mut out, sp.session);
        let x = &mut out[i];
        if !x.turns.contains(&sp.turn) {
            x.turns.push(sp.turn);
        }
        // an end whose beginning was not read: during only when it closed inside the window
        x.during |=
            window.is_some_and(|w| sp.begin.map_or(sp.close.is_some_and(|c| c < w), |b| b < w));
        x.unknown_end |= sp.close.is_none();
    }
    for (i, r) in recs.iter().enumerate() {
        if r.op == Op::Undo && r.s != session && after(Some(i)) {
            let k = entry(&mut out, &r.s);
            out[k].undos.extend(r.pre.clone());
        }
    }
    for x in &mut out {
        x.turns.sort_unstable();
        x.turns.dedup();
    }
    out
}

/// Why an undo to `label` is refused: who else changed the tree since.
pub fn refusal(shared: &[Shared], label: &str) -> String {
    let who: Vec<String> = shared.iter().map(Shared::describe).collect();
    let (when, back) = if let Some(n) = label.strip_suffix("-end") {
        (
            format!("after turn {n} ended"),
            format!("to the end of turn {n}"),
        )
    } else if label.starts_with("undo-") {
        (format!("after {label} was saved"), format!("to {label}"))
    } else {
        (
            format!("during or after turn {label}"),
            format!("to before turn {label}"),
        )
    };
    format!(
        "other sessions changed this work tree {when}, and undo puts the whole tree back {back}, \
         so it would also revert their changes: {}. Undo anyway with --force, or confirm it in \
         the Changes panel (the current tree is saved first, so this undo can be undone too)",
        who.join("; ")
    )
}

/// Under an undo's exclusive lock: the other sessions' work an undo of `session` to `label` would
/// revert. None (or `force`): nothing more counts as seen. All of it confirmed (`confirmed` holds
/// every key, see [`Shared::keys`]): their snapshots, so a tree they left counts as one the undo
/// has seen. Anything else is refused, naming them.
pub(crate) fn guard(
    cwd: &Path,
    session: &str,
    label: &str,
    force: bool,
    confirmed: &[String],
) -> Result<Vec<SnapRef>> {
    if force {
        return Ok(vec![]);
    }
    let recs = read(cwd)
        .context("cannot tell which other sessions changed this work tree; undo with --force")?;
    let refs = snapshot::list(cwd, None)?;
    let shared = shared_since(&recs, &refs, session, label);
    if shared.is_empty() {
        return Ok(vec![]);
    }
    if !shared
        .iter()
        .flat_map(Shared::keys)
        .all(|k| confirmed.contains(&k))
    {
        bail!("{}", refusal(&shared, label));
    }
    let names: BTreeSet<&str> = shared.iter().map(|s| s.session.as_str()).collect();
    Ok(refs
        .into_iter()
        .filter(|r| names.contains(r.session.as_str()))
        .collect())
}

/// For each of `labels` of `session`: the other sessions' work an undo to it would revert (what
/// [`guard`] refuses without a confirmation), from one read of the log.
pub fn shared_for(
    cwd: &Path,
    session: &str,
    labels: &[String],
) -> Result<Vec<(String, Vec<Shared>)>> {
    let recs = read(cwd)?;
    let refs = if recs.iter().any(|r| r.s != session) {
        snapshot::list(cwd, None)?
    } else {
        vec![]
    };
    Ok(labels
        .iter()
        .map(|l| (l.clone(), shared_since(&recs, &refs, session, l)))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    fn sh(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{args:?}");
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        sh(d.path(), &["init", "-q", "-b", "main"]);
        sh(d.path(), &["config", "core.autocrlf", "false"]);
        fs::write(d.path().join("a.txt"), "a0\n").unwrap();
        fs::write(d.path().join("b.txt"), "b0\n").unwrap();
        sh(d.path(), &["add", "-A"]);
        sh(d.path(), &["commit", "-q", "-m", "init"]);
        d
    }

    fn read_file(d: &Path, p: &str) -> String {
        fs::read_to_string(d.join(p)).unwrap()
    }

    /// `snapshot::undo_confirmed`, once the leases just dropped are let go: a child another test
    /// forks (and has not exec'd yet) can hold a copy of the lock for a moment.
    fn undo(
        p: &Path,
        s: &str,
        label: &str,
        force: bool,
        confirmed: &[String],
    ) -> Result<snapshot::UndoReport> {
        for _ in 0..300 {
            match snapshot::undo_confirmed(p, s, label, force, confirmed) {
                Err(e) if e.to_string().contains("a turn or undo is running") => {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
                r => return r,
            }
        }
        snapshot::undo_confirmed(p, s, label, force, confirmed)
    }

    /// A session's turn as a session runs it: the lease, `begin`, the start snapshot, the
    /// agent's edits, `end`, the end snapshot.
    struct Turn<'a> {
        p: &'a Path,
        s: &'a str,
        n: u32,
        lease: Lease,
    }

    impl<'a> Turn<'a> {
        fn begin(p: &'a Path, s: &'a str, agent: &str, n: u32) -> Turn<'a> {
            let lease = Lease::acquire(p, s, agent).unwrap();
            lease.begin(n).unwrap();
            snapshot::snapshot(p, s, &n.to_string()).unwrap();
            Turn { p, s, n, lease }
        }

        fn end(self) {
            self.lease.end(self.n).unwrap();
            snapshot::snapshot(self.p, self.s, &format!("{}-end", self.n)).unwrap();
        }
    }

    #[test]
    fn a_single_session_undoes_its_turn_without_a_question() {
        let d = repo();
        let p = d.path();
        let t = Turn::begin(p, "s1", "claude", 1);
        fs::write(p.join("a.txt"), "claude\n").unwrap();
        t.end();
        let t = Turn::begin(p, "s1", "claude", 2);
        fs::write(p.join("b.txt"), "claude\n").unwrap();
        t.end();
        let r = undo(p, "s1", "2", false, &[]).unwrap();
        assert_eq!(
            (read_file(p, "a.txt"), read_file(p, "b.txt")),
            ("claude\n".into(), "b0\n".into())
        );
        assert_eq!(r.pre_undo_label, "undo-1");
        // the undo itself is logged, and redoing it is not a question either
        undo(p, "s1", "undo-1", false, &[]).unwrap();
        assert_eq!(read_file(p, "b.txt"), "claude\n");
        let ops: Vec<Op> = read(p).unwrap().iter().map(|r| r.op).collect();
        assert_eq!(
            ops,
            [
                Op::Begin,
                Op::End,
                Op::Release,
                Op::Begin,
                Op::End,
                Op::Release,
                Op::Undo,
                Op::Undo
            ]
        );
    }

    /// Codex edits a file while a Claude Code turn runs: the edit is in Claude's end snapshot, so
    /// undoing Claude's turn would revert it. The undo names Codex's turn and touches nothing; a
    /// confirmation that names it reverts both; the pre-undo snapshot brings both back.
    #[test]
    fn overlapping_turns_of_two_sessions_are_named_and_refused_until_confirmed() {
        let d = repo();
        let p = d.path();
        let claude = Turn::begin(p, "claude-1", "claude", 1);
        let codex = Turn::begin(p, "codex-1", "codex", 1);
        fs::write(p.join("b.txt"), "codex\n").unwrap();
        fs::write(p.join("a.txt"), "claude\n").unwrap();
        claude.end();
        codex.end();

        let e = undo(p, "claude-1", "1", false, &[])
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("codex session codex-1 (turn 1, during this turn)"),
            "{e}"
        );
        assert!(e.contains("--force"), "{e}");
        assert_eq!(read_file(p, "a.txt"), "claude\n");
        assert_eq!(read_file(p, "b.txt"), "codex\n", "nothing was touched");

        let shared = shared_for(p, "claude-1", &["1".into()]).unwrap();
        let keys = shared[0].1[0].keys();
        assert_eq!(keys, ["codex-1/1"]);
        // a confirmation that misses a turn is refused too
        assert!(undo(p, "claude-1", "1", false, &["codex-1/2".into()]).is_err());
        undo(p, "claude-1", "1", false, &keys).unwrap();
        assert_eq!(read_file(p, "a.txt"), "a0\n");
        assert_eq!(read_file(p, "b.txt"), "b0\n");
        // the undo of the undo stays: both edits come back
        undo(p, "claude-1", "undo-1", false, &[]).unwrap();
        assert_eq!(read_file(p, "a.txt"), "claude\n");
        assert_eq!(read_file(p, "b.txt"), "codex\n");
    }

    /// Codex's turn ran after Claude's ended: undoing Claude's turn (or going back to its end)
    /// would still revert it.
    #[test]
    fn a_later_turn_of_another_session_is_named_too() {
        let d = repo();
        let p = d.path();
        let claude = Turn::begin(p, "claude-1", "claude", 1);
        fs::write(p.join("a.txt"), "claude\n").unwrap();
        claude.end();
        let codex = Turn::begin(p, "codex-1", "codex", 1);
        fs::write(p.join("b.txt"), "codex\n").unwrap();
        codex.end();

        for label in ["1", "1-end"] {
            let e = undo(p, "claude-1", label, false, &[])
                .unwrap_err()
                .to_string();
            assert!(
                e.contains("codex session codex-1 (turn 1, after it)"),
                "{label}: {e}"
            );
        }
        assert_eq!(read_file(p, "b.txt"), "codex\n");
        // --force undoes anyway, and saves the tree it replaced first
        let r = undo(p, "claude-1", "1", true, &[]).unwrap();
        assert_eq!(
            (read_file(p, "a.txt"), read_file(p, "b.txt")),
            ("a0\n".into(), "b0\n".into())
        );
        undo(p, "claude-1", &r.pre_undo_label, true, &[]).unwrap();
        assert_eq!(read_file(p, "b.txt"), "codex\n");
    }

    /// Codex's turn ended before Claude's began: its edit is in Claude's start snapshot, and the
    /// undo keeps it without asking.
    #[test]
    fn an_earlier_turn_of_another_session_is_not_counted() {
        let d = repo();
        let p = d.path();
        let codex = Turn::begin(p, "codex-1", "codex", 1);
        fs::write(p.join("b.txt"), "codex\n").unwrap();
        codex.end();
        let claude = Turn::begin(p, "claude-1", "claude", 1);
        fs::write(p.join("a.txt"), "claude\n").unwrap();
        claude.end();
        undo(p, "claude-1", "1", false, &[]).unwrap();
        assert_eq!(
            (read_file(p, "a.txt"), read_file(p, "b.txt")),
            ("a0\n".into(), "codex\n".into())
        );
        // ... but Codex undoing its own turn now would revert Claude's undo: it is named
        let e = undo(p, "codex-1", "1", false, &[]).unwrap_err().to_string();
        assert!(
            e.contains("claude session claude-1 (turn 1 and 1 undo, after it)"),
            "{e}"
        );
    }

    /// A turn of another session that changed nothing (its start and end snapshots hold the same
    /// tree) is not a reason to ask.
    #[test]
    fn a_read_only_turn_of_another_session_is_not_counted() {
        let d = repo();
        let p = d.path();
        let claude = Turn::begin(p, "claude-1", "claude", 1);
        fs::write(p.join("a.txt"), "claude\n").unwrap();
        claude.end();
        Turn::begin(p, "codex-1", "codex", 1).end();
        undo(p, "claude-1", "1", false, &[]).unwrap();
        assert_eq!(read_file(p, "a.txt"), "a0\n");
    }

    /// A turn whose end was never logged (its process stopped) counts as running until something
    /// proves it is not: an undo, which no turn can run beside.
    #[test]
    fn a_turn_without_a_recorded_end_counts_until_an_undo_fences_it() {
        let d = repo();
        let p = d.path();
        // codex's process died in its turn 1: the log has the turn's beginning and nothing else
        // (its lock went with the process)
        let begun = Rec {
            op: Op::Begin,
            s: "codex-1".into(),
            turn: Some(1),
            agent: Some("codex".into()),
            target: None,
            pre: None,
            t: 0,
        };
        append(&snapshot::git_dir(p).unwrap(), &begun).unwrap();
        snapshot::snapshot(p, "codex-1", "1").unwrap();
        let claude = Turn::begin(p, "claude-1", "claude", 1);
        fs::write(p.join("a.txt"), "claude\n").unwrap();
        claude.end();
        let e = undo(p, "claude-1", "1", false, &[])
            .unwrap_err()
            .to_string();
        assert!(e.contains("a turn's end was not recorded"), "{e}");
        undo(p, "claude-1", "1", true, &[]).unwrap();
        // the undo above is a fence: a later turn is not asked about codex's lost one
        let claude = Turn::begin(p, "claude-1", "claude", 2);
        fs::write(p.join("a.txt"), "claude again\n").unwrap();
        claude.end();
        undo(p, "claude-1", "2", false, &[]).unwrap();
        assert_eq!(read_file(p, "a.txt"), "a0\n");
    }

    #[test]
    fn spans_and_markers_follow_the_order_of_the_lines() {
        let r = |op: Op, s: &str, turn: Option<u32>, pre: Option<&str>| Rec {
            op,
            s: s.into(),
            turn,
            agent: None,
            target: None,
            pre: pre.map(str::to_string),
            t: 0,
        };
        let log = vec![
            r(Op::Begin, "x", Some(1), None),       // 0
            r(Op::Begin, "s", Some(1), None),       // 1: s/1
            r(Op::End, "x", Some(1), None),         // 2
            r(Op::Release, "x", None, None),        // 3
            r(Op::End, "s", Some(1), None),         // 4: s/1-end
            r(Op::Begin, "y", Some(4), None),       // 5
            r(Op::Release, "y", None, None),        // 6: closes y/4 without an end
            r(Op::Undo, "s", None, Some("undo-1")), // 7: s/undo-1
            r(Op::End, "z", Some(9), None),         // 8: an end whose begin was not read
        ];
        let names = |v: Vec<Shared>| -> Vec<(String, Vec<u32>, bool)> {
            v.into_iter()
                .map(|x| (x.session, x.turns, x.during))
                .collect()
        };
        assert_eq!(
            names(shared_since(&log, &[], "s", "1")),
            [
                ("x".into(), vec![1], true),
                ("y".into(), vec![4], false),
                ("z".into(), vec![9], false),
            ]
        );
        assert_eq!(
            names(shared_since(&log, &[], "s", "1-end")),
            [("y".into(), vec![4], false), ("z".into(), vec![9], false)]
        );
        assert_eq!(
            names(shared_since(&log, &[], "s", "undo-1")),
            [("z".into(), vec![9], false)]
        );
        // a snapshot the log does not place: everyone else in it counts
        assert_eq!(shared_since(&log, &[], "s", "7").len(), 3);
        // s's own turns never count against it
        assert!(shared_since(&log, &[], "x", "1")
            .iter()
            .all(|x| x.session != "x"));
    }

    #[test]
    fn the_log_is_private_and_skips_what_it_cannot_use() {
        let d = repo();
        let p = d.path();
        drop(Lease::acquire(p, "s1", "claude").unwrap());
        let path = snapshot::git_dir(p).unwrap().join(LOG);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(f, "not json").unwrap();
        writeln!(f, r#"{{"op":"begin","s":"../evil","turn":1}}"#).unwrap();
        writeln!(f, r#"{{"op":"begin","s":"ok","turn":2,"agent":"a b"}}"#).unwrap();
        writeln!(f, r#"{{"op":"undo","s":"ok"}}"#).unwrap();
        writeln!(f, r#"{{"op":"end","s":"ok","turn":2,"extra":true}}"#).unwrap();
        let ops: Vec<(Op, String)> = read(p).unwrap().into_iter().map(|r| (r.op, r.s)).collect();
        assert_eq!(ops, [(Op::Release, "s1".into()), (Op::End, "ok".into())]);
        // an id the log cannot hold still takes the lock, and says it logged nothing
        let odd = Lease::acquire(p, "../evil", "claude").unwrap();
        assert!(odd.begin(1).is_err());
        assert!(
            snapshot::undo(p, "s1", "1", true).is_err(),
            "the lock is held"
        );
        drop(odd);
        assert_eq!(read(p).unwrap().len(), 2);
    }

    #[test]
    fn a_log_written_under_the_old_name_is_read_before_the_new_one() {
        let d = repo();
        let p = d.path();
        let dir = snapshot::git_dir(p).unwrap();
        fs::write(
            dir.join("aura-turns.jsonl"),
            "{\"op\":\"end\",\"s\":\"old\",\"turn\":1}\n",
        )
        .unwrap();
        drop(Lease::acquire(p, "new", "claude").unwrap());
        let ops: Vec<(Op, String)> = read(p).unwrap().into_iter().map(|r| (r.op, r.s)).collect();
        assert_eq!(ops, [(Op::End, "old".into()), (Op::Release, "new".into())]);
        // Only the new name is ever written.
        assert!(dir.join(LOG).exists());
        assert_eq!(
            fs::read_to_string(dir.join("aura-turns.jsonl"))
                .unwrap()
                .lines()
                .count(),
            1
        );
    }

    #[test]
    fn a_lease_blocks_an_undo_until_it_is_dropped() {
        let d = repo();
        let p = d.path();
        snapshot::snapshot(p, "s1", "1").unwrap();
        let lease = Lease::acquire(p, "s2", "codex").unwrap();
        let e = snapshot::undo(p, "s1", "1", true).unwrap_err().to_string();
        assert!(e.contains("a turn or undo is running"), "{e}");
        drop(lease);
        undo(p, "s1", "1", true, &[]).unwrap();
    }
}
