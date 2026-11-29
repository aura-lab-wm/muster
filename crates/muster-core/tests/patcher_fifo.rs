//! agent-patcher's path (`MUSTER_AGENT_PATCHER`, set once for this test process) names a FIFO
//! nobody writes to. Reading the inventory must not wait on it: agent-patcher's status comes back
//! as an error at once, whatever the saved inventory allows.

#![cfg(unix)]

use muster_core::invcache::{self, Reuse};
use muster_core::registry::Registry;
use std::path::Path;
use std::time::Duration;

fn mkfifo(p: &Path) {
    let ok = std::process::Command::new("mkfifo")
        .arg(p)
        .status()
        .unwrap();
    assert!(ok.success());
}

#[test]
fn a_fifo_for_agent_patcher_does_not_hang_the_inventory_read() {
    let dir = tempfile::tempdir().unwrap();
    let fifo = dir.path().join("agent-patcher");
    mkfifo(&fifo);
    std::env::set_var("MUSTER_AGENT_PATCHER", &fifo);
    let home = tempfile::tempdir().unwrap();
    for reuse in [Reuse::Provisional, Reuse::Exact, Reuse::Nothing] {
        let h = home.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let o = invcache::read(&Registry::from_manifests(Vec::new()), Some(&h), reuse);
            let _ = tx.send(o.inventory.patch.error);
        });
        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(error) => assert!(error.is_some(), "{reuse:?}: no error for a FIFO"),
            Err(_) => {
                // let the stuck reader go (writers open the FIFO while it is there), then fail
                let p = fifo.clone();
                std::thread::spawn(move || {
                    while std::fs::OpenOptions::new().write(true).open(&p).is_ok() {}
                });
                panic!("{reuse:?}: the inventory read waited on the FIFO");
            }
        }
    }
}
