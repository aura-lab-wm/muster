//! A switch confirmation that arrives after the caller stopped waiting, but before its
//! abandonment is processed, still ends the session: nothing records the model the agent now runs.
//! (Its own binary: it sets the process-wide switch timing hooks.)

use muster_core::catalogue::Offered;
use muster_core::event::*;
use muster_core::registry::Registry;
use muster_drivers::launch::{plan, PlanOpts};
use muster_drivers::session::{Session, SessionOpts, SwitchTo};
use std::path::Path;
use std::time::Duration;
use tokio::sync::mpsc;

#[tokio::test]
async fn a_confirmation_processed_before_the_abandonment_still_ends_the_session() {
    // the caller waits 0.8 s; the agent (`setlate`) applies the switch and confirms at 3 s; the
    // caller's abandonment is held to 0.8 + 4.5 s, so the late confirmation is processed first
    std::env::set_var("MUSTER_SWITCH_WAIT_MS", "800");
    std::env::set_var("MUSTER_SWITCH_ABANDON_DELAY_MS", "4500");
    let d = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let py = if cfg!(windows) { "python" } else { "python3" };
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/agent_acp.py");
    let reg = Registry::builtin().unwrap();
    let offered = |i: &str| Offered {
        id: i.into(),
        name: i.into(),
        current: false,
        endpoint: None,
    };
    let o = PlanOpts {
        agent: "agy".into(),
        route: Some("fake-model-1".into()),
        cwd: d.path().to_path_buf(),
        catalogue: Some(vec![offered("fake-model-1"), offered("fake-model-2")]),
        argv_override: Some(vec![
            py.into(),
            fixture.to_string_lossy().into_owned(),
            "setlate".into(),
            d.path().join("log").to_string_lossy().into_owned(),
        ]),
        ..PlanOpts::default()
    };
    let p = plan(&reg, &o, muster_core::routes::Gateway::default).unwrap();
    let (tx, mut rx) = mpsc::channel(1024);
    let mut s = Session::open(
        p,
        SessionOpts {
            home: home.path().to_path_buf(),
            snapshots: false,
        },
        tx,
    )
    .await
    .unwrap();
    let to = SwitchTo {
        route: "fake-model-2".into(),
        billing: "plan".into(),
        expected_model: Some("fake-model-2".into()),
    };
    assert!(
        s.switch_model("fake-model-2".into(), to).await.is_err(),
        "the caller gave up"
    );
    // the session ends with a plain error; it is not left running on an unrecorded model
    let mut seen = Vec::new();
    let ended = tokio::time::timeout(Duration::from_secs(12), async {
        while let Some(e) = rx.recv().await {
            let exited = matches!(e.body, Body::Exited { .. });
            seen.push(e.body);
            if exited {
                return true;
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    assert!(ended, "the session kept running: {seen:?}");
    assert!(
        seen.iter().any(|b| matches!(b, Body::Error { .. })),
        "{seen:?}"
    );
    assert!(
        s.prompt("again").await.is_err(),
        "the ended session took a prompt"
    );
    let _ = s.close().await;
}
