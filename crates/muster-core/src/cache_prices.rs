//! The ONE table of prompt-cache prices muster uses. The cache inspector (server and `muster cache`),
//! its simulator and the web view (which shows what the server computed) all price from here:
//! nothing else in muster holds a cache price or multiplier.
//!
//! Sources, read 2026-11-29 (UTC):
//! * Anthropic: <https://platform.claude.com/docs/en/about-claude/pricing> and
//!   <https://platform.claude.com/docs/en/build-with-claude/prompt-caching>. Per model: base input,
//!   5-minute cache writes (1.25x input), 1-hour cache writes (2x), cache hits and refreshes (0.1x;
//!   0.05x on Opus 5.5 and Sonnet 5.5; 0.025x on Fable and Mythos 5.1 and 5.2) and output. Haiku 5.5
//!   is priced by prompt length: a request over 100,000 input tokens (its cache reads and writes
//!   included) pays its second row. The 1.1x of US-only inference (`inference_geo`) is not applied.
//! * OpenAI: <https://developers.openai.com/api/docs/pricing> (Standard tier, short and long
//!   context) and <https://developers.openai.com/api/docs/guides/prompt-caching>: GPT-5.6 and
//!   later bill cache writes (the 30-minute default lifetime 1.25x input, the 12-hour one 2.5x) and
//!   read at 0.1x (0.05x on GPT-6.2 Astra and Sol). The page lists a second, long-context row per
//!   model. It states the threshold (short: up to 272K input tokens) only in a note under its
//!   Ultrafast table; the Standard table is taken to use it too (unverified), and Codex's context
//!   count includes its output, so every OpenAI cost muster computes is labelled an estimate.
//! * Google (Gemini): <https://ai.google.dev/gemini-api/docs/pricing>, paid tier, Standard. The
//!   page lists one "context caching price" per model (a read), says "implicit caching only" for
//!   the Gemini 4 models and names no write price: a cache write costs the input rate (no
//!   premium) and the agent (agy) reports none. Gemini 3.8 Flash also lists an hourly storage
//!   price; that is for explicit caching, which these agents do not use, and is not recorded. The
//!   page announces new prices for Gemini 4 Carbon and Argon from 2026-12-01 and for Gemini 3.8
//!   Flash from 2027-01-01: the table holds both, see [`ModelRow::from`].
//! * xAI (Grok): <https://docs.x.ai/developers/pricing> and
//!   <https://docs.x.ai/developers/advanced-api-usage/prompt-caching>. Caching is automatic and
//!   billed as "cached input"; the pages name no write price (a write costs the input rate) and
//!   no lifetime (entries "can be evicted at any time"). A prompt of 200k tokens or more pays the
//!   page's second row for all of its tokens.
//! * Every other provider (Moonshot, Alibaba, Zhipu, ...) and every model not listed: not priced.
//!   muster shows their token counts and no cost, and never applies Anthropic's (or any other
//!   provider's) multipliers to them.
//!
//! A model whose price changes on a known date has one row per period, each with the day it starts
//! (UTC; the pages give no time zone). A call is priced by the row in force on the day it was made
//! ([`lookup_at`], from the call's own timestamp). A caller with no call time ([`lookup`], the
//! simulator) prices as of today's date, and says so.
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
    Google,
    Xai,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::OpenAi => "openai",
            Provider::Google => "google",
            Provider::Xai => "xai",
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
            // the pricing page also carries the caching statement ("implicit caching only")
            Provider::Google => (
                "https://ai.google.dev/gemini-api/docs/pricing",
                "https://ai.google.dev/gemini-api/docs/pricing",
            ),
            Provider::Xai => (
                "https://docs.x.ai/developers/pricing",
                "https://docs.x.ai/developers/advanced-api-usage/prompt-caching",
            ),
        }
    }

    /// The lifetimes the two write prices buy, in seconds: (short, long). Anthropic: 5 minutes and
    /// 1 hour (a read refreshes an entry for its own lifetime); OpenAI (GPT-5.6 and later): 30
    /// minutes (the default) and 12 hours (minimum lifetimes). Google and xAI state none (their
    /// caching is automatic and a write has no price of its own): `(0, 0)`, see
    /// [`Provider::lifetimes_stated`].
    pub fn ttls(self) -> (u64, u64) {
        match self {
            Provider::Anthropic => (300, 3_600),
            Provider::OpenAi => (1_800, 43_200),
            Provider::Google | Provider::Xai => (0, 0),
        }
    }

    /// Whether the provider prices cache writes by a lifetime. If not, a write costs the input
    /// rate and which lifetime it bought does not matter.
    pub fn lifetimes_stated(self) -> bool {
        !matches!(self, Provider::Google | Provider::Xai)
    }

    /// Whether the agent reports which lifetime its writes bought. Anthropic splits every write
    /// into its 5-minute and 1-hour parts; Codex reports no lifetime, so an OpenAI write is priced
    /// at the default (short) lifetime and labelled an estimate.
    pub fn reports_ttl(self) -> bool {
        matches!(self, Provider::Anthropic)
    }

    /// Every cost of this provider is an estimate (OpenAI: the long-context threshold of the Standard
    /// table is not stated, and Codex's context count includes its output).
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
    /// this many tokens pays these rates instead (Haiku 5.5, Grok, the OpenAI models).
    pub long_prompt: Option<(u64, Rates)>,
    /// The first day these rates apply (UTC, `YYYY-MM-DD`; [`SINCE_EVER`]: no earlier price is
    /// stated). A model that changes price has one row per period.
    pub from: &'static str,
}

