//! A credential field streamed through the session event masker never comes out, wherever the
//! chunk boundary falls (camelCase and other spellings, embedded containers).

use aura_core::event::{Body, Event, EventMasker, Role};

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
