//! A prompt waits only for the part of its snapshot that must come first (the work tree read
//! before the agent can change it), never for git work that can follow. A `git` on PATH that is
//! slow for one subcommand shows which git work a prompt waits for. Own test binary: PATH is
//! process-wide, and the tests here take turns.
#![cfg(unix)]

use muster_core::event::{Body, Event};
use muster_core::registry::Registry;
use muster_core::routes::Gateway;
use muster_core::snapshot;
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

static PATH_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// How long the slow git subcommand takes.
const SLOW_S: u64 = 3;

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn real_git() -> PathBuf {
    let o = std::process::Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    PathBuf::from(String::from_utf8_lossy(&o.stdout).trim())
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new(real_git())
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{args:?}");
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// PATH with a `git` first that sleeps when any argument is `slow`, then runs the real git.
struct SlowGit {
    _dir: tempfile::TempDir,
    old_path: String,
}

impl SlowGit {
    fn install(slow: &str) -> SlowGit {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let shim = dir.path().join("git");
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = \"{slow}\" ] && sleep {SLOW_S}; done\nexec \"{}\" \"$@\"\n",
                real_git().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let old_path = std::env::var("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{old_path}", dir.path().display()));
        SlowGit {
            _dir: dir,
            old_path,
        }
    }
}

impl Drop for SlowGit {
    fn drop(&mut self) {
        std::env::set_var("PATH", &self.old_path);
    }
}

fn planned(mode: &str, cwd: &Path) -> muster_drivers::launch::Planned {
    let reg = Registry::builtin().unwrap();
    let o = PlanOpts {
        agent: "grok".into(),
        cwd: cwd.to_path_buf(),
        catalogue: Some(vec![]),
        argv_override: Some(vec!["python3".into(), fixture("agent_acp.py"), mode.into()]),
        ..PlanOpts::default()
    };
    plan(&reg, &o, Gateway::default).unwrap()
}

/// From `prompt` to the agent's first chunk, then the rest of the turn.
async fn prompt_to_first_chunk(s: &mut Session, rx: &mut mpsc::Receiver<Event>) -> Duration {
    let t = Instant::now();
    s.prompt("go").await.unwrap();
    let mut first = None;
    loop {
        let e = tokio::time::timeout(Duration::from_secs(30), rx.recv())
            .await
            .expect("timeout")
            .expect("closed");
        if first.is_none() && matches!(e.body, Body::Chunk { .. }) {
            first = Some(t.elapsed());
        }
        if matches!(e.body, Body::TurnEnd { .. }) {
            return first.expect("a chunk before the turn end");
        }
    }
}

/// The snapshot's commit and ref are written after the prompt has gone out; the snapshot still
/// holds the work tree as the turn found it (the agent edits a.txt the moment it has the prompt),
/// and the turn-end snapshot follows it.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_reaches_the_agent_before_its_snapshot_is_recorded() {
    let _g = PATH_LOCK.lock().await;
    let repo = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(repo.path().join("a.txt"), "one\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "init"]);
    let _slow = SlowGit::install("commit-tree");

    let p = planned("edit", repo.path());
    let sid = p.spec.session.clone();
    let (tx, mut rx) = mpsc::channel(1024);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: true,
        },
        tx,
    )
    .await
    .unwrap();
    let waited = prompt_to_first_chunk(&mut s, &mut rx).await;
    assert!(
        waited < Duration::from_secs(SLOW_S) - Duration::from_millis(500),
        "the prompt waited {waited:?} for the snapshot's commit"
    );
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    s.close().await.unwrap();
    let _ = drain.await;

    let refs = snapshot::list(repo.path(), Some(&sid)).unwrap();
    assert_eq!(
        refs.iter().map(|r| r.label.as_str()).collect::<Vec<_>>(),
        ["1", "1-end"]
    );
    assert_eq!(
        git(repo.path(), &["show", &format!("{}:a.txt", refs[0].tree)]),
        "one"
    );
    assert_eq!(
        git(repo.path(), &["show", &format!("{}:a.txt", refs[1].tree)]),
        "agent edit"
    );
}

/// Whether the folder is a git work tree is asked when the session starts, not when a prompt is
/// sent: in a folder that is not one, a prompt runs no git at all before the agent has it.
#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_outside_a_work_tree_does_not_wait_for_git() {
    let _g = PATH_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let _slow = SlowGit::install("--is-inside-work-tree");

    let p = planned("turn", dir.path());
    let (tx, mut rx) = mpsc::channel(1024);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: true,
        },
        tx,
    )
    .await
    .unwrap();
    // he types: the check asked at the start has finished meanwhile
    tokio::time::sleep(Duration::from_secs(SLOW_S) + Duration::from_millis(500)).await;
    let waited = prompt_to_first_chunk(&mut s, &mut rx).await;
    assert!(
        waited < Duration::from_secs(SLOW_S) - Duration::from_millis(500),
        "the prompt waited {waited:?} for git"
    );
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    s.close().await.unwrap();
    let _ = drain.await;
}

/// A running agent and an undo in a second caller use the same worktree lease, even when
/// the session does not record turn snapshots. Its turns are still in the work tree's turn log,
/// so the other session's undo, which would revert them, names them and asks.
#[tokio::test(flavor = "multi_thread")]
async fn a_running_turn_blocks_undo_until_its_end() {
    let _g = PATH_LOCK.lock().await;
    let repo = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    snapshot::snapshot(repo.path(), "older", "1").unwrap();
    let p = planned("holdend", repo.path());
    let (tx, mut rx) = mpsc::channel(1024);
    let mut session = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .unwrap();
    session.prompt("start").await.unwrap();
    assert_eq!(session.prompt("next").await.unwrap(), None);
    let why = snapshot::undo(repo.path(), "older", "1", false)
        .unwrap_err()
        .to_string();
    assert!(why.contains("a turn or undo is running"), "{why}");
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(event) = rx.recv().await {
            if event.is_turn_end() {
                return;
            }
        }
        panic!("event stream closed before turn end");
    })
    .await
    .unwrap();
    let why = snapshot::undo(repo.path(), "older", "1", false)
        .unwrap_err()
        .to_string();
    assert!(
        why.contains("a turn or undo is running"),
        "queued handoff: {why}"
    );
    tokio::time::timeout(Duration::from_secs(15), async {
        while let Some(event) = rx.recv().await {
            if event.is_turn_end() {
                return;
            }
        }
        panic!("event stream closed before queued turn end");
    })
    .await
    .unwrap();
    let why = snapshot::undo(repo.path(), "older", "1", false)
        .unwrap_err()
        .to_string();
    assert!(
        why.contains("grok session") && why.contains("turns 1, 2"),
        "{why}"
    );
    snapshot::undo(repo.path(), "older", "1", true).unwrap();
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    session.close().await.unwrap();
    drain.await.unwrap();
}
