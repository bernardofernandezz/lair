//! What this session's tokens cost: cloud tokens at their provider's prices, and what the local tokens
//! would have cost on a reference cloud model. A session is this process, like the egress meter.

use std::collections::BTreeMap;
use std::sync::{Mutex, RwLock};

use serde::Serialize;

/// USD per million input and output tokens, by model id prefix; the longest matching prefix wins.
/// Anthropic's first-party rates as of November 2026. Others have no built-in price: set one with
/// `prices` in the settings.
const PRICES: &[(&str, f64, f64)] = &[
    ("claude-fable-5-2", 8.0, 40.0),
    ("claude-fable-5", 10.0, 50.0),
    ("claude-opus-5-5", 4.0, 20.0),
    ("claude-opus-5", 5.0, 25.0),
    ("claude-opus-4", 5.0, 25.0),
    ("claude-sonnet-5", 2.0, 10.0),
    ("claude-sonnet-4", 3.0, 15.0),
    ("claude-haiku-5", 0.10, 0.50),
    ("claude-haiku-4", 1.0, 5.0),
];
/// What local tokens are priced at when the settings name no other model.
pub const REFERENCE: &str = "claude-sonnet-5-5";
/// Share of the input price a token read from a provider's prompt cache costs.
const CACHED: f64 = 0.1;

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

/// USD per million input and output tokens for `model` (a bare id, or `model@provider`).
pub fn price(model: &str) -> Option<[f64; 2]> {
    let model = model.rsplit_once('@').map_or(model, |(m, _)| m);
    let overrides = OVERRIDES.read().unwrap();
    let custom = overrides.iter().filter(|(p, _)| model.starts_with(p.as_str())).max_by_key(|(p, _)| p.len());
    let builtin = PRICES.iter().filter(|(p, ..)| model.starts_with(p)).max_by_key(|(p, ..)| p.len());
    match (custom, builtin) {
        (Some((p, &v)), Some((b, ..))) if p.len() >= b.len() => Some(v),
        (Some((_, &v)), None) => Some(v),
        (_, Some(&(_, i, o))) => Some([i, o]),
        (None, None) => None,
    }
}

fn usd(price: [f64; 2], input: usize, cached: usize, output: usize) -> f64 {
    let fresh = input.saturating_sub(cached) as f64 + cached as f64 * CACHED;
    (fresh * price[0] + output as f64 * price[1]) / 1e6
}

/// What one cloud generation cost, when `id` has a price.
pub fn cloud_usd(id: &str, input: usize, cached: usize, output: usize) -> Option<f64> {
    price(id).map(|p| usd(p, input, cached, output))
}

/// Counts one generation's tokens; `cached` of the `input` ones came from a prompt cache.
pub fn record(id: &str, cloud: bool, input: usize, cached: usize, output: usize) {
    let price = if cloud { price(id) } else { price(&reference()) };
    let mut uses = USES.lock().unwrap();
    let u = uses.entry(id.to_owned()).or_insert_with(|| Use { id: id.to_owned(), cloud, ..Default::default() });
    u.input += input as u64;
    u.output += output as u64;
    if let Some(p) = price {
        *u.usd.get_or_insert(0.0) += usd(p, input, cached, output);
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

    #[test]
    fn cached_input_costs_a_tenth() {
        let p = [2.0, 10.0];
        assert!((usd(p, 1_000_000, 0, 0) - 2.0).abs() < 1e-9);
        assert!((usd(p, 1_000_000, 1_000_000, 0) - 0.2).abs() < 1e-9);
        assert!((usd(p, 0, 0, 100_000) - 1.0).abs() < 1e-9);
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
