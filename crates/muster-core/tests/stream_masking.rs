//! A credential field streamed through the session event masker never comes out, wherever the
//! chunk boundary falls (camelCase and other spellings, embedded containers).

use muster_core::event::{Body, Event, EventMasker, Role};

fn stream(parts: &[&str]) -> String {
    let mut m = EventMasker::new();
    let mut out = String::new();
    let mut take = |evs: Vec<Event>| {
        for e in evs {
            if let Body::Chunk { text, .. } = e.body {
                out.push_str(&text);
            }
        }
    };
    for p in parts {
        let e = Event::new(
            "s1",
            1,
            Body::Chunk {
                role: Role::Agent,
                text: (*p).to_string(),
            },
        );
        take(m.push(e));
    }
    take(m.flush().into_iter().collect());
    out
}

#[test]
fn credential_fields_never_stream_out_at_any_split() {
    for (text, secrets) in [
        ("refreshToken: short1", &["short1"][..]),
        (r#"{"accessToken":"short2"}"#, &["short2"]),
        ("REFRESH_TOKEN=short3 done", &["short3"]),
        ("Refresh-Token = short4 done", &["short4"]),
        (
            r#"failed {"refreshToken":["short5","short6"]} bye"#,
            &["short5", "short6"],
        ),
        (
            r#"failed {"refresh_token":{"a":"short7"}} bye"#,
            &["short7"],
        ),
    ] {
        for i in 0..=text.len() {
            if text.is_char_boundary(i) {
                let got = stream(&[&text[..i], &text[i..]]);
                for s in secrets {
                    assert!(!got.contains(s), "split {i}: {s} in {got:?}");
                }
            }
        }
    }
    let keep = r#"the refresh token expired {"tokenCount": 5} {"modelId": "fake-model-1"}"#;
    assert_eq!(stream(&[keep]), keep);
}

/// Like [`stream`], but the stream goes quiet after every piece (the session calls `flush_idle`
/// when the driver pauses for 250 ms).
fn stream_idle(parts: &[&str]) -> String {
    let mut m = EventMasker::new();
    let mut out = String::new();
    let mut take = |evs: Vec<Event>| {
        for e in evs {
            if let Body::Chunk { text, .. } = e.body {
                out.push_str(&text);
            }
        }
    };
    for p in parts {
        let e = Event::new(
            "s1",
            1,
            Body::Chunk {
                role: Role::Agent,
                text: (*p).to_string(),
            },
        );
        take(m.push(e));
        take(m.flush_idle().into_iter().collect());
    }
    take(m.flush().into_iter().collect());
    out
}

#[test]
fn a_pause_never_releases_a_credential_field_before_its_value() {
    for (text, secret) in [
        ("refreshToken: short1", "short1"),
        (r#"{"accessToken":"short2"}"#, "short2"),
        ("clientSecret=short3 done", "short3"),
        ("idToken: short4", "short4"),
        ("Refresh-Token = short5 done", "short5"),
        ("REFRESH_TOKEN=short6 done", "short6"),
        ("sessionId: short7", "short7"),
    ] {
        for i in 0..=text.len() {
            for j in i..=text.len() {
                if text.is_char_boundary(i) && text.is_char_boundary(j) {
                    let got = stream_idle(&[&text[..i], &text[i..j], &text[j..]]);
                    assert!(!got.contains(secret), "splits {i},{j}: {secret} in {got:?}");
                }
            }
        }
    }
    // ordinary words still go out when the stream pauses
    assert_eq!(
        stream_idle(&["the", " tokens", " are", " fine"]),
        "the tokens are fine"
    );
}

#[test]
fn a_pause_never_releases_a_credential_header_name_before_its_value() {
    for (text, secret) in [
        ("Cookie: sid=short8\nok", "short8"),
        ("Set-Cookie: a=short9\nok", "short9"),
        ("Authorization: Bearer short10\nok", "short10"),
        ("Proxy-Authorization: Basic short11\nok", "short11"),
        ("X-Api-Key: short12\nok", "short12"),
    ] {
        for i in 0..=text.len() {
            for j in i..=text.len() {
                let got = stream_idle(&[&text[..i], &text[i..j], &text[j..]]);
                assert!(!got.contains(secret), "splits {i},{j}: {secret} in {got:?}");
            }
        }
    }
}
