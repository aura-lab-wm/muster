//! `muster routes --refresh` through the real binary, with a fixture ACP agent standing in for
//! `muse` inside a temporary HOME and MUSTER_HOME. No installed agent is started.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

const SECRETS: [&str; 4] = [
    "FAKE-COOKIE-123",
    "FAKE-REFRESH-456",
    "FAKE-ARRAY-789",
    "00000000-1111-2222-3333-444444444444",
];

/// Run `muster routes --refresh muse` with the fixture in `mode`; returns (stdout+stderr, saved sheet, RPC methods).
fn refresh(mode: &str) -> (String, String, Vec<String>) {
    let d = tempfile::tempdir().unwrap();
    let bin = d.path().join(".local/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fixture = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/agent_acp.py");
    let muse = bin.join("muse");
    std::fs::write(
        &muse,
        format!(
            "#!/bin/sh\nexec python3 '{}' {mode} \"$HOME/requests\"\n",
            fixture.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&muse, std::fs::Permissions::from_mode(0o755)).unwrap();
    let home = d.path().join("muster-home");
    let o = Command::new(env!("CARGO_BIN_EXE_muster"))
        .env("HOME", d.path())
        .env("MUSTER_HOME", &home)
        .env("MUSTER_ROCCO_AGENTS", d.path().join("no-such-tool"))
        .env("MUSTER_CODEX_RATE_LIMITS", "off")
        .args(["routes", "--refresh", "muse"])
        .output()
        .unwrap();
    let out = format!(
        "{}\n{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    let saved = std::fs::read_to_string(home.join("probe/muse.json")).unwrap_or_default();
    let methods = std::fs::read_to_string(d.path().join("requests"))
        .unwrap()
        .lines()
        .filter_map(|line| {
            serde_json::from_str::<serde_json::Value>(line).unwrap()["method"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    (out, saved, methods)
}

#[test]
fn routes_refresh_masks_an_initialize_error_in_its_output_and_in_the_saved_sheet() {
    let (out, saved, _) = refresh("initerr");
    assert!(out.contains("muse"), "{out}");
    assert!(
        saved.contains("error_response"),
        "the fixture was not probed: {saved}"
    );
    for s in SECRETS {
        assert!(!out.contains(s), "output leaks {s}: {out}");
        assert!(!saved.contains(s), "saved sheet leaks {s}: {saved}");
    }
    assert!(saved.contains("[redacted]"), "{saved}");
}

#[test]
fn routes_refresh_masks_a_session_new_error_in_its_output_and_in_the_saved_sheet() {
    let (out, saved, _) = refresh("secreterr");
    assert!(out.contains("could not read the model list"), "{out}");
    for s in SECRETS.iter().chain(&["fakecookievalue1"]) {
        assert!(!out.contains(s), "output leaks {s}: {out}");
        assert!(!saved.contains(s), "saved sheet leaks {s}: {saved}");
    }
}

#[test]
fn catalogue_refresh_reuses_the_initialized_agent() {
    let (_, saved, methods) = refresh("turn");
    let sheet: serde_json::Value = serde_json::from_str(&saved).unwrap();
    assert_eq!(sheet["models_offered"].as_array().unwrap().len(), 2);
    assert_eq!(methods, ["initialize", "session/new"]);
}
