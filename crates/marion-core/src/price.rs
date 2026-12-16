//! **What a run's tokens cost**, in US dollars — the unit a budget is stated in.
//!
//! A cost is **priced tokens**: input, output, cache read and cache write, each at its own rate
//! for the model that ran, so a cache-heavy run is charged what its cache reads cost rather than
//! what as many fresh tokens would. The rates are data ([`prices.toml`](./prices.toml)), rows keyed
//! by model-name pattern; no harness is named here.
//!
//! **One rule for every harness: marion prices the tokens itself**, even where a harness states a
//! cost of its own (claude's `total_cost_usd`, opencode's `cost`, pi's `usage.cost`). Those figures
//! come from three different price lists, and two of them read `0` for a model their list lacks —
//! a cost that is silently free is the one a budget must never count. Pricing the tokens the
//! journal already records keeps one path, and the live count and the resumed count agree.
//!
//! A model no row matches is priced at the table's fallback rate — the dearest it lists — and the
//! cost says so ([`Basis::Fallback`]), so an over-count is visible and an under-count impossible.
//!
//! The operator may add rows of their own — a model newer than this build, a self-hosted one — in
//! `prices.toml` in their user-level marion config directory, matched before the built-in rows
//! ([`PriceTable::with_operator`]) and [`install`]ed once at startup. A repository cannot: a
//! project that priced its own work could make it look free and defeat a budget.
//!
//! On a subscription login there is no per-token bill: the figure is an API-equivalent estimate.

use std::sync::{LazyLock, OnceLock};

use serde::{Deserialize, Serialize};

use crate::contract::TokenUsage;

/// **An amount of US dollars**, held as whole millionths so that sums and comparisons are exact.
/// On the wire, in the journal and in an agent type it is a plain number of dollars (`2.5`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Usd(u64);

impl Usd {
    pub const ZERO: Usd = Usd(0);

    pub const fn from_micros(micros: u64) -> Usd {
        Usd(micros)
    }

    pub const fn micros(self) -> u64 {
        self.0
    }

    /// `dollars` as an amount, or `None` where it is negative, not a number, or too large.
    pub fn from_dollars(dollars: f64) -> Option<Usd> {
        let micros = (dollars * 1e6).round();
        (dollars.is_finite() && dollars >= 0.0 && micros < u64::MAX as f64)
            .then_some(Usd(micros as u64))
    }

    pub fn dollars(self) -> f64 {
        self.0 as f64 / 1e6
    }

    pub fn saturating_add(self, other: Usd) -> Usd {
        Usd(self.0.saturating_add(other.0))
    }

    pub fn saturating_sub(self, other: Usd) -> Usd {
        Usd(self.0.saturating_sub(other.0))
    }
}

impl std::fmt::Display for Usd {
    /// Cents where there are any, else enough places to show what a tiny spend was.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0 == 0 || self.0 >= 10_000 {
            write!(f, "${:.2}", self.dollars())
        } else {
            write!(f, "${:.4}", self.dollars())
        }
    }
}

impl std::str::FromStr for Usd {
    type Err = String;

    /// A plain number of dollars, with or without a leading `$`.
    fn from_str(s: &str) -> Result<Usd, String> {
        s.trim()
            .trim_start_matches('$')
            .parse::<f64>()
            .ok()
            .and_then(Usd::from_dollars)
            .ok_or_else(|| format!("`{s}` is not an amount of dollars (try `2.50`)"))
    }
}

impl Serialize for Usd {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_f64(self.dollars())
    }
}

impl<'de> Deserialize<'de> for Usd {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Usd, D::Error> {
        struct Dollars;
        impl serde::de::Visitor<'_> for Dollars {
            type Value = Usd;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a non-negative number of US dollars")
            }
            fn visit_f64<E: serde::de::Error>(self, v: f64) -> Result<Usd, E> {
                Usd::from_dollars(v).ok_or_else(|| E::custom(format!("{v} is not an amount")))
            }
            fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Usd, E> {
                self.visit_f64(v as f64)
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Usd, E> {
                self.visit_f64(v as f64)
            }
        }
        d.deserialize_f64(Dollars)
    }
}

