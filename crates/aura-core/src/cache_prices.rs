//! The ONE table of prompt-cache prices aura uses. The cache inspector (server and `aura cache`),
//! its simulator and the web view (which shows what the server computed) all price from here:
//! nothing else in aura holds a cache price or multiplier.
//!
//! Sources, read 2026-11-29 (UTC):
//! * Anthropic: <https://platform.claude.com/docs/en/about-claude/pricing> and
//!   <https://platform.claude.com/docs/en/build-with-claude/prompt-caching>. Per model: base input,
//!   5-minute cache writes (1.25x input), 1-hour cache writes (2x), cache hits and refreshes (0.1x;
//!   0.05x on Opus 5.5 and Sonnet 5.5; 0.025x on Fable and Mythos 5.1 and 5.2) and output. Haiku 5.5
//!   is priced by prompt length: a request over 100,000 input tokens (its cache reads and writes
//!   included) pays its second row. The 1.1x of US-only inference (`inference_geo`) is not applied.
//! * OpenAI: <https://developers.openai.com/api/docs/pricing> (Standard tier, "Short" context
//!   length) and <https://developers.openai.com/api/docs/guides/prompt-caching>: GPT-5.6 and later
//!   bill cache writes (the 30-minute default lifetime 1.25x input, the 12-hour one 2.5x) and read
//!   at 0.1x (0.05x on GPT-6.2 Astra and Sol). A long-context request costs more and is not in
//!   this table, so every OpenAI cost aura computes is labelled an estimate.
//! * Every other provider (Google, xAI, Moonshot, Alibaba, Zhipu, ...) and every model not listed:
//!   not priced. aura shows their token counts and no cost, and never applies Anthropic's (or any
//!   other provider's) multipliers to them.
//!
//! Prices are integers in micro-dollars per million tokens (= pico-dollars per token): every price
//! on those pages is a whole number of them, so a cost adds up exactly, as the agents' own do.

use serde::{Deserialize, Serialize};

/// When the prices of [`TABLE`] were read from the pages above (UTC).
pub const PRICES_ACCESSED: &str = "2026-11-29";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Anthropic,
    #[serde(rename = "openai")]
    OpenAi,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::OpenAi => "openai",
        }
    }

    /// The pages the provider's rows were read from: (prices, caching rules).
    pub fn sources(self) -> (&'static str, &'static str) {
        match self {
            Provider::Anthropic => (
                "https://platform.claude.com/docs/en/about-claude/pricing",
                "https://platform.claude.com/docs/en/build-with-claude/prompt-caching",
            ),
            Provider::OpenAi => (
                "https://developers.openai.com/api/docs/pricing",
                "https://developers.openai.com/api/docs/guides/prompt-caching",
            ),
        }
    }

    /// The lifetimes the two write prices buy, in seconds: (short, long). Anthropic: 5 minutes and
    /// 1 hour (a read refreshes an entry for its own lifetime); OpenAI (GPT-5.6 and later): 30
    /// minutes (the default) and 12 hours (minimum lifetimes).
    pub fn ttls(self) -> (u64, u64) {
        match self {
            Provider::Anthropic => (300, 3_600),
            Provider::OpenAi => (1_800, 43_200),
        }
    }

    /// Whether the agent reports which lifetime its writes bought. Anthropic splits every write
    /// into its 5-minute and 1-hour parts; Codex reports no lifetime, so an OpenAI write is priced
    /// at the default (short) lifetime and labelled an estimate.
    pub fn reports_ttl(self) -> bool {
        matches!(self, Provider::Anthropic)
    }

    /// Every cost of this provider is an estimate (OpenAI: long-context rates are not in the table).
    pub fn always_estimated(self) -> bool {
        matches!(self, Provider::OpenAi)
    }
}

/// One price row, in micro-dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rates {
    /// Uncached input.
    pub input: u64,
    /// Cache writes with the provider's short lifetime (Anthropic 5 minutes, OpenAI 30 minutes).
    pub write_short: u64,
    /// Cache writes with the long lifetime (Anthropic 1 hour, OpenAI 12 hours).
    pub write_long: u64,
    /// Cache reads (Anthropic: hits and refreshes).
    pub cache_read: u64,
    pub output: u64,
}