/// [`ModelRow::from`] of a row whose start the page does not state.
pub const SINCE_EVER: &str = "0000-01-01";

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
        from: SINCE_EVER,
    }
}

/// An OpenAI row: the short-context rates and the long-context ones above 272K prompt tokens.
const fn openai(model: &'static str, rates: Rates, long: Rates) -> ModelRow {
    ModelRow {
        provider: Provider::OpenAi,
        model,
        rates,
        long_prompt: Some((OPENAI_LONG_OVER, long)),
        from: SINCE_EVER,
    }
}

/// A Google row: a cache write costs the input rate (no write price on the page), `cache_read` is
/// the page's "context caching price".
const fn google(
    model: &'static str,
    from: &'static str,
    input: u64,
    cache_read: u64,
    output: u64,
) -> ModelRow {
    ModelRow {
        provider: Provider::Google,
        model,
        rates: rates(input, input, input, cache_read, output),
        long_prompt: None,
        from,
    }
}

/// An xAI row: a cache write costs the input rate (no write price on the page). The page's
/// second row ("200k prompt tokens or more") is `long`.
const fn xai(model: &'static str, normal: Rates, long: Rates) -> ModelRow {
    ModelRow {
        provider: Provider::Xai,
        model,
        rates: normal,
        long_prompt: Some((XAI_LONG_OVER, long)),
        from: SINCE_EVER,
    }
}

