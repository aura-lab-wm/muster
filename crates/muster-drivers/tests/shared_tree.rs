//! Two sessions working in one git work tree. Undo puts the whole tree back, so undoing a turn of
//! one session reverts what the other changed while (or after) that turn ran: the undo names the
//! other session's turns and refuses until they are confirmed. Turns that ended before the chosen
//! one began are kept without a question.

use muster_core::event::{Body, Event};
use muster_core::registry::Registry;
use muster_core::routes::Gateway;
use muster_core::{snapshot, turnlog};
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts};
use muster_drivers::Command;
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc;

fn fixture(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn git(dir: &Path, args: &[&str]) {
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{args:?}");
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    git(d.path(), &["config", "core.autocrlf", "false"]);
    std::fs::write(d.path().join("a.txt"), "one\n").unwrap();
    git(d.path(), &["add", "-A"]);
    git(d.path(), &["commit", "-q", "-m", "init"]);
    d
}

fn read(d: &Path, p: &str) -> Option<String> {
    std::fs::read_to_string(d.join(p)).ok()
}

/// A session of the fake ACP agent in `mode`, in `cwd`, recording snapshots.
async fn open(mode: &str, cwd: &Path, home: &Path) -> (Session, mpsc::Receiver<Event>, String) {
    let reg = Registry::builtin().unwrap();
    let py = if cfg!(windows) { "python" } else { "python3" };
    let o = PlanOpts {
        agent: "grok".into(),
        cwd: cwd.to_path_buf(),
        catalogue: Some(vec![]),
        argv_override: Some(vec![py.into(), fixture("agent_acp.py"), mode.into()]),
        ..PlanOpts::default()
    };
    let p = plan(&reg, &o, Gateway::default).unwrap();
    let id = p.spec.session.clone();
    let (tx, rx) = mpsc::channel(1024);
    let s = Session::open(
        p,
        SessionOpts {
            home: home.to_path_buf(),
            snapshots: true,
        },
        tx,
    )
    .await
    .unwrap();
    (s, rx, id)
}

async fn until(rx: &mut mpsc::Receiver<Event>, what: impl Fn(&Body) -> bool) {
    tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(e) = rx.recv().await {
            if what(&e.body) {
                return;
            }
        }
        panic!("the event stream closed first");
    })
    .await
    .expect("timed out");
}

/// `snapshot::undo_confirmed`, once the turns' leases are let go (a child a test process forks,
/// before its exec, can hold a copy of the worktree lock for a moment).
fn undo(
    p: &Path,
    s: &str,
    label: &str,
    confirm: &[String],
) -> anyhow::Result<snapshot::UndoReport> {
    for _ in 0..300 {
        match snapshot::undo_confirmed(p, s, label, false, confirm) {
            Err(e) if e.to_string().contains("a turn or undo is running") => {
                std::thread::sleep(Duration::from_millis(10))
            }
            r => return r,
        }
    }
    snapshot::undo_confirmed(p, s, label, false, confirm)
}

async fn close(s: Session, mut rx: mpsc::Receiver<Event>) {
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    s.close().await.unwrap();
    drain.await.unwrap();
}

/// The paper's scenario: a second agent edits the tree while the first one's turn runs.
#[tokio::test(flavor = "multi_thread")]
async fn overlapping_turns_an_undo_names_the_other_session_and_waits_for_a_confirmation() {
    let repo = repo();
    let home = tempfile::tempdir().unwrap();
    let p = repo.path();
    let (mut a, mut arx, aid) = open("hang", p, home.path()).await;
    let (mut b, mut brx, bid) = open("edit", p, home.path()).await;
    a.prompt("think").await.unwrap();
    until(&mut arx, |b| matches!(b, Body::Chunk { .. })).await;
    // while a's turn runs, b edits the tree
    b.prompt("edit").await.unwrap();
    until(&mut brx, |b| matches!(b, Body::TurnEnd { .. })).await;
    assert_eq!(read(p, "a.txt").as_deref(), Some("agent edit\n"));
    a.send(Command::Cancel).await.unwrap();
    until(&mut arx, |b| matches!(b, Body::TurnEnd { .. })).await;

    let why = undo(p, &aid, "1", &[]).unwrap_err().to_string();
    assert!(
        why.contains(&format!(
            "grok session {} (turn 1, during this turn)",
            &bid[..8]
        )),
        "{why}"
    );
    assert_eq!(
        read(p, "a.txt").as_deref(),
        Some("agent edit\n"),
        "nothing was undone"
    );
    assert_eq!(read(p, "new.txt").as_deref(), Some("created\n"));
    // b's own undo would revert the end of a's turn too: it asks as well
    let why = undo(p, &bid, "1", &[]).unwrap_err().to_string();
    assert!(why.contains(&format!("session {}", &aid[..8])), "{why}");

    // what the Changes panel offers to confirm; with it, both turns are undone
    let shared = turnlog::shared_for(p, &aid, &["1".into()]).unwrap();
    let keys = shared[0].1[0].keys();
    assert_eq!(keys, [format!("{bid}/1")]);
    let r = undo(p, &aid, "1", &keys).unwrap();
    assert_eq!(read(p, "a.txt").as_deref(), Some("one\n"));
    assert_eq!(read(p, "new.txt"), None);
    // and the undo can be undone
    undo(p, &aid, &r.pre_undo_label, &[]).unwrap();
    assert_eq!(read(p, "new.txt").as_deref(), Some("created\n"));
    close(a, arx).await;
    close(b, brx).await;
}

/// One session's turn after the other's: the later turn is named by an undo of the earlier one,
/// while the earlier turn is kept, without a question, by an undo of the later one.
#[tokio::test(flavor = "multi_thread")]
async fn sequential_turns_name_only_the_later_session() {
    let repo = repo();
    let home = tempfile::tempdir().unwrap();
    let p = repo.path();
    let (mut a, mut arx, aid) = open("edit", p, home.path()).await;
    let (mut b, mut brx, bid) = open("slowedit", p, home.path()).await;
    a.prompt("edit").await.unwrap();
    until(&mut arx, |b| matches!(b, Body::TurnEnd { .. })).await;
    b.prompt("edit again").await.unwrap();
    until(&mut brx, |b| matches!(b, Body::TurnEnd { .. })).await;
    assert_eq!(read(p, "a.txt").as_deref(), Some("turn 1 final\n"));

    let why = undo(p, &aid, "1", &[]).unwrap_err().to_string();
    assert!(
        why.contains(&format!("grok session {} (turn 1, after it)", &bid[..8])),
        "{why}"
    );
    undo(p, &bid, "1", &[]).unwrap();
    assert_eq!(
        read(p, "a.txt").as_deref(),
        Some("agent edit\n"),
        "a's turn is kept"
    );
    assert_eq!(read(p, "new.txt").as_deref(), Some("created\n"));
    close(a, arx).await;
    close(b, brx).await;
}

/// A session alone in its tree undoes its turn as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_single_session_undoes_without_a_confirmation() {
    let repo = repo();
    let home = tempfile::tempdir().unwrap();
    let p = repo.path();
    let (mut a, mut arx, aid) = open("edit", p, home.path()).await;
    a.prompt("edit").await.unwrap();
    until(&mut arx, |b| matches!(b, Body::TurnEnd { .. })).await;
    assert!(turnlog::shared_for(p, &aid, &["1".into()]).unwrap()[0]
        .1
        .is_empty());
    undo(p, &aid, "1", &[]).unwrap();
    assert_eq!(read(p, "a.txt").as_deref(), Some("one\n"));
    assert_eq!(read(p, "new.txt"), None);
    close(a, arx).await;
}
