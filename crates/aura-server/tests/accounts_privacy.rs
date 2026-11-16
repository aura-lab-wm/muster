//! Least privilege: no endpoint hands out a full email address. The page shows accounts masked,
//! and matching goes by the account key, so the API never needs the address itself.

mod common;
use common::*;

// fake addresses only; none of them is real
const FULL: [&str; 5] = [
    "zed@example.test",
    "cx@example.test",
    "gk@example.test",
    "g@example.test",
    "mu@example.test",
];

fn jwt(claims: &str) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for c in claims.as_bytes().chunks(3) {
        let n = c
            .iter()
            .enumerate()
            .fold(0u32, |a, (i, b)| a | (u32::from(*b) << (16 - 8 * i)));
        for i in 0..=c.len() {
            out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    format!("h.{out}.sig")
}

fn put(root: &std::path::Path, rel: &str, body: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

/// A fake home holding one signed-in account per agent, every one with an address.
fn fake_logins(h: &std::path::Path) {
    put(
        h,
        ".claude.json",
        r#"{"oauthAccount":{"emailAddress":"zed@example.test","displayName":"Zed","planDisplayName":"Max"}}"#,
    );
    let tok = jwt(
        r#"{"email":"cx@example.test","https://api.openai.com/auth":{"chatgpt_plan_type":"pro"}}"#,
    );
    put(
        h,
        ".codex/auth.json",
        &format!(
            r#"{{"auth_mode":"chatgpt","tokens":{{"id_token":"{tok}","account_id":"acct-1"}}}}"#
        ),
    );
    put(
        h,
        ".grok/auth.json",
        r#"{"https://auth.example.test::1":{"email":"gk@example.test","first_name":"Gk"}}"#,
    );
    put(
        h,
        ".gemini/google_accounts.json",
        r#"{"active":"g@example.test"}"#,
    );
    put(
        h,
        ".config/muse/auth.json",
        r#"{"providers":{"meta":{"user_email":"mu@example.test","user_full_name":"Mu"}}}"#,
    );
}

fn no_full_email(path: &str, body: &str) {
    let low = body.to_lowercase();
    for e in FULL {
        // `g@example.test` is also the tail of other fake addresses: match it as a whole word
        let hit = low
            .match_indices(e)
            .any(|(i, _)| i == 0 || !low.as_bytes()[i - 1].is_ascii_alphanumeric());
        assert!(!hit, "{path} hands out the full address {e}: {body}");
    }
}

#[tokio::test]
async fn no_endpoint_hands_out_a_full_email_and_a_hostile_origin_gets_nothing() {
    let h = tempfile::tempdir().unwrap();
    fake_logins(h.path());
    // this test binary only: every login source points into the fake home
    std::env::set_var("HOME", h.path());
    // on Windows the home is USERPROFILE (paths::home reads it first)
    std::env::set_var("USERPROFILE", h.path());
    std::env::remove_var("CLAUDE_CONFIG_DIR");
    std::env::set_var("CODEX_HOME", h.path().join(".codex"));
    std::env::set_var("GH_CONFIG_DIR", h.path().join(".config/gh"));
    let s = Srv::new(&[("claude", fake("agent_claude.py", "turn"))]).await;
    let _id = s.start_session("claude", "bypass").await;

    for path in [
        "/api/v1/accounts",
        "/api/v1/routes?agent=claude",
        "/api/v1/routes?agent=codex",
        "/api/v1/routes?agent=grok",
        "/api/v1/routes?agent=agy",
        "/api/v1/routes?agent=muse",
        "/api/v1/fleet",
        "/api/v1/doctor",
        "/api/v1/sessions",
        "/api/v1/money",
        "/api/v1/bootstrap",
        "/api/v1/agents",
    ] {
        let r = s.get(path).await;
        assert!(r.status().is_success(), "GET {path}: {}", r.status());
        no_full_email(path, &r.text().await.unwrap());
    }

    // the accounts are still there, masked, each with a key that is not an address
    let doc = s.get_json("/api/v1/accounts").await;
    let build = |agent: &str| {
        doc["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["agent"] == agent)
            .unwrap()["builds"][0]
            .clone()
    };
    let claude = build("claude");
    assert_eq!(claude["account"]["email"], "z***@example.test");
    assert_eq!(claude["label"], "Zed (Max)");
    assert_eq!(build("codex")["account"]["email"], "c***@example.test");
    for a in ["claude", "codex", "grok", "agy"] {
        let k = build(a)["account"]["key"].as_str().unwrap().to_string();
        assert!(!k.contains('@'), "{a}'s key holds an address: {k}");
    }
    // a session's captured account is the masked one too, with the same key as a launch now
    let list = s.get_json("/api/v1/sessions").await;
    assert_eq!(
        list[0]["account"]["account"]["key"],
        claude["account"]["key"]
    );

    // a hostile page gets a 403 and no account at all, even with the cookie
    let r = s
        .http
        .get(s.url("/api/v1/accounts"))
        .header("Cookie", s.cookie())
        .header("Origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let body = r.text().await.unwrap();
    assert!(!body.contains("example.test"), "{body}");
}
