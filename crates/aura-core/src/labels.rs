//! Truthful labels: `harness · model · where it runs`. A routed non-Anthropic model is never
//! called Claude, and the `claude-` transport prefix of a gateway id is stripped.

use crate::sanitize;

/// Where a route runs, from the gateway group `rocco-agents` assigns.
pub fn where_of_group(group: &str) -> &'static str {
    match group {
        "NEAR" => "NEAR AI",
        "ablit" => "abliteration.ai",
        "Ollama cloud" => "Ollama cloud",
        "rocco" => "rocco",
        "Mac" | "Mac MLX" | "Mac Ollama" => "this Mac",
        _ => "gateway",
    }
}

const GROUP_PREFIXES: [&str; 6] = [
    "nearai-",
    "abliteration-",
    "rocco-",
    "mac-",
    "mlx-",
    "slotstream-",
];

/// `claude-rocco-qwen3.8-27b` -> `Qwen3.8-27b`; `glm-5.2:cloud` -> `Glm-5.2`.
/// The transport prefix (`claude-`) and the group prefix go; a `:cloud` suffix goes.
pub fn model_name(id: &str) -> String {
    let mut s = id;
    if let Some(r) = s.strip_prefix("claude-") {
        s = r;
    }
    for p in GROUP_PREFIXES {
        if let Some(r) = s.strip_prefix(p) {
            s = r;
            break;
        }
    }
    let s = s
        .strip_suffix(":cloud")
        .or_else(|| s.strip_suffix("-cloud"))
        .unwrap_or(s);
    capitalize(s)
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Compose the label. `anthropic` is true only for Anthropic's own models on the plan; every
/// other route has any leading "claude" removed from its model part, so the label cannot
/// attribute a routed model to Claude.
pub fn compose(harness: &str, model: &str, where_: &str, anthropic: bool) -> String {
    let mut model = sanitize::clean(model);
    if !anthropic {
        let lower = model.to_lowercase();
        if lower.starts_with("claude-") || lower.starts_with("claude ") {
            model = capitalize(&model["claude-".len()..]);
        }
    }
    format!(
        "{} · {} · {}",
        sanitize::clean(harness),
        model,
        sanitize::clean(where_)
    )
}

/// Label for a gateway route.
pub fn gateway_label(harness: &str, id: &str, group: &str) -> String {
    compose(harness, &model_name(id), where_of_group(group), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_the_transport_prefix() {
        assert_eq!(model_name("claude-rocco-qwen3.8-27b"), "Qwen3.8-27b");
        assert_eq!(
            model_name("claude-nearai-qwen3.8-27b-abliterated"),
            "Qwen3.8-27b-abliterated"
        );
        assert_eq!(model_name("glm-5.2:cloud"), "Glm-5.2");
        assert_eq!(model_name("rocco-whiterabbit"), "Whiterabbit");
    }

    #[test]
    fn the_example_label() {
        assert_eq!(
            gateway_label("Claude Code", "claude-rocco-qwen3.8-27b", "rocco"),
            "Claude Code · Qwen3.8-27b · rocco"
        );
    }

    #[test]
    fn a_routed_model_is_never_called_claude() {
        let l = compose("Grok", "claude-sonnet-impostor", "this Mac", false);
        assert!(!l.to_lowercase().contains("claude"), "{l}");
        let real = compose("Claude Code", "Opus 5.5", "Anthropic plan", true);
        assert_eq!(real, "Claude Code · Opus 5.5 · Anthropic plan");
        // a gateway id that is only a transport name for a non-Anthropic model
        let l = gateway_label("Qwen Code", "claude-mac-qwen3.8-27b-uncensored-q4", "Mac");
        assert_eq!(l, "Qwen Code · Qwen3.8-27b-uncensored-q4 · this Mac");
    }

    #[test]
    fn where_by_group() {
        assert_eq!(where_of_group("NEAR"), "NEAR AI");
        assert_eq!(where_of_group("Mac MLX"), "this Mac");
        assert_eq!(where_of_group("unknown"), "gateway");
    }

    #[test]
    fn labels_are_clean_and_redacted() {
        let bad = format!("{}-x\u{1b}[1m", crate::denylist::BANNED_FAMILY);
        let l = gateway_label("Qwen Code", &bad, "rocco");
        assert!(!crate::denylist::is_banned(&l));
        assert!(!l.contains('\u{1b}'));
    }
}
