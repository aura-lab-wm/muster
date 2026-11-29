//! Integration and adversarial security tests for `/api/v1/projects*` and boot `projects`.

mod common;
use common::*;
use serde_json::json;

fn assert_no_cors(r: &reqwest::Response) {
    for k in r.headers().keys() {
        assert!(
            !k.as_str().starts_with("access-control-"),
            "unexpected CORS header {} on {} response",
            k,
            r.status()
        );
    }
}

#[tokio::test]
async fn projects_add_list_boot_ws_and_remove_roundtrip() {
    let s = Srv::new(&[]).await;
    let mut ws = s.ws().await;
    // Consume initial sessions snapshot on WS.
    let initial = ws.next().await;
    assert_eq!(initial["type"], "sessions");

    let ws_root = tempfile::tempdir().unwrap();
    let proj_dir = ws_root.path().join("visible-cache-student");
    std::fs::create_dir(&proj_dir).unwrap();

    // Initially empty in GET /api/v1/projects, /api/v1/bootstrap, and /api/v1/boot.
    assert_eq!(s.get_json("/api/v1/projects").await["projects"], json!([]));
    assert_eq!(s.get_json("/api/v1/bootstrap").await["projects"], json!([]));
    assert_eq!(s.get_json("/api/v1/boot").await["projects"], json!([]));

    // Add project with valid auth + pinned Origin + X-Muster: 1.
    let added = s
        .post_json(
            "/api/v1/projects",
            json!({ "path": proj_dir.to_str().unwrap() }),
        )
        .await;
    let canon = std::fs::canonicalize(&proj_dir)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    #[cfg(windows)]
    let canon = canon.strip_prefix(r"\\?\").unwrap_or(&canon).to_string();

    assert_eq!(added["project"]["name"], "visible-cache-student");
    assert_eq!(added["project"]["path"], canon);
    assert!(added["project"]["added_at"].is_u64());
    assert_eq!(added["projects"].as_array().map(Vec::len), Some(1));

    // WebSocket broadcast `{"type": "projects_changed"}` arrives.
    ws.until(|m| m["type"] == "projects_changed").await;

    // Listed in GET /api/v1/projects, /api/v1/bootstrap, and /api/v1/boot.
    let listed = s.get_json("/api/v1/projects").await;
    assert_eq!(listed["projects"], added["projects"]);
    assert_eq!(
        s.get_json("/api/v1/bootstrap").await["projects"],
        added["projects"]
    );
    assert_eq!(
        s.get_json("/api/v1/boot").await["projects"],
        added["projects"]
    );

    // On Unix, `<muster_home>/projects.json` is mode 0600.
    let disk_file = s.home.path().join("projects.json");
    assert!(disk_file.is_file());
    #[cfg(unix)]
    assert_eq!(muster_core::fsx::mode_bits(&disk_file), Some(0o600));

    // Re-adding with an explicit custom name updates it without duplicating.
    let renamed = s
        .post_json(
            "/api/v1/projects",
            json!({ "path": proj_dir.to_str().unwrap(), "name": "Visible Cache" }),
        )
        .await;
    assert_eq!(renamed["project"]["name"], "Visible Cache");
    assert_eq!(renamed["projects"].as_array().map(Vec::len), Some(1));
    ws.until(|m| m["type"] == "projects_changed").await;

    // Delete the folder on disk, then remove via POST /api/v1/projects/remove -> succeeds!
    std::fs::remove_dir(&proj_dir).unwrap();
    let removed = s
        .post_json(
            "/api/v1/projects/remove",
            json!({ "path": proj_dir.to_str().unwrap() }),
        )
        .await;
    assert_eq!(removed["removed"], true);
    assert_eq!(removed["projects"], json!([]));
    ws.until(|m| m["type"] == "projects_changed").await;

    // Removing again returns `removed: false`.
    let removed_again = s
        .post_json(
            "/api/v1/projects/remove",
            json!({ "path": proj_dir.to_str().unwrap() }),
        )
        .await;
    assert_eq!(removed_again["removed"], false);
    assert_eq!(removed_again["projects"], json!([]));

    s.stop().await;
}

#[tokio::test]
async fn adversarial_security_rejects_hostile_origin_missing_csrf_or_missing_cookie_without_mutation(
) {
    let s = Srv::new(&[]).await;
    let ws_root = tempfile::tempdir().unwrap();
    let target_dir = ws_root.path().join("victim-project");
    std::fs::create_dir(&target_dir).unwrap();
    let projects_file = s.home.path().join("projects.json");

    let payload = json!({
        "path": target_dir.to_str().unwrap(),
        "name": "Pwned",
    });

    // 1. Hostile Origins (even WITH valid session cookie and X-Muster: 1) -> 403 Forbidden.
    for bad_origin in [
        "https://evil.example",
        "http://evil.example",
        "null",
        "http://127.0.0.1:1",
        "http://localhost.evil.example",
    ] {
        let r = s
            .http
            .post(s.url("/api/v1/projects"))
            .header("Cookie", s.cookie())
            .header("Origin", bad_origin)
            .header("X-Muster", "1")
            .json(&payload)
            .send()
            .await
            .unwrap();
        assert_eq!(
            r.status(),
            403,
            "POST /api/v1/projects with Origin {bad_origin}"
        );
        assert_no_cors(&r);
        assert!(
            !projects_file.exists(),
            "projects.json created under hostile Origin {bad_origin}"
        );
    }

    // 2. Missing Origin header -> 403 Forbidden.
    let no_origin = s
        .http
        .post(s.url("/api/v1/projects"))
        .header("Cookie", s.cookie())
        .header("X-Muster", "1")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(no_origin.status(), 403);
    assert_no_cors(&no_origin);
    assert!(!projects_file.exists());

    // 3. Missing X-Muster header -> 403 Forbidden.
    let no_xmuster = s
        .http
        .post(s.url("/api/v1/projects"))
        .header("Cookie", s.cookie())
        .header("Origin", s.origin())
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(no_xmuster.status(), 403);
    assert_no_cors(&no_xmuster);
    assert!(!projects_file.exists());

    // 4. Missing auth cookie without Origin/X-Muster -> 403 Forbidden; with pinned Origin + X-Muster -> 401.
    let bare_post = s
        .http
        .post(s.url("/api/v1/projects"))
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(bare_post.status(), 403);
    assert!(!projects_file.exists());

    let no_cookie = s
        .http
        .post(s.url("/api/v1/projects"))
        .header("Origin", s.origin())
        .header("X-Muster", "1")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(no_cookie.status(), 401);
    assert!(!projects_file.exists());

    // 5. Seed one legitimate project, then verify hostile remove attempts return 403 and keep it intact.
    s.post_json(
        "/api/v1/projects",
        json!({ "path": target_dir.to_str().unwrap(), "name": "Legit" }),
    )
    .await;
    let before_bytes = std::fs::read(&projects_file).unwrap();

    let hostile_remove = s
        .http
        .post(s.url("/api/v1/projects/remove"))
        .header("Cookie", s.cookie())
        .header("Origin", "https://evil.example")
        .header("X-Muster", "1")
        .json(&json!({ "path": target_dir.to_str().unwrap() }))
        .send()
        .await
        .unwrap();
    assert_eq!(hostile_remove.status(), 403);
    assert_no_cors(&hostile_remove);
    assert_eq!(std::fs::read(&projects_file).unwrap(), before_bytes);

    s.stop().await;
}

#[tokio::test]
async fn projects_add_rejects_regular_file_or_missing_directory_with_400() {
    let s = Srv::new(&[]).await;
    let ws_root = tempfile::tempdir().unwrap();

    let regular_file = ws_root.path().join("notes.txt");
    std::fs::write(&regular_file, "plain file\n").unwrap();

    let r_file = s
        .post(
            "/api/v1/projects",
            json!({ "path": regular_file.to_str().unwrap() }),
        )
        .await;
    assert_eq!(r_file.status(), 400);
    let err_file: serde_json::Value = r_file.json().await.unwrap();
    assert!(
        err_file["error"]
            .as_str()
            .unwrap_or("")
            .contains("path is not a folder"),
        "unexpected body: {err_file}"
    );

    let missing_dir = ws_root.path().join("missing-folder");
    let r_missing = s
        .post(
            "/api/v1/projects",
            json!({ "path": missing_dir.to_str().unwrap() }),
        )
        .await;
    assert_eq!(r_missing.status(), 400);
    let err_missing: serde_json::Value = r_missing.json().await.unwrap();
    assert!(
        err_missing["error"]
            .as_str()
            .unwrap_or("")
            .contains("folder does not exist"),
        "unexpected body: {err_missing}"
    );

    assert!(!s.home.path().join("projects.json").exists());
    s.stop().await;
}