/// One model of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelRow {
    pub provider: Provider,
    /// The model's id, as [`model_key`] spells it.
    pub model: &'static str,
    pub rates: Rates,
    /// A request whose prompt (all of its input tokens, cache reads and writes included) is over
    /// this many tokens pays these rates instead (Haiku 5.5).
    pub long_prompt: Option<(u64, Rates)>,
}

const fn rates(
    input: u64,
    write_short: u64,
    write_long: u64,
    cache_read: u64,
    output: u64,
) -> Rates {
    Rates {
        input,
        write_short,
        write_long,
        cache_read,
        output,
    }
}

const fn anthropic(model: &'static str, rates: Rates) -> ModelRow {
    ModelRow {
        provider: Provider::Anthropic,
        model,
        rates,
        long_prompt: None,
    }
}

const fn openai(model: &'static str, rates: Rates) -> ModelRow {
    ModelRow {
        provider: Provider::OpenAi,
        model,
        rates,
        long_prompt: None,
    }
}

// Columns: input, short write, long write, cache read, output; $1 = 1_000_000.
const OPUS_45_TO_5: Rates = rates(5_000_000, 6_250_000, 10_000_000, 500_000, 25_000_000);
const OPUS_4_AND_41: Rates = rates(15_000_000, 18_750_000, 30_000_000, 1_500_000, 75_000_000);
const SONNET_4X: Rates = rates(3_000_000, 3_750_000, 6_000_000, 300_000, 15_000_000);
const FABLE_MYTHOS_52: Rates = rates(8_000_000, 10_000_000, 16_000_000, 200_000, 40_000_000);
const FABLE_MYTHOS_51: Rates = rates(10_000_000, 12_500_000, 20_000_000, 250_000, 50_000_000);
const FABLE_MYTHOS_5: Rates = rates(10_000_000, 12_500_000, 20_000_000, 1_000_000, 50_000_000);

/// Every priced model (see the module's sources).
pub const TABLE: &[ModelRow] = &[
    anthropic("claude-fable-5-2", FABLE_MYTHOS_52),
    anthropic("claude-mythos-5-2", FABLE_MYTHOS_52),
    anthropic(
        "claude-opus-5-5",
        rates(4_000_000, 5_000_000, 8_000_000, 200_000, 20_000_000),
    ),
    anthropic(
        "claude-sonnet-5-5",
        rates(2_000_000, 2_500_000, 4_000_000, 100_000, 10_000_000),
    ),
    ModelRow {
        provider: Provider::Anthropic,
        model: "claude-haiku-5-5",
        rates: rates(100_000, 125_000, 200_000, 10_000, 500_000),
        long_prompt: Some((
            100_000,
            rates(500_000, 625_000, 1_000_000, 50_000, 2_500_000),
        )),
    },
    anthropic("claude-fable-5-1", FABLE_MYTHOS_51),
    anthropic("claude-mythos-5-1", FABLE_MYTHOS_51),
    anthropic("claude-fable-5", FABLE_MYTHOS_5),
    anthropic("claude-mythos-5", FABLE_MYTHOS_5),
    anthropic("claude-opus-5", OPUS_45_TO_5),
    anthropic("claude-opus-4-8", OPUS_45_TO_5),
    anthropic("claude-opus-4-7", OPUS_45_TO_5),
    anthropic("claude-opus-4-6", OPUS_45_TO_5),
    anthropic("claude-opus-4-5", OPUS_45_TO_5),
    anthropic("claude-opus-4-1", OPUS_4_AND_41),
    anthropic("claude-opus-4", OPUS_4_AND_41),
    anthropic(
        "claude-sonnet-5",
        rates(2_000_000, 2_500_000, 4_000_000, 200_000, 10_000_000),
    ),
    anthropic("claude-sonnet-4-6", SONNET_4X),
    anthropic("claude-sonnet-4-5", SONNET_4X),
    anthropic("claude-sonnet-4", SONNET_4X),
    anthropic(
        "claude-haiku-4-5",
        rates(1_000_000, 1_250_000, 2_000_000, 100_000, 5_000_000),
    ),
    openai(
        "gpt-6.2-astra",
        rates(8_000_000, 10_000_000, 20_000_000, 400_000, 40_000_000),
    ),
    openai(
        "gpt-6.2-sol",
        rates(2_000_000, 2_500_000, 5_000_000, 100_000, 10_000_000),
    ),
    openai(
        "gpt-6-astra",
        rates(10_000_000, 12_500_000, 25_000_000, 1_000_000, 50_000_000),
    ),
    openai(
        "gpt-6.1-sol",
        rates(2_000_000, 2_500_000, 5_000_000, 100_000, 10_000_000),
    ),
];