/// US dollars per million tokens of each class.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rate {
    #[serde(deserialize_with = "rate")]
    pub input: f64,
    #[serde(deserialize_with = "rate")]
    pub output: f64,
    #[serde(deserialize_with = "rate")]
    pub cache_read: f64,
    #[serde(deserialize_with = "rate")]
    pub cache_write: f64,
}

impl Rate {
    /// `usage` at this rate, rounded up to the next millionth of a dollar. A dollar per million
    /// tokens is a millionth of a dollar per token, so each class is its count times its rate.
    pub fn price(&self, usage: &TokenUsage) -> Usd {
        let micros = usage.input as f64 * self.input
            + usage.output as f64 * self.output
            + usage.cache_read as f64 * self.cache_read
            + usage.cache_write as f64 * self.cache_write;
        Usd(micros.ceil().min(u64::MAX as f64) as u64)
    }
}

/// **How a cost was priced** — an explicit state, so a guess is never mistaken for a price.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// At the rate of the row the model matched.
    Listed,
    /// No row matched the model (or no model was known): priced at the table's fallback rate,
    /// the dearest it lists, so it is over-counted rather than counted as free.
    Fallback,
}

impl Basis {
    /// What a figure priced on this basis adds to the sentence that states it: nothing for a
    /// listed price, and for a fallback one that it is an estimate, and why.
    pub fn note(self) -> &'static str {
        match self {
            Basis::Listed => "",
            Basis::Fallback => {
                "; an estimate: a model with no price row was counted at the fallback rate, the \
                 dearest listed (a row in prices.toml in your marion config directory prices it)"
            }
        }
    }
}

/// **What a budget's figure was priced as**, for the sentence that stops or warns on it: the models
/// its spend was priced at, and whether any of it ran on a subscription login — where the figure
/// is what the same tokens would cost on the API, not what the operator is billed. Empty on a
/// record written before it existed, which then says what it always said.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Priced {
    /// Each model named, once, sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub subscription: bool,
}

impl Priced {
    pub fn is_empty(&self) -> bool {
        self.models.is_empty() && !self.subscription
    }

    /// `: gpt-5-codex, o4-mini` after the words that say each token is at its model's rate;
    /// nothing where no model was named.
    pub fn models_note(&self) -> String {
        if self.models.is_empty() {
            String::new()
        } else {
            format!(": {}", self.models.join(", "))
        }
    }

    /// What a figure that ran on a subscription login adds: that it is an estimate of API cost.
    pub fn subscription_note(&self) -> &'static str {
        if self.subscription {
            "; on a subscription login this is an API-equivalent estimate, not what you are billed"
        } else {
            ""
        }
    }
}

/// What some tokens cost, and how they were priced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Cost {
    pub usd: Usd,
    /// `None` for no tokens at all, which needed no price.
    pub basis: Option<Basis>,
}

impl Cost {
    /// Two costs together: the dollars added, and the less certain basis of the two — a sum that
    /// holds any fallback-priced part is itself an estimate.
    pub fn plus(self, other: Cost) -> Cost {
        Cost {
            usd: self.usd.saturating_add(other.usd),
            basis: self.basis.max(other.basis),
        }
    }
}

impl std::fmt::Display for Cost {
    /// The dollars, and where any part was priced at the fallback rate, that the figure is an
    /// estimate — so a view that shows a cost cannot drop the mark.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.basis {
            Some(Basis::Fallback) => write!(f, "{} (estimate)", self.usd),
            _ => write!(f, "{}", self.usd),
        }
    }
}

/// One row of the table: its patterns and a [`Rate`]'s fields, beside them rather than flattened
/// in, so an error in a rate names that rate's own line.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    #[serde(deserialize_with = "some_patterns")]
    patterns: Vec<String>,
    #[serde(deserialize_with = "rate")]
    input: f64,
    #[serde(deserialize_with = "rate")]
    output: f64,
    #[serde(deserialize_with = "rate")]
    cache_read: f64,
    #[serde(deserialize_with = "rate")]
    cache_write: f64,
}

impl Row {
    fn rate(&self) -> Rate {
        Rate {
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
        }
    }
}