/// OpenAI: "Long context: >272K input tokens" (a note under the Ultrafast table of the pricing
/// page; the Standard table names no threshold).
const OPENAI_LONG_OVER: u64 = 272_000;
/// xAI: the page's rows are "< 200k prompt tokens" and ">= 200k prompt tokens"; `long_prompt`
/// applies above the number, so one under 200,000 puts a 200,000-token prompt in the long row.
const XAI_LONG_OVER: u64 = 199_999;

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
        from: SINCE_EVER,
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
    // OpenAI, Standard tier (https://developers.openai.com/api/docs/pricing, read 2026-11-29).
    // Columns of the page: short input, 30m write, 12h write, cached input, output; then the same
    // for the long-context row. gpt-6.2-astra, short: "$8.00 | $40.00 | $0.40 | $10.00 | $20.00"
    // (input, output, cached, 30m, 12h), long: "$16.00 | $60.00 | $0.80 | $20.00 | $40.00".
    openai(
        "gpt-6.2-astra",
        rates(8_000_000, 10_000_000, 20_000_000, 400_000, 40_000_000),
        rates(16_000_000, 20_000_000, 40_000_000, 800_000, 60_000_000),
    ),
    // gpt-6.2-sol, short "$2.00 | $10.00 | $0.10 | $2.50 | $5.00", long "$4.00 | $15.00 | $0.20 | $5.00 | $10.00"
    openai(
        "gpt-6.2-sol",
        rates(2_000_000, 2_500_000, 5_000_000, 100_000, 10_000_000),
        rates(4_000_000, 5_000_000, 10_000_000, 200_000, 15_000_000),
    ),
    // gpt-6-astra, short "$10.00 | $50.00 | $1.00 | $12.50 | $25.00", long "$20.00 | $75.00 | $2.00 | $25.00 | $50.00"
    openai(
        "gpt-6-astra",
        rates(10_000_000, 12_500_000, 25_000_000, 1_000_000, 50_000_000),
        rates(20_000_000, 25_000_000, 50_000_000, 2_000_000, 75_000_000),
    ),
    // gpt-6.1-sol, short "$2.00 | $10.00 | $0.10 | $2.50 | $5.00", long "$4.00 | $15.00 | $0.20 | $5.00 | $10.00"
    openai(
        "gpt-6.1-sol",
        rates(2_000_000, 2_500_000, 5_000_000, 100_000, 10_000_000),
        rates(4_000_000, 5_000_000, 10_000_000, 200_000, 15_000_000),
    ),
    // Google, paid tier, Standard (https://ai.google.dev/gemini-api/docs/pricing, read 2026-11-29).
    // Gemini 4 Carbon and Argon: "Input price: $2.00 through November 30, 2026. $4.00 starting
    // December 1, 2026." / "Output price: $10.00 ... $20.00" / "Context caching price: $0.10 ...
    // $0.20. Implicit caching only (explicit caching is not supported)."
    google(
        "gemini-4-carbon",
        SINCE_EVER,
        2_000_000,
        100_000,
        10_000_000,
    ),
    google(
        "gemini-4-carbon",
        "2026-12-01",
        4_000_000,
        200_000,
        20_000_000,
    ),
    google("gemini-4-argon", SINCE_EVER, 2_000_000, 100_000, 10_000_000),
    google(
        "gemini-4-argon",
        "2026-12-01",
        4_000_000,
        200_000,
        20_000_000,
    ),
    // Gemini 4 Neon: "Input price $3.00", "Output price $15.00", "Context caching price $0.15.
    // Implicit caching only", no date.
    google("gemini-4-neon", SINCE_EVER, 3_000_000, 150_000, 15_000_000),
    // Gemini 4 Hydrogen: "$1.50", "$7.50", "$0.075. Implicit caching only"; the free tier is free
    // of charge and is not priced here.
    google(
        "gemini-4-hydrogen",
        SINCE_EVER,
        1_500_000,
        75_000,
        7_500_000,
    ),
    // Gemini 3.8 Flash: "Input price $0.75 through December 31, 2026. $1.50 starting January 1,
    // 2027." / "Output price $3.75 ... $7.50" / "Context caching price $0.075 ... $0.15" (and an
    // hourly storage price, for explicit caching: not recorded).
    google("gemini-3.8-flash", SINCE_EVER, 750_000, 75_000, 3_750_000),
    google(
        "gemini-3.8-flash",
        "2027-01-01",
        1_500_000,
        150_000,
        7_500_000,
    ),
    // xAI (https://docs.x.ai/developers/pricing, read 2026-11-29), columns input | cached input |
    // output. "grok-4.7 (< 200k prompt tokens) | 500k | $2.00 | $0.50 | $6.00" and
    // "grok-4.7 (>= 200k prompt tokens) | 500k | $4.00 | $1.00 | $12.00"; grok-4.6 has the same two
    // rows. (grok-4.7-build-fast, the Grok Build route, is not on the page under that name: not priced.)
    xai(
        "grok-4.7",
        rates(2_000_000, 2_000_000, 2_000_000, 500_000, 6_000_000),
        rates(4_000_000, 4_000_000, 4_000_000, 1_000_000, 12_000_000),
    ),
    xai(
        "grok-4.6",
        rates(2_000_000, 2_000_000, 2_000_000, 500_000, 6_000_000),
        rates(4_000_000, 4_000_000, 4_000_000, 1_000_000, 12_000_000),
    ),
];

