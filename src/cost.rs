//! What this session's tokens cost: cloud tokens at their provider's prices, and what the local tokens
//! would have cost on a reference cloud model. A session is this process, like the egress meter.

use std::collections::BTreeMap;
use std::sync::{Mutex, RwLock};

use serde::Serialize;

/// USD per million input and output tokens, and the share of the input price a token read from the prompt
/// cache costs, by model id prefix; the longest matching prefix wins. Anthropic's first-party rates as of
/// December 2026. Others have no built-in price: set one with `prices` in the settings.
const PRICES: &[(&str, [f64; 2], f64)] = &[
    ("claude-fable-5-2", [8.0, 40.0], 0.025),
    ("claude-fable-5-1", [10.0, 50.0], 0.025),
    ("claude-fable-5", [10.0, 50.0], 0.1),
    ("claude-mythos-5-2", [8.0, 40.0], 0.025),
    ("claude-mythos-5-1", [10.0, 50.0], 0.025),
    ("claude-mythos-5", [10.0, 50.0], 0.1),
    ("claude-opus-5-5", [4.0, 20.0], 0.05),
    ("claude-opus-5", [5.0, 25.0], 0.1),
    ("claude-opus-4", [5.0, 25.0], 0.1),
    ("claude-sonnet-5-5", [2.0, 10.0], 0.05),
    ("claude-sonnet-5", [2.0, 10.0], 0.1),
    ("claude-sonnet-4", [3.0, 15.0], 0.1),
    (HAIKU, [0.10, 0.50], 0.1),
    ("claude-haiku-4", [1.0, 5.0], 0.1),
];
/// The one Claude model priced by prompt length: past this many prompt tokens, every token costs 5 times more.
const HAIKU: &str = "claude-haiku-5";
const HAIKU_LONG: (usize, f64) = (100_000, 5.0);
/// What local tokens are priced at when the settings name no other model.
pub const REFERENCE: &str = "claude-sonnet-5-5";
/// Share of the input price a token read from a provider's prompt cache costs, for models not in the table.
const CACHED: f64 = 0.1;
/// Claude tokens written to the prompt cache cost this many times the input price.
const CACHE_WRITE: f64 = 1.25;

static OVERRIDES: RwLock<BTreeMap<String, [f64; 2]>> = RwLock::new(BTreeMap::new());
static REF: RwLock<Option<String>> = RwLock::new(None);
static USES: Mutex<BTreeMap<String, Use>> = Mutex::new(BTreeMap::new());

#[derive(Clone, Debug, Default, Serialize)]
pub struct Use {
    pub id: String,
    pub cloud: bool,
    pub input: u64,
    pub output: u64,
    /// What it cost (cloud), or would have cost on the reference model (local); `None` without a price.
    pub usd: Option<f64>,
}

/// The settings' price overrides and reference model.
pub fn configure(prices: &BTreeMap<String, [f64; 2]>, reference: Option<&str>) {
    *OVERRIDES.write().unwrap() = prices.clone();
    *REF.write().unwrap() = reference.map(str::to_owned);
}

pub fn reference() -> String {
    REF.read().unwrap().clone().unwrap_or_else(|| REFERENCE.to_owned())
}

fn builtin(model: &str) -> Option<&'static (&'static str, [f64; 2], f64)> {
    PRICES.iter().filter(|(p, ..)| model.starts_with(p)).max_by_key(|(p, ..)| p.len())
}

/// The model without its `@provider`.
fn bare(id: &str) -> &str {
    id.rsplit_once('@').map_or(id, |(m, _)| m)
}

/// USD per million input and output tokens for `model` (a bare id, or `model@provider`).
pub fn price(model: &str) -> Option<[f64; 2]> {
    let model = bare(model);
    let overrides = OVERRIDES.read().unwrap();
    let custom = overrides.iter().filter(|(p, _)| model.starts_with(p.as_str())).max_by_key(|(p, _)| p.len());
    match (custom, builtin(model)) {
        (Some((p, &v)), Some((b, ..))) if p.len() >= b.len() => Some(v),
        (Some((_, &v)), None) => Some(v),
        (_, Some(&(_, v, _))) => Some(v),
        (None, None) => None,
    }
}

