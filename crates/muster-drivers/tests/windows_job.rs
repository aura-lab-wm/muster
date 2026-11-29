//! Windows: the agent host puts every child in its Job Object before it runs, and fails closed.
#![cfg(windows)]

use muster_drivers::host::Host;
use std::time::{Duration, Instant};

#[tokio::test]
async fn a_launchers_grandchild_dies_when_the_session_is_killed() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(
        d.path().join("grand.py"),
        "import sys, time\nwhile True:\n    open(sys.argv[1], 'a').write('x')\n    time.sleep(0.05)\n",
    )
    .unwrap();
    let launcher = d.path().join("launch.cmd");
    std::fs::write(
        &launcher,
        "@echo off\r\nstart /B python grand.py hb.txt\r\nping -n 60 127.0.0.1 >NUL\r\n",
    )
    .unwrap();
    let hb = d.path().join("hb.txt");
    let mut h = Host::spawn(&[launcher.to_string_lossy().into_owned()], d.path(), &[]).unwrap();
    let t = Instant::now();
    while std::fs::metadata(&hb).map(|m| m.len()).unwrap_or(0) < 3 {
        assert!(
            t.elapsed() < Duration::from_secs(20),
            "the grandchild never started"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    h.kill_group();
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let n1 = std::fs::metadata(&hb).unwrap().len();
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert_eq!(
        n1,
        std::fs::metadata(&hb).unwrap().len(),
        "the grandchild survived the kill"
    );
    h.mark_reaped();
}

#[tokio::test]
async fn a_failed_job_assignment_is_an_error_and_leaves_no_process() {
    let d = tempfile::tempdir().unwrap();
    muster_core::proc::force_assign_failure(true);
    let r = Host::spawn(
        &[
            "cmd".into(),
            "/C".into(),
            "ping -n 30 127.0.0.1 >NUL".into(),
        ],
        d.path(),
        &[],
    );
    muster_core::proc::force_assign_failure(false);
    assert!(r.is_err());
    let pid = muster_core::proc::last_failed_pid();
    assert_ne!(pid, 0);
    assert!(!muster_core::proc::pid_exists(pid));
}
