//! "Run the check again" over the real server: `refresh=true` and `refresh=1` both re-read the
//! model list. The registry holds one FIXTURE agent only (python3 running tests/fixtures), and
//! MUSTER_HOME is a temp dir, so no installed agent is started and no real state is written. This
//! is its own test binary because the probe writes to the process-wide MUSTER_HOME.

mod common;
use common::*;
use muster_core::manifest::Manifest;
use muster_core::registry::Registry;

#[tokio::test]
async fn refresh_true_and_refresh_1_both_re_read_the_fixture_agents_model_list() {
    let muster_home = tempfile::tempdir().unwrap();
    std::env::set_var("MUSTER_HOME", muster_home.path());
    let py = if cfg!(windows) { "python" } else { "python3" };
    let m = Manifest::parse(&format!(
        "name=\"fake\"\ndisplay=\"Fake\"\ndriver=\"acp\"\nversion_args=[\"--version\"]\nheadless_args=[{:?}, \"secreterr\"]\n[binary]\nname=\"{py}\"\n",
        fixture("agent_acp.py")
    ))
    .unwrap();
    let s = Srv::with(&[], |c| {
        c.registry = Some(Registry::from_manifests(vec![m]));
    })
    .await;
    let sheet = muster_home.path().join("probe/fake.json");
    for q in ["refresh=true", "refresh=1"] {
        let _ = std::fs::remove_file(&sheet);
        let r = s.get(&format!("/api/v1/doctor?{q}")).await;
        assert!(r.status().is_success(), "{q}: {}", r.status());
        let text = std::fs::read_to_string(&sheet)
            .unwrap_or_else(|e| panic!("{q} did not re-read the agent (no sheet): {e}"));
        assert!(text.contains("auth required"), "{q}: {text}");
        // what the fixture's error echoes never reaches the saved sheet
        assert!(
            !text.contains("fakecookievalue1") && !text.contains("00000000-1111"),
            "{q}: {text}"
        );
    }
    s.stop().await;
    std::env::remove_var("MUSTER_HOME");
}