/// A row's `patterns`, refused where it names none: such a row could never price anything.
fn some_patterns<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    let patterns = Vec::<String>::deserialize(d)?;
    if patterns.is_empty() {
        return Err(serde::de::Error::custom("a row names at least one pattern"));
    }
    Ok(patterns)
}

/// A rate in dollars per million tokens, refused where it is negative or not a number: a
/// negative rate would make spend look like income and let a budget never stop.
fn rate<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
    let v = f64::deserialize(d)?;
    if !(v.is_finite() && v >= 0.0) {
        return Err(serde::de::Error::custom(format!(
            "{v} is not a rate: a rate is a non-negative number of US dollars per million tokens"
        )));
    }
    Ok(v)
}

/// The price table: rows in order, and the fallback rate.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PriceTable {
    fallback: Rate,
    #[serde(rename = "model")]
    rows: Vec<Row>,
}

/// An operator's `prices.toml`: rows of the built-in table's shape and nothing else, so it can
/// add or replace a model's price but never change the fallback rate.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OperatorFile {
    #[serde(rename = "model", default)]
    rows: Vec<Row>,
}

/// The table built into marion.
pub const BUILTIN: &str = include_str!("prices.toml");

static TABLE: LazyLock<PriceTable> =
    LazyLock::new(|| PriceTable::parse(BUILTIN).expect("prices.toml parses (tested)"));

/// The table [`install`]ed for this process, where one was.
static INSTALLED: OnceLock<PriceTable> = OnceLock::new();

/// **Make `table` the one [`cost`] prices with in this process**, once, at startup: `false` where
/// a table was already installed, which then stays.
pub fn install(table: PriceTable) -> bool {
    INSTALLED.set(table).is_ok()
}

impl PriceTable {
    pub fn parse(text: &str) -> Result<PriceTable, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    /// The built-in table.
    pub fn builtin() -> &'static PriceTable {
        &TABLE
    }

    /// The table this process prices with: the [`install`]ed one, else the built-in one.
    pub fn current() -> &'static PriceTable {
        INSTALLED.get().unwrap_or(&TABLE)
    }

    /// **This table with an operator's rows matched first**: `text` is the operator's
    /// `prices.toml`, `[[model]]` rows of this table's shape. A row of theirs wins over a row of
    /// this table that matches the same model, and a model only theirs names is
    /// [`Basis::Listed`]: it is the operator's stated price. A malformed row is an error naming
    /// its line, never a row left out.
    pub fn with_operator(&self, text: &str) -> Result<PriceTable, String> {
        let file: OperatorFile = toml::from_str(text).map_err(|e| e.to_string())?;
        let mut rows = file.rows;
        rows.extend(self.rows.iter().cloned());
        Ok(PriceTable {
            fallback: self.fallback,
            rows,
        })
    }

    /// The rate for `model`, and whether a row listed it.
    pub fn rate(&self, model: Option<&str>) -> (Rate, Basis) {
        model
            .and_then(|m| {
                self.rows
                    .iter()
                    .find(|r| r.patterns.iter().any(|p| glob(p, m)))
            })
            .map_or((self.fallback, Basis::Fallback), |r| {
                (r.rate(), Basis::Listed)
            })
    }

    /// What `usage` cost on `model`.
    pub fn cost(&self, model: Option<&str>, usage: &TokenUsage) -> Cost {
        let (rate, basis) = self.rate(model);
        Cost {
            usd: rate.price(usage),
            basis: Some(basis),
        }
    }
}

/// [`PriceTable::cost`] on this process's table ([`PriceTable::current`]): what `usage` cost on
/// `model`, `None` usage being no spend at all.
pub fn cost(model: Option<&str>, usage: Option<&TokenUsage>) -> Cost {
    usage.map_or(Cost::default(), |u| PriceTable::current().cost(model, u))
}

