//! Who each vendor is to a person, and what a call to it would cost at the
//! vendor's API list prices. The cost is an estimate: a subscription is not
//! billed per token.

use super::config::Config;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The id a vendor is grouped under, and its name for people. Codex is
/// ChatGPT's program, so its calls count with ChatGPT's.
pub fn vendor_of(vendor: &str) -> (String, String) {
    let (id, name) = match vendor {
        "claude" => ("claude", "Claude"),
        "chatgpt" | "codex" => ("chatgpt", "ChatGPT"),
        "glm" => ("glm", "Z.ai"),
        other => (other, other),
    };
    (id.to_string(), name.to_string())
}

/// What a model costs, in US dollars per million tokens.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Price {
    /// Input that was not read from a cache.
    pub input: f64,
    /// Input read from a cache.
    pub cached: f64,
    pub output: f64,
}

/// Prices by model name, and names the engine starts a program with that
/// stand for a model.
#[derive(Debug, Clone)]
pub struct Prices {
    models: BTreeMap<String, Price>,
    /// `<vendor>/<started_as>` to a model name, as `glm/haiku` to
    /// `glm-5.3-flash`.
    aliases: BTreeMap<String, String>,
}

impl Prices {
    /// A table of just these models and aliases.
    pub(crate) fn from_table(models: &[(&str, Price)], aliases: &[(&str, &str)]) -> Prices {
        Prices {
            models: models.iter().map(|(model, price)| (model.to_string(), *price)).collect(),
            aliases: aliases.iter().map(|(alias, model)| (alias.to_string(), model.to_string())).collect(),
        }
    }

    /// The engine's own table: each vendor's API list prices at the standard
    /// tier, read on 2026-11-30 from these sources.
    ///
    /// - Claude: the model table of the `claude-api` skill, checked against
    ///   https://platform.claude.com/docs/en/about-claude/pricing. Haiku 5.5's
    ///   price is for prompts up to 100,000 tokens. Above that it costs five
    ///   times as much.
    /// - Z.ai: https://docs.z.ai/guides/overview/pricing
    /// - OpenAI: https://developers.openai.com/api/docs/pricing, short context,
    ///   and https://openai.com/index/introducing-gpt-6-2-astra-sol/.
    ///   gpt-6.3-astra was read there on 2026-12-20. Its price is for prompts
    ///   up to 272,000 input tokens.
    ///
    /// Writing to a cache costs more than plain input, but a call's counts
    /// don't tell writes apart, so an estimate for Claude runs low.
    pub fn defaults() -> Prices {
        let price = |input, cached, output| Price { input, cached, output };
        Prices::from_table(
            &[
                ("claude-opus-5-5", price(4.0, 0.2, 20.0)),
                ("claude-fable-5-2", price(8.0, 0.2, 40.0)),
                ("claude-sonnet-5-5", price(2.0, 0.1, 10.0)),
                ("claude-haiku-5-5", price(0.1, 0.01, 0.5)),
                ("glm-5.3", price(1.4, 0.26, 4.4)),
                ("glm-5.3-flash", price(0.15, 0.03, 0.5)),
                ("gpt-6.1-sol", price(2.0, 0.1, 10.0)),
                ("gpt-6.2-sol", price(2.0, 0.1, 10.0)),
                ("gpt-6.2-astra", price(8.0, 0.4, 40.0)),
                ("gpt-6.3-astra", price(8.0, 0.4, 40.0)),
            ],
            &[
                ("claude/opus", "claude-opus-5-5"),
                ("claude/sonnet", "claude-sonnet-5-5"),
                ("claude/haiku", "claude-haiku-5-5"),
                ("glm/opus", "glm-5.3"),
                ("glm/sonnet", "glm-5.3"),
                ("glm/haiku", "glm-5.3-flash"),
            ],
        )
    }

    /// The engine's table with this machine's prices and aliases over it.
    pub fn with_config(config: &Config) -> Prices {
        let mut prices = Prices::defaults();
        prices.models.extend(config.prices.iter().map(|(model, price)| (model.clone(), *price)));
        prices.aliases.extend(config.price_aliases.iter().map(|(alias, model)| (alias.clone(), model.clone())));
        prices
    }

    /// The price of one call. The model that answered is the best word on
    /// it, then the name the engine started the program with, if that is a
    /// model, then what that name stands for at this vendor. None when
    /// nothing is known.
    pub fn for_call(&self, vendor: &str, started_as: Option<&str>, answered: Option<&str>) -> Option<Price> {
        answered
            .and_then(|model| self.model(model))
            .or_else(|| started_as.and_then(|model| self.model(model)))
            .or_else(|| started_as.and_then(|name| self.aliases.get(&format!("{vendor}/{name}"))).and_then(|model| self.model(model)))
    }

    /// The price of the longest listed name this one starts with, so a
    /// dated name such as `claude-opus-5-5-20261101` gets its model's price
    /// and `glm-5.3-flash` is not taken for `glm-5.3`.
    fn model(&self, name: &str) -> Option<Price> {
        self.models.iter().filter(|(listed, _)| name.starts_with(listed.as_str())).max_by_key(|(listed, _)| listed.len()).map(|(_, price)| *price)
    }
}

