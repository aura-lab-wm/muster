//! Provider ids and display names. The meter, the gateway groups and muster's own rows each spell
//! a provider differently (`nearai`, `NEAR`, `near`); this maps every spelling to one canonical
//! id and one display name, so a breakdown never lists the same provider twice.

/// The canonical id of a provider spelling. Unknown spellings come back lowercased and trimmed.
pub fn canonical_id(raw: &str) -> String {
    let l = raw.trim().to_lowercase();
    match l.as_str() {
        "nearai" | "near" | "near ai" | "near-ai" => "nearai",
        "abliteration" | "ablit" | "abliteration.ai" => "abliteration",
        "ollama-cloud" | "ollama cloud" | "ollama" => "ollama-cloud",
        "openrouter" | "open-router" => "openrouter",
        "anthropic" | "claude" | "dsh" => "anthropic",
        "openai" | "codex" => "openai",
        "xai" | "grok" => "xai",
        "google" | "gemini" | "agy" => "google",
        "alibaba" | "qwen" => "alibaba",
        "moonshot" | "kimi" => "moonshot",
        "github" | "copilot" => "github",
        // Muse runs on the operator's Meta plan (its manifest's `plan_where`)
        "meta" | "muse" => "meta",
        "rocco" | "rocco-gateway" => "rocco",
        "mac" | "mlx" | "mac mlx" | "mac ollama" => "mac",
        other => return other.to_string(),
    }
    .to_string()
}

/// What the UI and the CLI show for a provider.
pub fn display_name(raw: &str) -> String {
    match canonical_id(raw).as_str() {
        "nearai" => "NEAR AI".into(),
        "abliteration" => "abliteration.ai".into(),
        "ollama-cloud" => "Ollama cloud".into(),
        "openrouter" => "OpenRouter".into(),
        "anthropic" => "Anthropic".into(),
        "openai" => "OpenAI".into(),
        "xai" => "xAI".into(),
        "google" => "Google".into(),
        "alibaba" => "Alibaba".into(),
        "moonshot" => "Moonshot".into(),
        "github" => "GitHub".into(),
        "meta" => "Meta".into(),
        "rocco" => "rocco".into(),
        "mac" => "This Mac".into(),
        _ => raw.trim().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_of_a_provider_maps_to_one_id() {
        for s in ["nearai", "NEAR", "near", "NEAR AI"] {
            assert_eq!(canonical_id(s), "nearai");
        }
        for s in ["abliteration", "ablit", "abliteration.ai"] {
            assert_eq!(canonical_id(s), "abliteration");
        }
        assert_eq!(canonical_id("Ollama cloud"), "ollama-cloud");
        assert_eq!(canonical_id("ollama-cloud"), "ollama-cloud");
        assert_eq!(canonical_id("Anthropic"), "anthropic");
    }

    #[test]
    fn display_names_are_the_ones_the_operator_reads() {
        assert_eq!(display_name("nearai"), "NEAR AI");
        assert_eq!(display_name("abliteration"), "abliteration.ai");
        assert_eq!(display_name("anthropic"), "Anthropic");
        assert_eq!(display_name("openrouter"), "OpenRouter");
        assert_eq!(display_name("ollama-cloud"), "Ollama cloud");
        assert_eq!(display_name("claude"), "Anthropic");
        assert_eq!(display_name("muse"), "Meta");
        assert_eq!(canonical_id("Meta"), "meta");
    }

    #[test]
    fn an_unknown_provider_keeps_its_own_name() {
        assert_eq!(display_name(" Acme "), "Acme");
        assert_eq!(canonical_id(" Acme "), "acme");
    }
}
