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

/// Where a model runs, from the endpoint host its agent sends it to (see
/// `catalogue::Offered::endpoint`): a known provider's name, else the host itself. A loopback
/// host stays a host: muster cannot tell a local model from a local proxy to a paid service.
pub fn where_of_endpoint(host: &str) -> String {
    if host == crate::catalogue::UNREADABLE_ENDPOINT {
        return "an endpoint it names".into();
    }
    let name = match host.rfind(':') {
        Some(i) if host[i + 1..].chars().all(|c| c.is_ascii_digit()) => &host[..i],
        _ => host,
    };
    let is = |d: &str| name == d || name.ends_with(&format!(".{d}"));
    let known = [
        ("aliyuncs.com", "Alibaba Cloud"),
        ("openai.com", "OpenAI"),
        ("anthropic.com", "Anthropic"),
        ("x.ai", "xAI"),
        ("openrouter.ai", "OpenRouter"),
        ("near.ai", "NEAR AI"),
    ];
    match known.iter().find(|(d, _)| is(d)) {
        Some((_, n)) => (*n).to_string(),
        None => sanitize::clean_trunc(host, 100),
    }
}

const GROUP_PREFIXES: [&str; 7] = [
    "nearai-",
    "abliteration-",
    "rocco-",
    "mac-",
    "mlx-",
    "slotstream-",
    "omlx/",
];