/// What a call cost at a price. `input` counts every input token, cached or
/// not, as a call's own counts do.
pub fn cost(price: Price, input: u64, cached: u64, output: u64) -> f64 {
    let dollars = |tokens: u64, per_million: f64| tokens as f64 * per_million / 1_000_000.0;
    dollars(input.saturating_sub(cached), price.input) + dollars(cached, price.cached) + dollars(output, price.output)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OPUS_FAMILY: Price = Price { input: 1.0, cached: 0.1, output: 2.0 };
    const OPUS: Price = Price { input: 4.0, cached: 0.4, output: 20.0 };
    const GLM: Price = Price { input: 1.5, cached: 0.3, output: 4.5 };
    const FLASH: Price = Price { input: 0.2, cached: 0.02, output: 0.6 };
    const SOL: Price = Price { input: 2.0, cached: 0.2, output: 10.0 };

    /// A table made up for these tests, so they don't hang on which real
    /// prices could be found.
    fn table() -> Prices {
        Prices::from_table(
            &[("claude-opus", OPUS_FAMILY), ("claude-opus-5-5", OPUS), ("glm-5.3", GLM), ("glm-5.3-flash", FLASH), ("gpt-6.2-sol", SOL)],
            &[("glm/haiku", "glm-5.3-flash"), ("glm/sonnet", "glm-5.3")],
        )
    }

    #[test]
    fn vendors_are_grouped_for_people() {
        let chatgpt = ("chatgpt".to_string(), "ChatGPT".to_string());
        assert_eq!(vendor_of("codex"), chatgpt);
        assert_eq!(vendor_of("chatgpt"), chatgpt);
        assert_eq!(vendor_of("glm"), ("glm".to_string(), "Z.ai".to_string()));
        assert_eq!(vendor_of("claude"), ("claude".to_string(), "Claude".to_string()));
        assert_eq!(vendor_of("agy"), ("agy".to_string(), "agy".to_string()));
    }

    #[test]
    fn the_answered_model_is_priced_first() {
        // The alias would say glm-5.3-flash. What answered says otherwise.
        assert_eq!(table().for_call("glm", Some("haiku"), Some("glm-5.3")), Some(GLM));
        // An answer the table doesn't know falls back to how the call started.
        assert_eq!(table().for_call("glm", Some("haiku"), Some("glm-9")), Some(FLASH));
    }

    #[test]
    fn the_started_name_is_used_when_it_is_a_priced_model() {
        assert_eq!(table().for_call("chatgpt", Some("gpt-6.2-sol"), None), Some(SOL));
    }

    #[test]
    fn an_alias_prices_a_tier_name() {
        assert_eq!(table().for_call("glm", Some("haiku"), None), Some(FLASH));
        assert_eq!(table().for_call("glm", Some("sonnet"), None), Some(GLM));
        // An alias belongs to its vendor.
        assert_eq!(table().for_call("claude", Some("haiku"), None), None);
    }

    #[test]
    fn the_longest_prefix_wins() {
        assert_eq!(table().for_call("claude", None, Some("claude-opus-5-5-20261101")), Some(OPUS));
        assert_eq!(table().for_call("claude", None, Some("claude-opus-4")), Some(OPUS_FAMILY));
        assert_eq!(table().for_call("glm", None, Some("glm-5.3-flash")), Some(FLASH));
        assert_eq!(table().for_call("chatgpt", Some("gpt-6.2-sol-20261117"), None), Some(SOL));
    }

    #[test]
    fn a_call_with_nothing_to_go_on_has_no_price() {
        assert_eq!(table().for_call("codex", None, None), None);
        assert_eq!(table().for_call("codex", Some("gpt-7"), Some("gpt-7")), None);
    }

    #[test]
    fn cost_counts_cached_input_apart() {
        let price = Price { input: 5.0, cached: 0.5, output: 25.0 };
        assert!((cost(price, 1_000_000, 400_000, 100_000) - (3.0 + 0.2 + 2.5)).abs() < 1e-9);
        assert_eq!(cost(price, 0, 0, 0), 0.0);
    }

    #[test]
    fn default_prices_are_positive_and_aliases_point_at_listed_models() {
        let defaults = Prices::defaults();
        assert!(!defaults.models.is_empty());
        for (model, price) in &defaults.models {
            assert!(price.input > 0.0 && price.output > 0.0, "{model}: {price:?}");
            assert!(price.cached >= 0.0 && price.cached <= price.input, "{model}: {price:?}");
        }
        for (alias, model) in &defaults.aliases {
            assert!(defaults.models.contains_key(model), "{alias} points at {model}, which has no price");
        }
        assert_eq!(defaults.aliases.get("glm/haiku").map(String::as_str), Some("glm-5.3-flash"));
        assert_eq!(defaults.aliases.get("glm/sonnet").map(String::as_str), Some("glm-5.3"));
        assert_eq!(defaults.aliases.get("glm/opus").map(String::as_str), Some("glm-5.3"));
        for tier in ["claude/opus", "claude/sonnet", "claude/haiku"] {
            assert!(defaults.aliases.contains_key(tier), "no alias for {tier}");
        }
    }

    #[test]
    fn each_astra_has_its_own_price() {
        let defaults = Prices::defaults();
        let astra = Price { input: 8.0, cached: 0.4, output: 40.0 };
        assert_eq!(defaults.for_call("chatgpt", Some("gpt-6.3-astra"), None), Some(astra));
        assert_eq!(defaults.for_call("codex", None, Some("gpt-6.3-astra-20261210")), Some(astra));
        // The older one keeps its own entry.
        assert_eq!(defaults.for_call("chatgpt", Some("gpt-6.2-astra"), None), Some(astra));
        assert!(defaults.models.contains_key("gpt-6.2-astra") && defaults.models.contains_key("gpt-6.3-astra"));
    }
}