/// What one generation costs on `model`, when it has a price. lair asks Anthropic to cache every prompt, so
/// on a Claude model in the cloud the input that wasn't read from the cache is priced as written to it.
fn usd(model: &str, cloud: bool, input: usize, cached: usize, output: usize) -> Option<f64> {
    let price = price(model)?;
    let builtin = builtin(bare(model));
    let write = if cloud && builtin.is_some() { CACHE_WRITE } else { 1.0 };
    let long = match builtin {
        Some((HAIKU, own, _)) if *own == price && input > HAIKU_LONG.0 => HAIKU_LONG.1,
        _ => 1.0,
    };
    let input = input.saturating_sub(cached) as f64 * write + cached as f64 * builtin.map_or(CACHED, |b| b.2);
    Some((input * price[0] + output as f64 * price[1]) * long / 1e6)
}

/// What one cloud generation cost, when `id` has a price.
pub fn cloud_usd(id: &str, input: usize, cached: usize, output: usize) -> Option<f64> {
    usd(id, true, input, cached, output)
}

/// Counts one generation's tokens; `cached` of the `input` ones came from a prompt cache.
pub fn record(id: &str, cloud: bool, input: usize, cached: usize, output: usize) {
    if cfg!(test) {
        return; // the fake providers of cloud.rs's tests would show in the UI's tests
    }
    let cost =
        if cloud { cloud_usd(id, input, cached, output) } else { usd(&reference(), false, input, cached, output) };
    let mut uses = USES.lock().unwrap();
    let u = uses.entry(id.to_owned()).or_insert_with(|| Use { id: id.to_owned(), cloud, ..Default::default() });
    u.input += input as u64;
    u.output += output as u64;
    if let Some(cost) = cost {
        *u.usd.get_or_insert(0.0) += cost;
    }
}

/// The session so far, for `/cost`, the HUDs and `/lair/v1/status`.
#[derive(Debug, Default, Serialize)]
pub struct Summary {
    /// What the cloud models cost, priced ones only.
    pub cloud_usd: f64,
    pub cloud_tokens: u64,
    /// Local tokens, and what they would have cost on `reference`.
    pub local_tokens: u64,
    pub local_usd: f64,
    pub reference: String,
    pub models: Vec<Use>,
}

pub fn summary() -> Summary {
    summarize(USES.lock().unwrap().values().cloned().collect())
}

fn summarize(models: Vec<Use>) -> Summary {
    // Not `sum()`, which makes -0 of no prices at all.
    let sum = |cloud: bool| -> (u64, f64) {
        let mine = models.iter().filter(|u| u.cloud == cloud);
        (mine.clone().map(|u| u.input + u.output).sum(), mine.filter_map(|u| u.usd).fold(0.0, std::ops::Add::add))
    };
    let ((cloud_tokens, cloud_usd), (local_tokens, local_usd)) = (sum(true), sum(false));
    Summary { cloud_usd, cloud_tokens, local_tokens, local_usd, reference: reference(), models }
}

/// `$0.42 cloud · local 120k tok ≈ $0.36 on claude-sonnet-5-5`; empty before any tokens.
pub fn line(s: &Summary) -> String {
    let mut parts = Vec::new();
    if s.cloud_tokens > 0 {
        let unpriced = unpriced(s);
        if unpriced < s.cloud_tokens {
            parts.push(format!("{} cloud", dollars(s.cloud_usd)));
        }
        if unpriced > 0 {
            parts.push(format!("cloud {} tok without a price", tokens(unpriced)));
        }
    }
    if s.local_tokens > 0 {
        parts.push(format!("local {} tok ≈ {} on {}", tokens(s.local_tokens), dollars(s.local_usd), s.reference));
    }
    parts.join(" · ")
}

/// The HUD's short form: `$0.42` once a cloud model ran, its tokens when none has a price, nothing before.
pub fn badge(s: &Summary) -> Option<String> {
    (s.cloud_tokens > 0).then(|| match unpriced(s) < s.cloud_tokens {
        true => dollars(s.cloud_usd),
        false => format!("{} tok, no price", tokens(s.cloud_tokens)),
    })
}

/// Cloud tokens of models without a price: their cost is unknown, which is not the same as nothing.
fn unpriced(s: &Summary) -> u64 {
    s.models.iter().filter(|u| u.cloud && u.usd.is_none()).map(|u| u.input + u.output).sum()
}

fn dollars(usd: f64) -> String {
    let usd = usd + 0.0; // no prices at all sum up to -0
    if usd > 0.0 && usd < 0.01 { "<$0.01".into() } else { format!("${usd:.2}") }
}