fn is_version(t: &str) -> bool {
    !t.is_empty()
        && t.chars().all(|c| c.is_ascii_digit() || c == '.')
        && t.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// `38` -> `3.8`, `53` -> `5.3`: a run of two digits glued to a family name is major+minor.
fn dotted(d: &str) -> String {
    if d.len() == 2 && !d.contains('.') {
        format!("{}.{}", &d[..1], &d[1..])
    } else {
        d.to_string()
    }
}

/// One dash-separated piece of a model id, in display case. `first` is true for the leading token.
fn token(t: &str, first: bool) -> String {
    let lower = t.to_lowercase();
    let split = lower
        .find(|c: char| c.is_ascii_digit())
        .unwrap_or(lower.len());
    let (alpha, digits) = lower.split_at(split);
    let brand = match alpha {
        "qwen" => Some(("Qwen", false)),
        "glm" => Some(("GLM-", false)),
        "gemma" => Some(("Gemma ", false)),
        "llama" => Some(("Llama ", false)),
        "granite" => Some(("Granite ", false)),
        "kimi" => Some(("Kimi", false)),
        "mistral" => Some(("Mistral", false)),
        "internvl" => Some(("InternVL", false)),
        "whiterabbitneo" => Some(("WhiteRabbitNeo", false)),
        "whiterabbit" => Some(("WhiteRabbit", false)),
        "baronllm" => Some(("BaronLLM", false)),
        "secgpt" => Some(("SecGPT", false)),
        "qwq" => Some(("QwQ", false)),
        "gpt" => Some(("GPT", false)),
        "dots" => Some(("Dots", false)),
        "ocr" | "mtp" | "oss" | "vl" => None,
        _ => None,
    };
    if let Some((name, _)) = brand {
        if digits.is_empty() {
            // a bare `glm` stays `GLM` unless a version token follows (joined by the caller)
            return name.to_string();
        }
        // `qwen3vl` carries a trailing `vl`; `glm53` is two digits.
        let (num, tail) = match digits.find(|c: char| !c.is_ascii_digit() && c != '.') {
            Some(i) => digits.split_at(i),
            None => (digits, ""),
        };
        let num = if alpha == "qwen" || alpha == "glm" {
            dotted(num)
        } else {
            num.to_string()
        };
        let tail = if tail == "vl" {
            "-VL".to_string()
        } else {
            tail.to_string()
        };
        return format!("{name}{num}{tail}");
    }
    match lower.as_str() {
        "ocr" | "mtp" | "oss" | "vl" | "fp8" | "fp4" | "fp16" => return lower.to_uppercase(),
        _ => {}
    }
    // sizes: 27b, 0.6b, 72b; mixture shapes: a3b; engine tags: e2b, k2.6
    if lower.len() > 1
        && lower.ends_with('b')
        && lower[..lower.len() - 1]
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.')
        && lower.starts_with(|c: char| c.is_ascii_digit())
    {
        return lower.to_uppercase();
    }
    if (lower.starts_with('a') || lower.starts_with('e'))
        && lower.ends_with('b')
        && lower[1..lower.len() - 1]
            .chars()
            .all(|c| c.is_ascii_digit())
        && lower.len() > 2
    {
        return lower.to_uppercase();
    }
    if lower.starts_with('k') && lower[1..].starts_with(|c: char| c.is_ascii_digit()) {
        return lower.to_uppercase();
    }
    if is_version(&lower) {
        return lower;
    }
    if first {
        capitalize(&lower)
    } else {
        lower
    }
}

/// `claude-rocco-qwen3.8-27b` -> `Qwen3.8 27B`; `claude-abliteration-glm53-large` ->
/// `GLM-5.3 large`; `glm-5.2:cloud` -> `GLM-5.2`. The transport prefix (`claude-`) and the group
/// prefix go; a `:cloud` suffix goes; a context or quantisation tag trails after a middle dot.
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
    let (base, tag) = match s.split_once(':') {
        Some((b, t)) => (b, Some(t)),
        None => (s, None),
    };
    let tag = tag.filter(|t| *t != "cloud");
    let base = base.strip_suffix("-cloud").unwrap_or(base);
    let mut parts: Vec<String> = Vec::new();
    let mut trail: Vec<String> = Vec::new();
    for (i, t) in base.split('-').filter(|t| !t.is_empty()).enumerate() {
        let lower = t.to_lowercase();
        let ctx = lower.len() > 1
            && (lower.ends_with('m') || lower.ends_with('k'))
            && lower[..lower.len() - 1].chars().all(|c| c.is_ascii_digit())
            && i > 0;
        let quant = i > 0
            && lower.starts_with('q')
            && lower.len() <= 3
            && lower[1..].chars().all(|c| c.is_ascii_digit());
        if ctx {
            let u =
                lower[..lower.len() - 1].to_string() + if lower.ends_with('m') { "M" } else { "k" };
            trail.push(u);
        } else if quant {
            trail.push(lower.to_uppercase());
        } else {
            let tok = token(t, i == 0);
            // a bare version after a family name joins it: `glm` `5.2` -> `GLM-5.2`
            if is_version(&tok) && parts.last().is_some_and(|p| p.ends_with('-')) {
                let last = parts.pop().unwrap_or_default();
                parts.push(format!("{last}{tok}"));
            } else if tok == "A3B" || tok == "VL" || tok == "OSS" {
                if let Some(last) = parts.pop() {
                    parts.push(format!("{last}-{tok}"));
                } else {
                    parts.push(tok);
                }
            } else {
                parts.push(tok);
            }
        }
    }
    if let Some(t) = tag {
        let t = t.to_lowercase();
        if t.ends_with('b')
            && t[..t.len() - 1]
                .chars()
                .all(|c| c.is_ascii_digit() || c == '.')
            || (t.starts_with('e') && t.ends_with('b'))
        {
            parts.push(t.to_uppercase());
        } else {
            parts.push(t);
        }
    }
    if let Some(last) = parts.last_mut() {
        if last.ends_with('-') {
            last.pop();
        }
    }
    let mut out = parts.join(" ");
    if !trail.is_empty() {
        out.push_str(" \u{b7} ");
        out.push_str(&trail.join(" \u{b7} "));
    }
    out
}