/// The table's spelling of a model id as an agent or a route names it: lowercase, without a
/// provider prefix (`anthropic/`, `us.anthropic.`, `openai/`), a context suffix (`[1m]`), a
/// Bedrock version (`-v1:0`) or a date (`-20250929`, `@20250929`, `-2026-10-01`), with Claude's
/// dotted versions dashed (`claude-opus-4.8`) and `-0` minors dropped (`claude-sonnet-4-0`).
pub fn model_key(model: &str) -> String {
    let mut m = model.trim().to_ascii_lowercase();
    if let Some(i) = m.find('[') {
        m.truncate(i);
    }
    if let Some(i) = m.rfind('/') {
        m = m[i + 1..].to_string();
    }
    if let Some(i) = m.find("claude-") {
        m = m[i..].to_string();
    }
    if let Some(i) = m.find('@') {
        m.truncate(i);
    }
    // a Bedrock version: `-v1:0`, `-v2`
    if let Some(i) = m.rfind("-v") {
        if m[i + 2..].chars().all(|c| c.is_ascii_digit() || c == ':') && m.len() > i + 2 {
            m.truncate(i);
        }
    }
    // a date: `-20250929` or `-2026-10-01`
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    if let Some(i) = m.rfind('-') {
        if m.len() - i == 9 && digits(&m[i + 1..]) {
            m.truncate(i);
        }
    }
    if m.len() > 11 {
        let tail = &m[m.len() - 11..];
        let b = tail.as_bytes();
        if b[0] == b'-'
            && b[5] == b'-'
            && b[8] == b'-'
            && digits(&tail[1..5])
            && digits(&tail[6..8])
            && digits(&tail[9..])
        {
            m.truncate(m.len() - 11);
        }
    }
    if m.starts_with("claude-") {
        m = m.replace('.', "-");
        if let Some(stripped) = m.strip_suffix("-0") {
            m = stripped.to_string();
        }
    }
    m
}

/// The row of `model`, if the table prices it.
pub fn lookup(model: &str) -> Option<&'static ModelRow> {
    let key = model_key(model);
    TABLE.iter().find(|r| r.model == key)
}

/// The tokens of one request, by how they are billed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Billed {
    pub uncached: u64,
    pub cache_read: u64,
    pub write_short: u64,
    pub write_long: u64,
    pub output: u64,
}

impl Billed {
    /// The request's prompt: all of its input tokens, cache reads and writes included.
    pub fn prompt(&self) -> u64 {
        self.uncached
            .saturating_add(self.cache_read)
            .saturating_add(self.write_short)
            .saturating_add(self.write_long)
    }
}

impl ModelRow {
    /// The rates a request with a `prompt`-token prompt pays (see [`ModelRow::long_prompt`]).
    pub fn rates_for(&self, prompt: u64) -> Rates {
        match self.long_prompt {
            Some((over, long)) if prompt > over => long,
            _ => self.rates,
        }
    }

    /// What ONE request of these tokens costs, in pico-dollars (its prompt picks the rates).
    pub fn cost_pico(&self, t: &Billed) -> u128 {
        let r = self.rates_for(t.prompt());
        let p = |n: u64, rate: u64| n as u128 * rate as u128;
        p(t.uncached, r.input)
            + p(t.cache_read, r.cache_read)
            + p(t.write_short, r.write_short)
            + p(t.write_long, r.write_long)
            + p(t.output, r.output)
    }
}

/// Pico-dollars as dollars.
pub fn usd_of(pico: u128) -> f64 {
    pico as f64 / 1e12
}