/// Whether `text` matches `pattern`, ignoring case, where `*` in the pattern is any run of
/// characters and every other character is itself.
fn glob(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.to_lowercase(), text.to_lowercase());
    let mut parts = p.split('*');
    let first = parts.next().unwrap_or("");
    let Some(mut rest) = t.strip_prefix(first) else {
        return false;
    };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else {
        return rest.is_empty();
    };
    for part in middle {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    rest.len() >= last.len() && rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input: u64, output: u64, cache_read: u64, cache_write: u64) -> TokenUsage {
        TokenUsage {
            input,
            output,
            cache_read,
            cache_write,
            reasoning: None,
        }
    }

    #[test]
    fn the_built_in_table_parses_and_every_row_has_a_pattern() {
        let t = PriceTable::parse(BUILTIN).unwrap();
        assert!(t.rows.iter().all(|r| !r.patterns.is_empty()));
        let dearest =
            |class: fn(&Rate) -> f64| t.rows.iter().map(|r| class(&r.rate())).fold(0.0, f64::max);
        let fallback = t.fallback;
        for (name, class) in [
            ("input", (|r: &Rate| r.input) as fn(&Rate) -> f64),
            ("output", |r| r.output),
            ("cache_read", |r| r.cache_read),
            ("cache_write", |r| r.cache_write),
        ] {
            assert!(
                class(&fallback) >= dearest(class),
                "the fallback {name} rate is never cheaper than a listed model's"
            );
        }
    }

    /// **Each token class is charged at its own rate**: a million of each, alone, costs that
    /// class's rate in dollars.
    #[test]
    fn each_token_class_is_priced_at_its_own_rate() {
        let t = PriceTable::builtin();
        let m = Some("claude-sonnet-4-6");
        let million = 1_000_000;
        assert_eq!(
            t.cost(m, &usage(million, 0, 0, 0)).usd,
            Usd::from_micros(3_000_000)
        );
        assert_eq!(
            t.cost(m, &usage(0, million, 0, 0)).usd,
            Usd::from_micros(15_000_000)
        );
        assert_eq!(
            t.cost(m, &usage(0, 0, million, 0)).usd,
            Usd::from_micros(300_000)
        );
        assert_eq!(
            t.cost(m, &usage(0, 0, 0, million)).usd,
            Usd::from_micros(3_750_000)
        );
        assert_eq!(t.cost(m, &usage(1, 1, 1, 1)).basis, Some(Basis::Listed));
    }

    /// **A cache-heavy run is charged for cheap cache reads**: the sample that stopped a healthy
    /// tree (mostly cache reads) costs a tenth of what its token total would at the input rate.
    #[test]
    fn a_cache_heavy_sample_costs_what_its_cache_reads_cost() {
        let t = PriceTable::builtin();
        let sample = usage(2_000, 30_000, 9_000_000, 200_000);
        let cost = t.cost(Some("claude-opus-5-5-20261001"), &sample).usd;
        // 2k×$4 + 30k×$20 + 9M×$0.20 + 200k×$5, per million.
        assert_eq!(
            cost,
            Usd::from_micros(8_000 + 600_000 + 1_800_000 + 1_000_000)
        );
        let flat = Rate {
            input: 4.0,
            output: 4.0,
            cache_read: 4.0,
            cache_write: 4.0,
        };
        assert!(cost.micros() * 10 < flat.price(&sample).micros());
    }

    /// **A model with no row is never free**: it is priced at the fallback rate, and says so.
    #[test]
    fn an_unknown_model_is_priced_at_the_fallback_rate_and_says_so() {
        let t = PriceTable::builtin();
        let u = usage(1_000_000, 0, 0, 0);
        for model in [Some("marion-canned"), None] {
            let c = t.cost(model, &u);
            assert_eq!(c.basis, Some(Basis::Fallback), "{model:?}");
            assert_eq!(c.usd, Usd::from_micros(30_000_000));
        }
        assert_eq!(cost(None, None), Cost::default(), "no usage, no spend");
    }

    #[test]
    fn the_first_matching_row_wins_and_names_are_matched_as_harnesses_spell_them() {
        let t = PriceTable::builtin();
        let input = |m: &str| t.rate(Some(m)).0.input;
        assert_eq!(input("claude-sonnet-5-5"), 2.0);
        assert_eq!(input("claude-sonnet-4-5-20250929"), 3.0);
        assert_eq!(input("anthropic/claude-haiku-4-5"), 1.0);
        assert_eq!(input("us.anthropic.claude-opus-4-1-20250805-v1:0"), 15.0);
        assert_eq!(input("claude-opus-4-6"), 5.0);
        assert_eq!(input("OPUS"), 4.0);
        assert_eq!(input("gpt-5-codex"), 1.25);
        assert_eq!(input("openai/gpt-5-mini"), 0.25);
        assert_eq!(input("gpt-5.4-mini"), 0.75);
        assert_eq!(input("gpt-5.4"), 2.5);
        assert_eq!(input("gpt-5.6-sol[xhigh]"), 4.0);
        assert_eq!(
            input("gpt-5.5-pro"),
            30.0,
            "a -pro model is never its base's rate"
        );
        assert_eq!(input("gpt-5.2-pro"), 21.0);
        assert_eq!(input("gpt-6-cyber"), 20.0);
        assert_eq!(input("o3-pro"), 20.0);
        assert_eq!(input("o3"), 2.0);
        assert_eq!(input("gemini-3.1-flash-lite"), 0.25);
        assert_eq!(input("gemini-3.5-flash-lite"), 0.3);
        assert_eq!(input("gemini-3-flash-preview"), 0.5);
        assert_eq!(input("deepseek-v4-pro"), 1.32);
        assert_eq!(input("mimo-v2.6-pro-ultraspeed"), 4.35);
        assert_eq!(input("mimo-v2.6-pro"), 0.435);
        let cache_read = |m: &str| t.rate(Some(m)).0.cache_read;
        assert_eq!(cache_read("gpt-6.1-sol"), 0.1);
        assert_eq!(cache_read("gpt-6-sol"), 0.2);
        assert_eq!(cache_read("claude-fable-5-1"), 0.25);
        assert_eq!(cache_read("claude-fable-5"), 1.0);
        assert_eq!(t.rate(Some("goopus")).1, Basis::Fallback);
    }

    /// **A version spelled with a dot prices as the one spelled with a dash**: the vendor's CLI
    /// dashes it, a router or another vendor's CLI dots it, and a row singling out a version that
    /// missed the dotted spelling would price it at its family's rate, or at the fallback.
    #[test]
    fn a_dotted_version_is_priced_as_its_dashed_spelling() {
        let t = PriceTable::builtin();
        for (dashed, dotted) in [
            ("claude-fable-5-2", "anthropic/claude-fable-5.2"),
            ("claude-opus-5-5", "claude-opus-5.5"),
            ("claude-opus-4-1", "anthropic/claude-opus-4.1"),
            ("claude-sonnet-5-5", "claude-sonnet-5.5"),
            ("claude-haiku-5-5", "claude-haiku-5.5"),
            ("claude-haiku-4-5", "claude-haiku-4.5"),
            ("claude-fable-5-1", "anthropic/claude-fable-5.1"),
            ("claude-mythos-5-1", "claude-mythos-5.1"),
        ] {
            assert_eq!(t.rate(Some(dashed)), t.rate(Some(dotted)), "{dotted}");
            assert_eq!(t.rate(Some(dotted)).1, Basis::Listed, "{dotted}");
        }
    }

    /// Real models the committed captures name that no vendor page prices: `mimo-v2.5` was retired
    /// on 2026-10-21 with no price left listed, and `Qwen/Qwen3.6-27B` is an open-weights model
    /// served by whoever hosts it.
    const UNPRICED: &[&str] = &["mimo-v2.5", "Qwen/Qwen3.6-27B"];

    /// Stand-in names the captures use for marion's own canned server and test doubles.
    const PLACEHOLDERS: &[&str] = &[
        "canned",
        "canned-1",
        "canned-2",
        "canned-model",
        "canned/canned-1",
        "marion-canned",
        "fake/fake-1",
        "inherit",
        "m",
        "<REDACTED-machine-specific>",
        "******-model",
    ];

    /// Every `"model": "<id>"` value in the files under `dir`, recursively.
    fn models_named_under(dir: &std::path::Path, found: &mut std::collections::BTreeSet<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                models_named_under(&path, found);
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let text = String::from_utf8_lossy(&bytes);
            let mut rest: &str = &text;
            while let Some(at) = rest.find("\"model\"") {
                rest = &rest[at + "\"model\"".len()..];
                let value = rest.trim_start().strip_prefix(':').map(str::trim_start);
                if let Some(id) = value
                    .and_then(|v| v.strip_prefix('"'))
                    .and_then(|v| v.split_once('"'))
                    .map(|(id, _)| id)
                {
                    found.insert(id.to_string());
                }
            }
        }
    }

    /// **Every model a committed capture names is priced by a row, or is named here as unpriced**:
    /// a capture that starts naming a new model fails this test until the table prices it or the
    /// model joins [`UNPRICED`] with a reason. A name on either list that gains a row fails too.
    #[test]
    fn every_model_the_fixtures_name_is_listed_or_named_as_unpriced() {
        let t = PriceTable::builtin();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut found = std::collections::BTreeSet::new();
        models_named_under(&root.join("tests/fixtures"), &mut found);
        models_named_under(&root.join("sdk/fixtures"), &mut found);
        for krate in std::fs::read_dir(root.join("crates")).unwrap().flatten() {
            models_named_under(&krate.path().join("tests/fixtures"), &mut found);
        }
        assert!(
            found.contains("gpt-6.1-sol"),
            "the fixtures were read: {found:?}"
        );
        for model in &found {
            let named =
                UNPRICED.contains(&model.as_str()) || PLACEHOLDERS.contains(&model.as_str());
            let basis = t.rate(Some(model)).1;
            assert_eq!(
                basis == Basis::Listed,
                !named,
                "{model}: listed, or named as unpriced, never both"
            );
        }
    }

    /// **The default models of the harnesses marion launches have rows of their own**, so the
    /// commonest child is priced at its list rate rather than the fallback.
    #[test]
    fn the_harnesses_default_models_are_listed() {
        let t = PriceTable::builtin();
        for listed in [
            "claude-opus-5-5[1m]",
            "opus[1m]",
            "gpt-6.1-sol",
            "gpt-6-astra",
            "gpt-5.6-sol",
            "google/gemini-3.5-flash",
            "gemini-3.6-flash-low",
            "github-copilot/gemini-3.1-pro-preview",
            "deepseek-v4-flash",
            "anthropic/claude-fable-5.1",
        ] {
            assert_eq!(t.rate(Some(listed)).1, Basis::Listed, "{listed}");
        }
        for unpriced in ["opencode/nemotron-3-ultra-free", "marion-canned"] {
            assert_eq!(t.rate(Some(unpriced)).1, Basis::Fallback, "{unpriced}");
        }
    }

    const OPERATOR: &str = "\
[[model]]
patterns = [\"claude-sonnet-4-6\"]
input = 1.0
output = 2.0
cache_read = 0.1
cache_write = 1.5

[[model]]
patterns = [\"acme/house-model*\"]
input = 0.5
output = 1.0
cache_read = 0.05
cache_write = 0.5
";

    /// **An operator's row wins over a built-in row** for the model both match, and the built-in
    /// rows still price every model the operator's do not name.
    #[test]
    fn an_operator_row_is_matched_before_the_built_in_rows() {
        let t = PriceTable::builtin().with_operator(OPERATOR).unwrap();
        assert_eq!(
            t.rate(Some("claude-sonnet-4-6")),
            (
                Rate {
                    input: 1.0,
                    output: 2.0,
                    cache_read: 0.1,
                    cache_write: 1.5
                },
                Basis::Listed
            )
        );
        assert_eq!(
            PriceTable::builtin()
                .rate(Some("claude-sonnet-4-6"))
                .0
                .input,
            3.0,
            "the built-in table is unchanged"
        );
        assert_eq!(
            t.rate(Some("gpt-5.4")),
            PriceTable::builtin().rate(Some("gpt-5.4"))
        );
        assert_eq!(t.rate(Some("goopus")).1, Basis::Fallback);
    }

    /// The guide's example operator row parses and prices the model it names.
    #[test]
    fn the_guides_example_operator_row_parses() {
        let guide = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/guide.md"),
        )
        .unwrap();
        let example = guide
            .split("```toml\n")
            .map(|b| b.split("```").next().unwrap())
            .find(|b| b.contains("acme/house-*"))
            .expect("the guide shows an operator row");
        let t = PriceTable::builtin().with_operator(example).unwrap();
        assert_eq!(t.rate(Some("acme/house-7b")).1, Basis::Listed);
    }

    /// **A model only the operator prices is listed, not an estimate**: it is their stated price.
    #[test]
    fn an_unknown_model_with_an_operator_row_is_listed() {
        let model = Some("acme/house-model-7b");
        assert_eq!(
            PriceTable::builtin().rate(model).1,
            Basis::Fallback,
            "no built-in row prices it"
        );
        let t = PriceTable::builtin().with_operator(OPERATOR).unwrap();
        let c = t.cost(model, &usage(1_000_000, 1_000_000, 0, 0));
        assert_eq!(c.basis, Some(Basis::Listed));
        assert_eq!(c.usd, Usd::from_micros(1_500_000));
        assert_eq!(c.to_string(), "$1.50", "no estimate mark");
        assert!(
            PriceTable::builtin().with_operator("").is_ok(),
            "an empty file adds nothing"
        );
    }

    /// **A malformed operator file is an error naming its line**, never a row quietly left out:
    /// a missing rate, a negative or non-numeric one, a row with no pattern, an unknown key, and a
    /// `fallback` (the operator adds rows, not a cheaper guess).
    #[test]
    fn a_malformed_operator_file_is_an_error_naming_its_line() {
        let row = |body: &str| format!("# mine\n\n[[model]]\n{body}\n");
        let full =
            "patterns = [\"m\"]\ninput = 1.0\noutput = 1.0\ncache_read = 1.0\ncache_write = 1.0";
        assert!(PriceTable::builtin().with_operator(&row(full)).is_ok());
        for (bad, says) in [
            (full.replace("input = 1.0\n", ""), "input"),
            (full.replace("output = 1.0", "output = -0.5"), "-0.5"),
            (full.replace("output = 1.0", "output = nan"), "NaN"),
            (full.replace("output = 1.0", "output = \"cheap\""), "cheap"),
            (full.replace("[\"m\"]", "[]"), "pattern"),
            (format!("{full}\nnote = \"x\""), "note"),
        ] {
            let e = PriceTable::builtin()
                .with_operator(&row(&bad))
                .expect_err(&bad);
            assert!(e.contains("line "), "{e}");
            assert!(e.contains(says), "{bad}: {e}");
        }
        let e = PriceTable::builtin()
            .with_operator(
                "fallback = { input = 0.0, output = 0.0, cache_read = 0.0, cache_write = 0.0 }",
            )
            .unwrap_err();
        assert!(e.contains("fallback"), "{e}");
        assert!(PriceTable::builtin().with_operator("[[model]\n").is_err());
    }

    #[test]
    fn a_glob_matches_stars_as_any_run_and_nothing_else() {
        assert!(glob("*a*b*", "xxaYYbzz"));
        assert!(glob("ab", "AB"));
        assert!(!glob("ab", "abc"));
        assert!(glob("a*", "a"));
        assert!(!glob("*aba", "ab"));
        assert!(glob("*", ""));
    }

    #[test]
    fn dollars_read_and_write_as_plain_numbers() {
        let u: Usd = serde_json::from_str("2.5").unwrap();
        assert_eq!(u, Usd::from_micros(2_500_000));
        assert_eq!(serde_json::to_string(&u).unwrap(), "2.5");
        assert_eq!(serde_json::from_str::<Usd>("3").unwrap().dollars(), 3.0);
        assert!(serde_json::from_str::<Usd>("-1").is_err());
        assert_eq!("$0.75".parse::<Usd>().unwrap(), Usd::from_micros(750_000));
        assert!("ten".parse::<Usd>().is_err());
        assert_eq!(Usd::from_micros(1_234_567).to_string(), "$1.23");
        assert_eq!(Usd::from_micros(420).to_string(), "$0.0004");
        let shown = |basis| {
            Cost {
                usd: Usd::from_micros(4_200_000),
                basis,
            }
            .to_string()
        };
        assert_eq!(shown(Some(Basis::Listed)), "$4.20");
        assert_eq!(shown(None), "$4.20");
        assert_eq!(shown(Some(Basis::Fallback)), "$4.20 (estimate)");
        let basis = Cost {
            usd: Usd::ZERO,
            basis: Some(Basis::Listed),
        }
        .plus(Cost {
            usd: Usd::ZERO,
            basis: Some(Basis::Fallback),
        })
        .basis;
        assert_eq!(basis, Some(Basis::Fallback));
    }
}