/// A plan route's model as the catalogue spells it, in display form: `Opus 5.5 [1M]` ->
/// `Opus 5.5 · 1M`; `Sonnet (built-in alias)` -> `Sonnet · newest alias`;
/// `gpt-6-astra (effort high)` -> `gpt-6-astra · effort high`.
pub fn plan_model(model: &str) -> String {
    let mut m = model
        .replace("[1M]", "\u{b7} 1M")
        .replace("(built-in alias)", "(newest alias)");
    if let (Some(i), true) = (m.rfind(" ("), m.ends_with(')')) {
        let inner = m[i + 2..m.len() - 1].to_string();
        m = format!("{} \u{b7} {inner}", &m[..i]);
    }
    m.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The second line of a route row: where it runs and how it is reached.
pub fn where_note(kind: &str, where_: &str, billing: &str) -> String {
    // a model the agent sends to another endpoint: muster knows where, not how it is billed
    if billing == "unknown" {
        return format!("{where_} \u{b7} billing unknown");
    }
    if kind == "plan" {
        let provider = where_.strip_suffix(" plan").unwrap_or(where_);
        return format!("{provider} \u{b7} your plan");
    }
    if billing == "local" {
        return format!("{where_} \u{b7} local model");
    }
    format!("{where_} \u{b7} via the rocco gateway")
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

    /// Every id `rocco-agents catalog --json` returned on this machine on 2026-11-14.
    #[test]
    fn every_real_catalogue_id_reads_well() {
        let want = [
            (
                "claude-nearai-qwen3.8-27b-abliterated",
                "Qwen3.8 27B abliterated",
            ),
            ("claude-abliteration-base", "Base"),
            ("claude-abliteration-glm53-large", "GLM-5.3 large"),
            ("glm-5.2:cloud", "GLM-5.2"),
            ("kimi-k2.6:cloud", "Kimi K2.6"),
            ("claude-rocco-dots-ocr", "Dots OCR"),
            ("claude-rocco-gemma3", "Gemma 3"),
            ("claude-rocco-glm", "GLM"),
            ("claude-rocco-glm53-flash", "GLM-5.3 flash"),
            (
                "claude-rocco-glm53-flash-original",
                "GLM-5.3 flash original",
            ),
            ("claude-rocco-internvl", "InternVL"),
            ("claude-rocco-kimi", "Kimi"),
            ("claude-rocco-llama3.3", "Llama 3.3"),
            ("claude-rocco-mistral", "Mistral"),
            ("claude-rocco-qwen2.5", "Qwen2.5"),
            ("claude-rocco-qwen2.5-72b", "Qwen2.5 72B"),
            ("claude-rocco-qwen3", "Qwen3"),
            (
                "claude-rocco-qwen3.8-27b-uncensored-1m",
                "Qwen3.8 27B uncensored \u{b7} 1M",
            ),
            (
                "claude-rocco-qwen3.8-27b-uncensored-262k",
                "Qwen3.8 27B uncensored \u{b7} 262k",
            ),
            (
                "claude-rocco-qwen3.8-27b-uncensored-500k",
                "Qwen3.8 27B uncensored \u{b7} 500k",
            ),
            (
                "claude-rocco-qwen3.8-27b-uncensored-q4",
                "Qwen3.8 27B uncensored \u{b7} Q4",
            ),
            ("claude-rocco-qwen38-flash-next", "Qwen3.8 flash next"),
            (
                "claude-rocco-qwen38-flash-next-uncensored",
                "Qwen3.8 flash next uncensored",
            ),
            ("claude-rocco-qwen38-fp8", "Qwen3.8 FP8"),
            ("claude-rocco-qwen3vl", "Qwen3-VL"),
            ("claude-rocco-qwq", "QwQ"),
            ("claude-rocco-qwythos", "Qwythos"),
            ("claude-rocco-secgpt-pentest", "SecGPT pentest"),
            ("claude-rocco-whiterabbitneo-33b", "WhiteRabbitNeo 33B"),
            ("claude-rocco-whiterabbitneo-70b", "WhiteRabbitNeo 70B"),
            (
                "claude-mac-qwen3.8-27b-uncensored-q4",
                "Qwen3.8 27B uncensored \u{b7} Q4",
            ),
            ("claude-mlx-qwen3.6-35b-a3b-fast", "Qwen3.6 35B-A3B fast"),
            ("claude-mlx-qwen3.8-27b", "Qwen3.8 27B"),
            ("claude-mlx-qwen3.8-27b-mtp", "Qwen3.8 27B MTP"),
            ("claude-flint", "Flint"),
            ("claude-flint-fast", "Flint fast"),
            ("baronllm-tools", "BaronLLM tools"),
            ("gemma3:12b", "Gemma 3 12B"),
            ("gemma4", "Gemma 4"),
            ("gemma4:e2b", "Gemma 4 E2B"),
            ("gemma4:e4b", "Gemma 4 E4B"),
            ("gpt", "GPT"),
            ("gpt-oss:20b", "GPT-OSS 20B"),
            ("granite3.2-vision", "Granite 3.2 vision"),
            ("omlx/qwen3.6-35b-a3b-fast", "Qwen3.6 35B-A3B fast"),
            ("omlx/qwen3.8-27b-mtp", "Qwen3.8 27B MTP"),
            ("qwen3-vl:8b", "Qwen3-VL 8B"),
            ("qwen3:0.6b", "Qwen3 0.6B"),
            ("qwen3:1.7b", "Qwen3 1.7B"),
            ("rabbit", "Rabbit"),
            ("whiterabbit-33b", "WhiteRabbit 33B"),
            ("whiterabbitneo-2-70b", "WhiteRabbitNeo 2 70B"),
            ("whiterabbitneo-70b-tools", "WhiteRabbitNeo 70B tools"),
        ];
        for (id, label) in want {
            assert_eq!(model_name(id), label, "{id}");
        }
    }

    #[test]
    fn plan_models_read_like_the_design() {
        assert_eq!(plan_model("Opus 5.5 [1M]"), "Opus 5.5 \u{b7} 1M");
        assert_eq!(
            plan_model("Sonnet (built-in alias)"),
            "Sonnet \u{b7} newest alias"
        );
        assert_eq!(plan_model("Haiku 5.5"), "Haiku 5.5");
        assert_eq!(
            plan_model("gpt-6-astra (effort high)"),
            "gpt-6-astra \u{b7} effort high"
        );
        assert_eq!(
            where_note("plan", "Anthropic plan", "subscription"),
            "Anthropic \u{b7} your plan"
        );
        assert_eq!(
            where_note("gateway", "NEAR AI", "metered"),
            "NEAR AI \u{b7} via the rocco gateway"
        );
        assert_eq!(
            where_note("gateway", "this Mac", "local"),
            "this Mac \u{b7} local model"
        );
    }

    #[test]
    fn the_example_label() {
        assert_eq!(
            gateway_label(
                "Claude Code",
                "claude-rocco-qwen3.8-27b-uncensored-q4",
                "rocco"
            ),
            "Claude Code \u{b7} Qwen3.8 27B uncensored \u{b7} Q4 \u{b7} rocco"
        );
    }

    #[test]
    fn a_routed_model_is_never_called_claude() {
        let l = compose("Grok", "claude-sonnet-impostor", "this Mac", false);
        assert!(!l.to_lowercase().contains("claude"), "{l}");
        let real = compose("Claude Code", "Opus 5.5", "Anthropic plan", true);
        assert_eq!(real, "Claude Code \u{b7} Opus 5.5 \u{b7} Anthropic plan");
        let l = gateway_label("Qwen Code", "claude-mac-qwen3.8-27b-uncensored-q4", "Mac");
        assert_eq!(
            l,
            "Qwen Code \u{b7} Qwen3.8 27B uncensored \u{b7} Q4 \u{b7} this Mac"
        );
    }

    #[test]
    fn where_by_endpoint() {
        assert_eq!(
            where_of_endpoint("token-plan.ap-southeast-1.maas.aliyuncs.com"),
            "Alibaba Cloud"
        );
        assert_eq!(
            where_of_endpoint("dashscope-us.aliyuncs.com"),
            "Alibaba Cloud"
        );
        assert_eq!(where_of_endpoint("api.openai.com:443"), "OpenAI");
        // a look-alike is not the provider, and a loopback proxy is not called local
        assert_eq!(
            where_of_endpoint("aliyuncs.com.example"),
            "aliyuncs.com.example"
        );
        assert_eq!(where_of_endpoint("127.0.0.1:4110"), "127.0.0.1:4110");
        assert_eq!(
            where_of_endpoint(crate::catalogue::UNREADABLE_ENDPOINT),
            "an endpoint it names"
        );
        assert_eq!(
            where_note("plan", "Alibaba Cloud", "unknown"),
            "Alibaba Cloud \u{b7} billing unknown"
        );
    }

    #[test]
    fn where_by_group() {
        assert_eq!(where_of_group("NEAR"), "NEAR AI");
        assert_eq!(where_of_group("ablit"), "abliteration.ai");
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
