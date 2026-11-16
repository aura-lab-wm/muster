//! Signing in as another account mid-run: a live session keeps the account it launched with.

mod common;
use common::*;

fn login(dir: &std::path::Path, email: &str) {
    std::fs::write(
        dir.join(".claude.json"),
        format!(r#"{{"oauthAccount":{{"emailAddress":"{email}"}}}}"#),
    )
    .unwrap();
}

#[tokio::test]
async fn a_session_keeps_its_account_after_another_account_signs_in() {
    let cfg = tempfile::tempdir().unwrap();
    // fake login directory for this test binary only (no other test here reads it)
    std::env::set_var("CLAUDE_CONFIG_DIR", cfg.path());
    login(cfg.path(), "a@example.test");
    let s = Srv::new(&[("claude", fake("agent_claude.py", "turn"))]).await;
    let first = s.start_session("claude", "bypass").await;

    // B signs in; a new session launches as B
    login(cfg.path(), "b@example.test");
    let second = s.start_session("claude", "bypass").await;

    let list = s.get_json("/api/v1/sessions").await;
    let email = |id: &str| {
        list.as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == id)
            .map(|x| x["account"]["account"]["email"].clone())
            .unwrap()
    };
    // the API shows each address masked (first letter and domain)
    assert_eq!(
        email(&first),
        "a***@example.test",
        "A's session is still A's"
    );
    assert_eq!(email(&second), "b***@example.test");
    // what a new launch would use now is B
    let r = s.get_json("/api/v1/routes?agent=claude").await;
    assert_eq!(r["account"]["account"]["email"], "b***@example.test");
}
