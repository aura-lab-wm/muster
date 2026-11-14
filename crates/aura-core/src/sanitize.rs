//! Everything an agent tells us is untrusted text. Before it is printed or saved it loses its
//! control characters, and any banned id in it becomes the placeholder.

use crate::denylist;
use serde_json::Value;

fn is_bad(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}' | '\u{FEFF}' | '\u{061C}')
}

/// Strip control characters (C0, DEL, C1, bidi and zero-width marks) and redact banned ids.
/// Newlines and tabs become a space, so one value stays one line.
pub fn clean(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c == '\n' || c == '\t' || c == '\r' {
            out.push(' ');
        } else if !is_bad(c) {
            out.push(c);
        }
    }
    denylist::redact(&out)
}

/// Like `clean`, but newlines and tabs stay: streamed text (agent output, diffs) keeps its layout.
/// Every other control character, escape sequence introducer and bidi mark is dropped.
pub fn clean_text(s: &str) -> String {
    let out: String = s
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || !is_bad(c))
        .collect();
    denylist::redact(&out)
}

/// `clean`, cut to at most `max` characters.
pub fn clean_trunc(s: &str, max: usize) -> String {
    let c = clean(s);
    if c.chars().count() <= max {
        c
    } else {
        let mut t: String = c.chars().take(max).collect();
        t.push('…');
        t
    }
}

/// `clean_text`, cut to at most `max` characters (layout kept).
pub fn clean_trunc_keep(s: &str, max: usize) -> String {
    let c = clean_text(s);
    if c.chars().count() <= max {
        c
    } else {
        let mut t: String = c.chars().take(max).collect();
        t.push('…');
        t
    }
}

fn is_uuid(t: &str) -> bool {
    let p: Vec<&str> = t.split('-').collect();
    p.len() == 5
        && [8, 4, 4, 4, 12]
            .iter()
            .zip(&p)
            .all(|(n, s)| s.len() == *n && s.chars().all(|c| c.is_ascii_hexdigit()))
}

/// Replace anything that looks like a credential with `[redacted]`: a long run of letters,
/// digits, `_` and `-` that mixes letters and digits (UUIDs excepted), and whatever follows a
/// word such as `Bearer`, `token`, `key` or `password`. Applied to every string an agent can
/// hand us that reaches output or records (errors, notices, raw payloads, stderr).
pub fn mask_secrets(s: &str) -> String {
    const LEADS: [&str; 9] = [
        "bearer",
        "basic",
        "token",
        "key",
        "apikey",
        "api_key",
        "password",
        "secret",
        "authorization",
    ];
    let mut out = String::with_capacity(s.len());
    let mut tok = String::new();
    let mut after_lead = false;
    let flush = |tok: &mut String, out: &mut String, after_lead: &mut bool| {
        if tok.is_empty() {
            return;
        }
        let letters = tok.chars().any(|c| c.is_ascii_alphabetic());
        let digits = tok.chars().any(|c| c.is_ascii_digit());
        let lower = tok.to_ascii_lowercase();
        let looks = tok.len() >= 24 && letters && digits && !is_uuid(tok);
        let led = *after_lead && tok.len() >= 12 && !LEADS.contains(&lower.as_str());
        if looks || led {
            out.push_str("[redacted]");
        } else {
            out.push_str(tok);
        }
        *after_lead = LEADS.contains(&lower.as_str());
        tok.clear();
    };
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            tok.push(c);
        } else {
            flush(&mut tok, &mut out, &mut after_lead);
            // separators between a lead word and its value keep the lead alive
            if !matches!(c, ' ' | ':' | '=' | '"' | '\'') {
                after_lead = false;
            }
            out.push(c);
        }
    }
    flush(&mut tok, &mut out, &mut after_lead);
    out
}

/// `mask_secrets` over every string in a JSON value.
pub fn mask_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(mask_secrets(s)),
        Value::Array(a) => Value::Array(a.iter().map(mask_value).collect()),
        Value::Object(m) => {
            Value::Object(m.iter().map(|(k, v)| (k.clone(), mask_value(v))).collect())
        }
        other => other.clone(),
    }
}

/// Clean every string (keys and values) in a JSON value.
pub fn clean_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(clean(s)),
        Value::Array(a) => Value::Array(a.iter().map(clean_value).collect()),
        Value::Object(m) => {
            Value::Object(m.iter().map(|(k, v)| (clean(k), clean_value(v))).collect())
        }
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_escape_sequences_and_controls() {
        let evil = "ok\u{1b}]52;c;aGk=\u{7}\u{1b}]0;title\u{7}\u{9b}31m end\u{202E}x\nnext";
        let c = clean(evil);
        assert!(!c.chars().any(|ch| ch.is_control()));
        assert!(!c.contains('\u{202E}'));
        assert!(c.starts_with("ok") && c.contains("end"));
    }

    #[test]
    fn redacts_banned_ids_in_json() {
        let b = crate::denylist::BANNED_FAMILY;
        let v = serde_json::json!({"agentInfo": {"name": format!("{b}-acp"), "ok": "fine\u{1b}"}, "list": [format!("{b}-flash")]});
        let c = clean_value(&v).to_string();
        assert!(!crate::denylist::is_banned(&c));
        assert!(c.contains("fine"));
        assert!(!c.contains('\u{1b}'));
    }

    #[test]
    fn clean_text_keeps_layout_only() {
        assert_eq!(clean_text("a\nb\tc\u{1b}[0m\r\u{7}"), "a\nb\tc[0m");
    }

    #[test]
    fn masks_credential_shaped_tokens_only() {
        let t = mask_secrets("auth failed for sk-or-v1-0123456789abcdef0123456789abcdef at /tmp/some-long-directory-name-without-digits");
        assert!(!t.contains("0123456789abcdef"), "{t}");
        assert!(
            t.contains("[redacted]") && t.contains("auth failed") && t.contains("without-digits")
        );
    }

    #[test]
    fn masks_what_follows_a_bearer_word_and_spares_uuids() {
        let t = mask_secrets("Authorization: Bearer abcdefghijklmn and session 3060f0ac-1477-4a18-aac0-e235c57aeb67 ok");
        assert!(!t.contains("abcdefghijklmn"), "{t}");
        assert!(t.contains("3060f0ac-1477-4a18-aac0-e235c57aeb67"), "{t}");
        assert_eq!(mask_secrets("the key is short"), "the key is short");
    }

    #[test]
    fn truncates() {
        assert_eq!(clean_trunc("abcdef", 3), "abc…");
    }
}