fn tokens(n: u64) -> String {
    match n {
        1_000_000.. => format!("{:.1}M", n as f64 / 1e6),
        1_000.. => format!("{}k", n / 1000),
        _ => n.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_longest_prefix_prices_a_model_and_the_provider_tag_is_ignored() {
        assert_eq!(price("claude-opus-5-5@anthropic"), Some([4.0, 20.0]));
        assert_eq!(price("claude-opus-5"), Some([5.0, 25.0]));
        assert_eq!(price("claude-sonnet-5-5"), Some([2.0, 10.0]));
        assert_eq!(price("gpt-something@openai"), None);
    }

    fn costs(model: &str, cloud: bool, tokens: [usize; 3], dollars: f64) {
        let [input, cached, output] = tokens;
        let got = usd(model, cloud, input, cached, output).unwrap();
        assert!((got - dollars).abs() < 1e-9, "{model} {tokens:?}: {got}, not {dollars}");
    }

    #[test]
    fn cached_input_costs_a_tenth() {
        costs("claude-sonnet-5", false, [1_000_000, 0, 0], 2.0);
        costs("claude-sonnet-5", false, [1_000_000, 1_000_000, 0], 0.2);
        costs("claude-sonnet-5", false, [0, 0, 100_000], 1.0);
    }

    #[test]
    fn claude_cache_reads_and_writes_cost_what_anthropic_charges() {
        // Cache hits per million tokens, from Anthropic's pricing page.
        for (model, dollars) in [
            ("claude-opus-5-5@anthropic", 0.20),
            ("claude-sonnet-5-5@anthropic", 0.10),
            ("claude-fable-5-2", 0.20),
            ("claude-fable-5-1", 0.25),
            ("claude-fable-5", 1.0),
            ("claude-opus-5", 0.50),
            ("claude-opus-4-8", 0.50),
            ("claude-haiku-4-5", 0.10),
        ] {
            costs(model, true, [1_000_000, 1_000_000, 0], dollars);
        }
        costs("claude-opus-5-5@anthropic", true, [1_000_000, 0, 0], 5.0);
        costs("claude-sonnet-5-5@anthropic", true, [100_000, 60_000, 1000], 0.1 + 0.006 + 0.01);
        // Past 100,000 prompt tokens, cached or not, Haiku 5.5 costs 5 times more.
        costs("claude-haiku-5-5", true, [100_000, 100_000, 1_000_000], 0.001 + 0.5);
        costs("claude-haiku-5-5", true, [100_001, 100_001, 1_000_000], 0.005_000_05 + 2.5);
    }

    #[test]
    fn the_summary_reads_as_one_line() {
        let s = Summary {
            cloud_usd: 0.4234,
            cloud_tokens: 9000,
            local_tokens: 123_456,
            local_usd: 0.004,
            reference: "claude-sonnet-5-5".into(),
            models: vec![],
        };
        assert_eq!(line(&s), "$0.42 cloud · local 123k tok ≈ <$0.01 on claude-sonnet-5-5");
        assert_eq!(line(&Summary::default()), "");
        assert_eq!(badge(&s).as_deref(), Some("$0.42"));
        let unpriced = Summary { cloud_tokens: 9, cloud_usd: std::iter::empty::<f64>().sum(), ..Default::default() };
        assert_eq!(badge(&unpriced).as_deref(), Some("$0.00"));
    }

    #[test]
    fn a_cloud_model_without_a_price_shows_its_tokens_and_not_a_made_up_cost() {
        let unknown = Use { id: "gpt-x@openai".into(), cloud: true, input: 11_000, output: 1000, usd: None };
        let known = Use { id: "claude-haiku-5@anthropic".into(), cloud: true, input: 900, output: 100, usd: Some(1.5) };
        let alone = summarize(vec![unknown.clone()]);
        assert!(alone.cloud_usd.is_sign_positive() && alone.local_usd.is_sign_positive(), "an empty sum is 0, not -0");
        assert_eq!(badge(&alone).as_deref(), Some("12k tok, no price"));
        assert_eq!(line(&alone), "cloud 12k tok without a price");
        let both = summarize(vec![unknown, known]);
        assert_eq!(badge(&both).as_deref(), Some("$1.50"));
        assert_eq!(line(&both), "$1.50 cloud · cloud 12k tok without a price");
    }
}