/// What the inspector says about the prices it used (in $ per million tokens), so the reader sees
/// the basis of every cost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceInfo {
    /// The model the session reported (`None`: none was named).
    pub model: Option<String>,
    /// The table row it matched (`None`: not priced).
    pub priced_as: Option<String>,
    pub provider: Option<Provider>,
    pub input_per_mtok: Option<f64>,
    pub cache_read_per_mtok: Option<f64>,
    pub write_short_per_mtok: Option<f64>,
    pub write_long_per_mtok: Option<f64>,
    /// The lifetimes the two write prices buy, in seconds.
    pub short_ttl_seconds: Option<u64>,
    pub long_ttl_seconds: Option<u64>,
    /// The pages the prices come from, and when they were read.
    pub sources: Vec<String>,
    pub accessed: Option<String>,
    /// Why there is no price, or what the prices leave out.
    pub note: Option<String>,
}

fn per_mtok(micro: u64) -> f64 {
    micro as f64 / 1e6
}

impl PriceInfo {
    /// The prices of `model` from the table (or why there are none).
    pub fn of(model: Option<&str>) -> PriceInfo {
        let row = model.and_then(lookup);
        let mut info = PriceInfo {
            model: model.map(str::to_string),
            priced_as: None,
            provider: None,
            input_per_mtok: None,
            cache_read_per_mtok: None,
            write_short_per_mtok: None,
            write_long_per_mtok: None,
            short_ttl_seconds: None,
            long_ttl_seconds: None,
            sources: Vec::new(),
            accessed: None,
            note: None,
        };
        let Some(row) = row else {
            info.note = Some(match model {
                None => "no model was reported: no prices".to_string(),
                Some(m) => format!(
                    "{} is not in aura's price table: its cache tokens are shown, not priced",
                    crate::sanitize::clean_trunc(m, 64)
                ),
            });
            return info;
        };
        let (short, long) = row.provider.ttls();
        let (prices, caching) = row.provider.sources();
        info.priced_as = Some(row.model.to_string());
        info.provider = Some(row.provider);
        info.input_per_mtok = Some(per_mtok(row.rates.input));
        info.cache_read_per_mtok = Some(per_mtok(row.rates.cache_read));
        info.write_short_per_mtok = Some(per_mtok(row.rates.write_short));
        info.write_long_per_mtok = Some(per_mtok(row.rates.write_long));
        info.short_ttl_seconds = Some(short);
        info.long_ttl_seconds = Some(long);
        info.sources = vec![prices.to_string(), caching.to_string()];
        info.accessed = Some(PRICES_ACCESSED.to_string());
        info.note = match (row.provider, row.long_prompt) {
            (_, Some((over, r))) => Some(format!(
                "a request over {over} prompt tokens pays ${}/MTok input, ${}/MTok cache reads",
                per_mtok(r.input),
                per_mtok(r.cache_read)
            )),
            (Provider::OpenAi, None) => Some(
                "OpenAI short-context rates: a long-context request costs more, so these costs are estimates"
                    .to_string(),
            ),
            _ => None,
        };
        info
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Claude Code's own `total_cost_usd` for four real turns of claude-sonnet-5 (claude 2.1.332, a
    /// subscription account, 2026-11-28), every write with the one-hour TTL: the table gives the
    /// same dollars to the last digit.
    #[test]
    fn sonnet_5_reproduces_claude_codes_reported_cost() {
        let row = lookup("claude-sonnet-5").expect("priced");
        // (input, 1h writes, cache reads, output, reported cost in 1e-7 dollars)
        for (uncached, write_long, cache_read, output, reported) in [
            (2, 36_939, 16_484, 4, 1_510_968u128),
            (26, 73_931, 1_002_892, 3_952, 5_358_744),
            (8, 1_479, 369_794, 706, 869_508),
            (4, 705, 186_862, 561, 458_104),
        ] {
            let t = Billed {
                uncached,
                cache_read,
                write_short: 0,
                write_long,
                output,
            };
            // 1e-7 dollars = 100,000 pico-dollars
            assert_eq!(row.cost_pico(&t), reported * 100_000, "{t:?}");
            assert!((usd_of(row.cost_pico(&t)) - reported as f64 / 1e7).abs() < 1e-12);
        }
    }

    #[test]
    fn the_multipliers_are_the_pages_ones() {
        let m = |model: &str| {
            let r = lookup(model).unwrap().rates;
            (
                r.write_short as f64 / r.input as f64,
                r.write_long as f64 / r.input as f64,
                r.cache_read as f64 / r.input as f64,
            )
        };
        assert_eq!(m("claude-sonnet-5"), (1.25, 2.0, 0.1));
        assert_eq!(m("claude-haiku-4-5"), (1.25, 2.0, 0.1));
        // the two current models that read at 0.05x, and Fable 5.2 at 0.025x
        assert_eq!(m("claude-opus-5-5"), (1.25, 2.0, 0.05));
        assert_eq!(m("claude-sonnet-5-5"), (1.25, 2.0, 0.05));
        assert_eq!(m("claude-fable-5-2"), (1.25, 2.0, 0.025));
        // OpenAI: 30-minute writes 1.25x, 12-hour 2.5x; GPT-6.2 Astra reads at 0.05x
        assert_eq!(m("gpt-6.2-astra"), (1.25, 2.5, 0.05));
        assert_eq!(m("gpt-6-astra"), (1.25, 2.5, 0.1));
    }

    #[test]
    fn haiku_5_5_pays_its_second_row_over_100k_prompt_tokens() {
        let row = lookup("claude-haiku-5-5").unwrap();
        let at = |read: u64| Billed {
            uncached: 0,
            cache_read: read,
            ..Billed::default()
        };
        assert_eq!(row.cost_pico(&at(100_000)), 100_000 * 10_000);
        assert_eq!(row.cost_pico(&at(100_001)), 100_001 * 50_000);
    }

    #[test]
    fn model_ids_are_matched_as_agents_and_routes_spell_them() {
        let key = |m: &str| lookup(m).map(|r| r.model);
        assert_eq!(key("claude-opus-5-5[1m]"), Some("claude-opus-5-5"));
        assert_eq!(key("claude-haiku-5-5"), Some("claude-haiku-5-5"));
        assert_eq!(key("claude-sonnet-4-5-20250929"), Some("claude-sonnet-4-5"));
        assert_eq!(
            key("us.anthropic.claude-sonnet-4-5-20250929-v1:0"),
            Some("claude-sonnet-4-5")
        );
        assert_eq!(key("claude-opus-4@20250514"), Some("claude-opus-4"));
        assert_eq!(key("claude-sonnet-4-0"), Some("claude-sonnet-4"));
        assert_eq!(key("claude-opus-4.8"), Some("claude-opus-4-8"));
        assert_eq!(key("anthropic/claude-sonnet-5"), Some("claude-sonnet-5"));
        assert_eq!(key("claude-opus-4"), Some("claude-opus-4"));
        assert_eq!(key("claude-opus-4-8"), Some("claude-opus-4-8"));
        assert_eq!(key("gpt-6.2-astra"), Some("gpt-6.2-astra"));
        assert_eq!(
            key("openai/gpt-6.2-astra-2026-10-01"),
            Some("gpt-6.2-astra")
        );
        // not priced: an alias, another provider, an unknown model
        for m in [
            "sonnet",
            "gemini-4-neon-high",
            "grok-4.7",
            "glm-5.2",
            "",
            "claude-3-5-sonnet",
        ] {
            assert_eq!(key(m), None, "{m}");
        }
    }

    #[test]
    fn price_info_says_where_the_prices_come_from_or_why_there_are_none() {
        let p = PriceInfo::of(Some("claude-sonnet-5"));
        assert_eq!(p.priced_as.as_deref(), Some("claude-sonnet-5"));
        assert_eq!(
            (
                p.input_per_mtok,
                p.write_long_per_mtok,
                p.cache_read_per_mtok
            ),
            (Some(2.0), Some(4.0), Some(0.2))
        );
        assert_eq!(
            (p.short_ttl_seconds, p.long_ttl_seconds),
            (Some(300), Some(3600))
        );
        assert!(p.sources[0].starts_with("https://platform.claude.com/"));
        assert_eq!(p.accessed.as_deref(), Some(PRICES_ACCESSED));
        let none = PriceInfo::of(Some("gemini-4-neon-high"));
        assert_eq!((none.priced_as.clone(), none.input_per_mtok), (None, None));
        assert!(none.note.unwrap().contains("not in aura's price table"));
        assert!(PriceInfo::of(Some("gpt-6.2-astra"))
            .note
            .unwrap()
            .contains("estimates"));
    }
}