/// The table's spelling of a model id as an agent or a route names it: lowercase, without a
/// provider prefix (`anthropic/`, `us.anthropic.`, `openai/`), a context suffix (`[1m]`), a
/// Bedrock version (`-v1:0`) or a date (`-20250929`, `@20250929`, `-2026-10-01`), with Claude's
/// dotted versions dashed (`claude-opus-4.8`) and `-0` minors dropped (`claude-sonnet-4-0`), and
/// without the thought level agy appends to a Gemini route (`gemini-4-neon-high`: the level is a
/// setting of the model, not another model, and the pricing page has one row for both).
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
    if m.starts_with("gemini-") {
        for level in ["-low", "-medium", "-high"] {
            if let Some(stripped) = m.strip_suffix(level) {
                m = stripped.to_string();
                break;
            }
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

/// The first day of a [`ModelRow::from`] as days since 1970-01-01 (`0000-01-01` and malformed
/// dates are the earliest, so a typo cannot hide a row; a test checks every row's date).
fn day_number(date: &str) -> i64 {
    let n = |a: usize, z: usize| date.get(a..z).and_then(|t| t.parse::<i64>().ok());
    match (n(0, 4), n(5, 7), n(8, 10)) {
        (Some(y), Some(m), Some(d)) if date.len() == 10 => crate::clock::days_from_civil(y, m, d),
        _ => i64::MIN,
    }
}

const DAY_MS: u64 = 86_400_000;

/// A call time is an epoch time in milliseconds, not a relative one (earlier than 2001 is taken
/// as relative and ignored).
const MIN_EPOCH_MS: u64 = 1_000_000_000_000;

fn today_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The row of `model` in force when a call was made at `at_ms` (epoch milliseconds, UTC day): of
/// the model's rows, the one with the latest start on or before that day. `None`: the table does
/// not price the model.
pub fn lookup_at(model: &str, at_ms: u64) -> Option<&'static ModelRow> {
    let key = model_key(model);
    let day = (at_ms / DAY_MS) as i64;
    TABLE
        .iter()
        .filter(|r| r.model == key && day_number(r.from) <= day)
        .max_by_key(|r| day_number(r.from))
}

/// The row of `model` in force today (UTC), for a caller with no call time: the simulator, and a
/// session whose calls carry no epoch timestamp. `None`: the table does not price the model.
pub fn lookup(model: &str) -> Option<&'static ModelRow> {
    lookup_at(model, today_ms())
}

