//! The denylist: one constant, applied in the registry to every route and every agent default.
//!
//! The banned family's name appears in this file's constant and in tests that exercise it, and
//! nowhere else. Anything that would have printed it prints [`BANNED_PLACEHOLDER`] instead.

/// The banned family, lowercase. The only place its name is written in the crate's non-test code.
pub const BANNED_FAMILY: &str = "deepseek";

/// What is printed in place of a banned id.
pub const BANNED_PLACEHOLDER: &str = "banned route";

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// True when `s` names the banned family in any casing, with or without separators
/// (`-`, `_`, `.`, spaces) between its letters.
pub fn is_banned(s: &str) -> bool {
    squash(s).contains(BANNED_FAMILY)
}

fn is_token_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '@' | '-' | '[' | ']')
}

/// Replace every token that names the banned family with [`BANNED_PLACEHOLDER`]. If the string
/// is banned only across token boundaries ("deep seek"), the whole string is replaced.
pub fn redact(s: &str) -> String {
    if !is_banned(s) {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut tok = String::new();
    let flush = |tok: &mut String, out: &mut String| {
        if tok.is_empty() {
            return;
        }
        if is_banned(tok) {
            out.push_str(BANNED_PLACEHOLDER);
        } else {
            out.push_str(tok);
        }
        tok.clear();
    };
    for c in s.chars() {
        if is_token_char(c) {
            tok.push(c);
        } else {
            flush(&mut tok, &mut out);
            out.push(c);
        }
    }
    flush(&mut tok, &mut out);
    if is_banned(&out) {
        return BANNED_PLACEHOLDER.to_string();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_aliases_and_upstream_names() {
        for s in [
            "deepseek-v4.1-flash",
            "claude-nearai-DeepSeek-V4.1-Flash-abliterated",
            "custom_openai/deepseek-ai/DeepSeek-V4",
            "deepseek-flash:cloud",
            "deep-seek",
            "Deep_Seek r1",
            "DEEPSEEK",
            "d e e p s e e k",
            "@deepseek-ai/dsh-base",
        ] {
            assert!(is_banned(s), "{s} should be banned");
        }
    }

    #[test]
    fn leaves_other_models_alone() {
        for s in [
            "claude-rocco-qwen38-flash-next",
            "Qwen3.8-27B",
            "gpt-oss-120b",
            "glm-5.2:cloud",
            "seek-and-deep",
            "",
        ] {
            assert!(!is_banned(s), "{s} should be allowed");
        }
    }

    #[test]
    fn redact_replaces_the_whole_token_and_keeps_the_rest() {
        let r = redact("model: claude-nearai-deepseek-v4.1-flash ok");
        assert_eq!(r, format!("model: {BANNED_PLACEHOLDER} ok"));
        assert!(!is_banned(&r));
        assert_eq!(redact("plain text"), "plain text");
        assert_eq!(redact("deep seek"), BANNED_PLACEHOLDER);
    }
}