/// The call time to price by: `ts_ms` if it is an epoch time, else `None` (price as of today).
pub fn epoch_ms(ts_ms: Option<u64>) -> Option<u64> {
    ts_ms.filter(|t| *t >= MIN_EPOCH_MS)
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
                    "{} is not in muster's price table: its cache tokens are shown, not priced",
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
        if row.provider.lifetimes_stated() {
            info.short_ttl_seconds = Some(short);
            info.long_ttl_seconds = Some(long);
        }
        info.sources = vec![prices.to_string(), caching.to_string()];
        info.accessed = Some(PRICES_ACCESSED.to_string());
        let mut notes: Vec<String> = Vec::new();
        if let Some((over, r)) = row.long_prompt {
            notes.push(format!(
                "a request over {over} prompt tokens pays ${}/MTok input, ${}/MTok cache reads",
                per_mtok(r.input),
                per_mtok(r.cache_read)
            ));
        }
        if row.provider.always_estimated() {
            notes.push(
                "the long-context threshold of the Standard table is not stated and Codex's context count includes its output, so these costs are estimates"
                    .to_string(),
            );
        }
        if !row.provider.lifetimes_stated() {
            notes.push("no cache-write price is stated: a write costs the input rate".to_string());
        }
        // a price change the table already knows: a later row of the same model
        let today = (today_ms() / DAY_MS) as i64;
        if let Some(next) = TABLE
            .iter()
            .filter(|r| r.model == row.model && day_number(r.from) > today)
            .min_by_key(|r| day_number(r.from))
        {
            notes.push(format!(
                "from {} (UTC) the prices are ${}/MTok input and ${}/MTok cache reads; a call is priced by its own day",
                next.from,
                per_mtok(next.rates.input),
                per_mtok(next.rates.cache_read)
            ));
        }
        info.note = (!notes.is_empty()).then(|| notes.join("; "));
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
        // agy's thought level is a setting of a Gemini model, not another model
        assert_eq!(key("gemini-4-neon-high"), Some("gemini-4-neon"));
        assert_eq!(key("gemini-3.8-flash-low"), Some("gemini-3.8-flash"));
        assert_eq!(key("gemini-4-carbon-medium"), Some("gemini-4-carbon"));
        assert_eq!(key("models/gemini-4-hydrogen"), Some("gemini-4-hydrogen"));
        assert_eq!(key("grok-4.7"), Some("grok-4.7"));
        // not priced: an alias, another provider, an unknown model
        for m in [
            "sonnet",
            "grok-5-mini",
            "grok-4.7-build-fast",
            "gemini-3.5-flash-lite",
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
        let none = PriceInfo::of(Some("glm-5.2"));
        assert_eq!((none.priced_as.clone(), none.input_per_mtok), (None, None));
        assert!(none.note.unwrap().contains("not in muster's price table"));
        assert!(PriceInfo::of(Some("gpt-6.2-astra"))
            .note
            .unwrap()
            .contains("estimates"));
    }

    /// 2026-11-30T12:00Z and 2026-12-01T00:00Z, 2026-12-31 and 2027-01-01, in epoch milliseconds.
    const NOV_30: u64 = 1_796_040_000_000;
    const DEC_1: u64 = 1_796_083_200_000;
    const DEC_31: u64 = 1_798_761_600_000 - 1;
    const JAN_1: u64 = 1_798_761_600_000;

    #[test]
    fn the_boundary_constants_are_the_days_they_name() {
        let ms = |y, m, d| crate::clock::days_from_civil(y, m, d) as u64 * 86_400_000;
        assert_eq!(ms(2026, 11, 30) + 43_200_000, NOV_30);
        assert_eq!(ms(2026, 12, 1), DEC_1);
        assert_eq!(ms(2027, 1, 1), JAN_1);
        assert_eq!(DEC_31 / 86_400_000, ms(2026, 12, 31) / 86_400_000);
    }

    #[test]
    fn every_row_has_a_valid_start_day_and_a_model_has_one_row_per_start() {
        for r in TABLE {
            assert!(
                r.from == SINCE_EVER || day_number(r.from) > i64::MIN,
                "{} {}",
                r.model,
                r.from
            );
            let same = TABLE
                .iter()
                .filter(|o| o.model == r.model && o.from == r.from)
                .count();
            assert_eq!(same, 1, "{} {}", r.model, r.from);
        }
    }

    /// Google announces Gemini 4 Carbon at $2 / $10 / $0.10 through 2026-11-30 and $4 / $20 / $0.20
    /// from 2026-12-01: a call is priced by its own day.
    #[test]
    fn gemini_4_carbon_is_priced_by_the_day_of_the_call() {
        let at = |t| lookup_at("gemini-4-carbon-medium", t).unwrap();
        let before = at(NOV_30);
        let after = at(DEC_1);
        assert_eq!(
            (
                before.rates.input,
                before.rates.cache_read,
                before.rates.output
            ),
            (2_000_000, 100_000, 10_000_000)
        );
        assert_eq!(
            (
                after.rates.input,
                after.rates.cache_read,
                after.rates.output
            ),
            (4_000_000, 200_000, 20_000_000)
        );
        // the last millisecond of the old day, the first of the new
        assert_eq!(at(DEC_1 - 1).rates.input, 2_000_000);
        assert_eq!(at(DEC_1).from, "2026-12-01");
        // one call of 100k read from the cache and 10k output: each side by its own rates
        let t = Billed {
            cache_read: 100_000,
            output: 10_000,
            ..Billed::default()
        };
        assert_eq!(
            before.cost_pico(&t),
            100_000 * 100_000 + 10_000 * 10_000_000
        );
        assert_eq!(after.cost_pico(&t), 100_000 * 200_000 + 10_000 * 20_000_000);
        assert_eq!(
            lookup_at("gemini-4-argon", NOV_30).unwrap().rates,
            before.rates
        );
        assert_eq!(
            lookup_at("gemini-4-argon", DEC_1).unwrap().rates,
            after.rates
        );
    }

    /// Gemini 3.8 Flash: $0.75 / $3.75 / $0.075 through 2026-12-31, doubled from 2027-01-01.
    #[test]
    fn gemini_3_8_flash_changes_on_2027_01_01() {
        let (a, b) = (
            lookup_at("gemini-3.8-flash-low", DEC_31).unwrap(),
            lookup_at("gemini-3.8-flash-low", JAN_1).unwrap(),
        );
        assert_eq!((a.rates.input, a.rates.cache_read), (750_000, 75_000));
        assert_eq!((b.rates.input, b.rates.cache_read), (1_500_000, 150_000));
        // Carbon's change on 2026-12-01 does not touch it
        assert_eq!(lookup_at("gemini-3.8-flash", DEC_1).unwrap().rates, a.rates);
    }

    #[test]
    fn a_model_with_one_price_has_it_on_every_day() {
        for m in [
            "gemini-4-neon-high",
            "gemini-4-hydrogen",
            "grok-4.7",
            "gpt-6.2-sol",
        ] {
            let (x, y) = (lookup_at(m, NOV_30).unwrap(), lookup_at(m, JAN_1).unwrap());
            assert_eq!(x, y, "{m}");
        }
        // a call time that is not an epoch time is not used: today's row (see Pricing::row_at)
        assert_eq!(epoch_ms(Some(1_000)), None);
        assert_eq!(epoch_ms(Some(NOV_30)), Some(NOV_30));
        assert_eq!(epoch_ms(None), None);
        // no call time: the row in force today
        assert_eq!(
            lookup("gemini-4-carbon").unwrap().from,
            lookup_at("gemini-4-carbon", today_ms()).unwrap().from
        );
    }

    #[test]
    fn google_and_xai_charge_no_write_premium_and_read_at_their_cached_price() {
        let r = |m: &str| lookup_at(m, NOV_30).unwrap().rates;
        for m in [
            "gemini-4-carbon",
            "gemini-4-argon",
            "gemini-4-neon",
            "gemini-4-hydrogen",
            "gemini-3.8-flash",
            "grok-4.7",
            "grok-4.6",
        ] {
            let x = r(m);
            assert_eq!((x.write_short, x.write_long), (x.input, x.input), "{m}");
        }
        // Gemini 4 reads at 0.05x; Neon $3 / $0.15 / $15; Hydrogen $1.50 / $0.075 / $7.50
        assert_eq!(r("gemini-4-neon").cache_read * 20, r("gemini-4-neon").input);
        assert_eq!(
            (
                r("gemini-4-hydrogen").input,
                r("gemini-4-hydrogen").cache_read,
                r("gemini-4-hydrogen").output
            ),
            (1_500_000, 75_000, 7_500_000)
        );
        // xAI: $2.00 / $0.50 / $6.00
        assert_eq!(
            (
                r("grok-4.7").input,
                r("grok-4.7").cache_read,
                r("grok-4.7").output
            ),
            (2_000_000, 500_000, 6_000_000)
        );
        assert!(!Provider::Google.lifetimes_stated() && !Provider::Xai.lifetimes_stated());
        assert!(Provider::OpenAi.lifetimes_stated());
    }

    /// xAI: "< 200k prompt tokens" and ">= 200k prompt tokens" rows, the cached tokens counted in the prompt.
    #[test]
    fn grok_pays_its_long_row_from_200k_prompt_tokens() {
        let row = lookup("grok-4.7").unwrap();
        let at = |read: u64| Billed {
            cache_read: read,
            ..Billed::default()
        };
        assert_eq!(row.cost_pico(&at(199_999)), 199_999 * 500_000);
        assert_eq!(row.cost_pico(&at(200_000)), 200_000 * 1_000_000);
        let long = row.rates_for(200_000);
        assert_eq!((long.input, long.output), (4_000_000, 12_000_000));
    }

    /// OpenAI long context: gpt-6.2-astra $16 / $0.80 / $20 (30m write) / $40 (12h) / $60 above 272K.
    #[test]
    fn openai_pays_its_long_context_row_above_272k() {
        let row = lookup("gpt-6.2-astra").unwrap();
        assert_eq!(row.rates_for(272_000).input, 8_000_000);
        let long = row.rates_for(272_001);
        assert_eq!(
            (
                long.input,
                long.cache_read,
                long.write_short,
                long.write_long,
                long.output
            ),
            (16_000_000, 800_000, 20_000_000, 40_000_000, 60_000_000)
        );
        let (sol, astra) = (
            lookup("gpt-6.1-sol").unwrap(),
            lookup("gpt-6-astra").unwrap(),
        );
        assert_eq!(sol.rates_for(300_000).output, 15_000_000);
        assert_eq!(astra.rates_for(300_000).cache_read, 2_000_000);
        // the long row keeps the page's multipliers: writes 1.25x and 2.5x the input
        for m in ["gpt-6.2-astra", "gpt-6.2-sol", "gpt-6-astra", "gpt-6.1-sol"] {
            let l = lookup(m).unwrap().rates_for(300_000);
            assert_eq!(
                (l.write_short * 4, l.write_long * 2),
                (l.input * 5, l.input * 5),
                "{m}"
            );
        }
    }

    #[test]
    fn price_info_names_a_change_it_knows_and_a_missing_write_price() {
        let p = PriceInfo::of(Some("gemini-4-neon-high"));
        assert_eq!(p.priced_as.as_deref(), Some("gemini-4-neon"));
        assert_eq!(p.provider, Some(Provider::Google));
        assert_eq!((p.short_ttl_seconds, p.long_ttl_seconds), (None, None));
        assert_eq!(p.write_short_per_mtok, Some(3.0));
        assert!(p.note.unwrap().contains("a write costs the input rate"));
        let g = PriceInfo::of(Some("grok-4.7")).note.unwrap();
        assert!(g.contains("over 199999 prompt tokens"), "{g}");
    }
}
