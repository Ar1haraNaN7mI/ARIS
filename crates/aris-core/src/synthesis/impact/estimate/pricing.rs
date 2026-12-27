//! Public KEI text prices for receipts and reruns. Historical quota logs can reflect
//! account-specific rates and per-call rounding, including subscription usage.
use super::usage::Usage;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};

// ArkAPI setting/ratio_setting/cache_ratio.go, GetCreateCacheRatio.
const DEFAULT_WRITE: f64 = 1.25;

/// Format a nonnegative quote as a copyable USD budget. As in the web UI,
/// round up to eight decimals except for noise tolerated by the budget check.
pub fn upper_usd(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "未完整计价".into();
    }
    if value == 0.0 {
        return "$0.00".into();
    }
    let scaled = value * 1e8;
    let lower = scaled.floor() / 1e8;
    let upper = if !scaled.is_finite() {
        value
    } else if value - lower <= value * 8.0 * f64::EPSILON {
        lower
    } else {
        scaled.ceil() / 1e8
    };
    // Keep at least cents and omit thousands separators for --budget-usd.
    let mut text = format!("${upper:.8}");
    text.truncate(text.trim_end_matches('0').len().max(text.len() - 6));
    text
}

pub(super) fn model_id(name: &str) -> String {
    format!("{:x}", Sha256::digest(name.as_bytes()))
}

// Only hashed model names, numeric prices and the applicable group range can
// cross the persistence boundary. Keep unsupported rows for live diagnostics.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Catalog {
    rates: BTreeMap<String, Rate>,
    #[serde(skip)]
    unsupported: HashSet<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rate {
    groups: (f64, f64),
    unit: Unit,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum Unit {
    Request(f64),
    Token {
        input: f64,
        output_ratio: f64,
        read_ratio: f64,
        write_ratio: Option<f64>,
    },
}

impl Rate {
    fn valid(&self) -> bool {
        let valid = |n: f64| n.is_finite() && n >= 0.;
        valid(self.groups.0)
            && valid(self.groups.1)
            && self.groups.0 <= self.groups.1
            && match self.unit {
                Unit::Request(price) => valid(price),
                Unit::Token {
                    input,
                    output_ratio,
                    read_ratio,
                    write_ratio,
                } => {
                    valid(input)
                        && valid(output_ratio)
                        && valid(read_ratio)
                        && write_ratio.is_none_or(valid)
                }
            }
    }

    fn group_range(&self, low: f64, high: f64) -> Option<(f64, f64)> {
        let low = low * self.groups.0;
        let high = high * self.groups.1;
        (low.is_finite() && high.is_finite()).then_some((low, high))
    }
}

// Both supported OpenAI-compatible protocols include reads and writes in the
// input total. A missing counter may account for the unclassified remainder,
// but two counters can never both claim the same token.
fn input_bounds(
    prompt: u64,
    reads: Option<u64>,
    writes: Option<u64>,
    read_ratio: f64,
    write_ratio: f64,
) -> Option<(f64, f64)> {
    let read = if reads.is_none() { read_ratio } else { 1. };
    let write = if writes.is_none() { write_ratio } else { 1. };
    let reads = reads.unwrap_or_default();
    let writes = writes.unwrap_or_default();
    let rest = prompt.checked_sub(reads)?.checked_sub(writes)? as f64;
    let known = reads as f64 * read_ratio + writes as f64 * write_ratio;
    Some((
        known + rest * read.min(write).min(1.),
        known + rest * read.max(write).max(1.),
    ))
}

fn nonnegative(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite() && *v >= 0.0)
}

fn rate(row: &Value, catalog: &Value) -> Option<Rate> {
    // A tiered expression overrides even a populated model_price/model_ratio.
    let mode = &row["billing_mode"];
    let expr = &row["billing_expr"];
    if (!mode.is_null() && mode != "" && mode != "ratio") || (!expr.is_null() && expr != "") {
        return None;
    }
    let unit = match row["quota_type"].as_u64()? {
        1 => Unit::Request(nonnegative(&row["model_price"])?),
        0 => Unit::Token {
            input: nonnegative(&row["model_ratio"])? * 2.0 / 1_000_000.0,
            output_ratio: nonnegative(&row["completion_ratio"])?,
            read_ratio: if row["cache_ratio"].is_null() {
                1.0
            } else {
                nonnegative(&row["cache_ratio"])?
            },
            write_ratio: if row["create_cache_ratio"].is_null() {
                None
            } else {
                Some(nonnegative(&row["create_cache_ratio"])?)
            },
        },
        _ => return None,
    };

    // KEI expands "all" in /api/pricing. "auto" is a routing choice, not a
    // separately priced group. Never include unrelated groups from the catalog.
    let ratios = catalog["group_ratio"].as_object()?;
    let mut low = f64::INFINITY;
    let mut high = 0.0_f64;
    for name in row["enable_groups"].as_array()? {
        let name = name.as_str()?;
        if matches!(name, "" | "all" | "auto") {
            continue;
        }
        let ratio = match ratios.get(name) {
            Some(value) => nonnegative(value)?,
            None => 1.0, // ArkAPI GetGroupRatio fallback for an unconfigured group.
        };
        low = low.min(ratio);
        high = high.max(ratio);
    }
    low.is_finite().then_some(Rate {
        groups: (low, high),
        unit,
    })
}

pub(super) fn parse(data: &[u8]) -> Option<Catalog> {
    let response: Value = serde_json::from_slice(data).ok()?;
    if response["success"] != true {
        return None;
    }
    let mut prices = Catalog::default();
    for row in response["data"].as_array()? {
        let Some(name) = row["model_name"].as_str().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        // Reject ambiguous rows locally without losing prices of other models.
        let id = model_id(name);
        if prices.unsupported.contains(&id) || prices.rates.remove(&id).is_some() {
            prices.unsupported.insert(id);
        } else if let Some(rate) = rate(row, &response).filter(Rate::valid) {
            prices.rates.insert(id, rate);
        } else {
            prices.unsupported.insert(id);
        }
    }
    Some(prices)
}

/// Keep the single public rate that applied when the request was admitted.
/// A concurrent price refresh must not reprice an in-flight request.
pub(crate) struct BudgetRate(Rate);

impl BudgetRate {
    /// Use the exact same 10k input + 2k output comparison as the planner.
    /// Fixed per-call prices are known before dispatch and need no token estimate.
    pub(crate) fn reservation(&self) -> Option<(f64, bool)> {
        let high = self.0.quote(&super::reference::sample()).2?;
        Some((high, matches!(self.0.unit, Unit::Request(_))))
    }

    pub(crate) fn get(home: &std::path::Path, model: &str) -> Option<Self> {
        let (_, mut catalog) = super::reference::cached_catalog(home)?;
        catalog.rates.remove(&model_id(model)).map(Self)
    }

    pub(crate) fn high(&self, usage: &aris_llm::ModelUsage) -> Option<f64> {
        self.0.observed(usage).map(|(_, high)| high)
    }
}

impl Catalog {
    pub(super) fn has_rate(&self, model: &str) -> bool {
        self.rates.contains_key(&model_id(model))
    }

    pub(super) fn samples(&self, usage: &Usage) -> BTreeMap<String, f64> {
        self.rates
            .iter()
            .filter_map(|(id, rate)| Some((id.clone(), rate.quote(usage).2?)))
            .collect()
    }

    // Ignore a damaged model entry without discarding valid neighbors. A
    // persisted rate and its dispatch sample must come from the same quote.
    pub(super) fn validated(
        mut self,
        samples: &BTreeMap<String, f64>,
        usage: &Usage,
    ) -> Option<Self> {
        self.rates.retain(|id, rate| {
            id.len() == 64
                && id.bytes().all(|b| b.is_ascii_hexdigit())
                && rate.valid()
                && rate
                    .quote(usage)
                    .2
                    .zip(samples.get(id))
                    .is_some_and(|(high, &sample)| {
                        (high - sample).abs() <= high * 8. * f64::EPSILON
                    })
        });
        (!self.rates.is_empty()).then_some(self)
    }

    /// Price exactly one receipt. Reported cache tokens are already included
    /// in OpenAI-compatible input totals. Only the unclassified remainder can
    /// vary when a provider omits a counter. No cold run or fallback is added.
    pub(super) fn observed(&self, model: &str, usage: &aris_llm::ModelUsage) -> Option<(f64, f64)> {
        self.rates.get(&model_id(model))?.observed(usage)
    }
}

/// Anonymous counters are sufficient to reprice one observed request.
/// Deliberately exclude the gateway's request IDs and provider model aliases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReceiptCounts {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub read: Option<u64>,
    pub write: Option<u64>,
}

impl From<&aris_llm::ModelUsage> for ReceiptCounts {
    fn from(usage: &aris_llm::ModelUsage) -> Self {
        Self {
            input: usage.input_tokens,
            output: usage.output_tokens,
            read: usage.cache_read_tokens,
            write: usage.cache_write_tokens,
        }
    }
}

pub(crate) struct ReceiptPrices(Catalog);

impl ReceiptPrices {
    pub(crate) fn cached(home: &std::path::Path) -> Option<Self> {
        super::reference::cached_catalog(home).map(|(_, catalog)| Self(catalog))
    }

    /// Price the whole turn before rounding. Keep per-request rates,
    /// group ranges and cache semantics identical to the usage inspector.
    pub(crate) fn high_microusd(&self, model: &str, rows: &[ReceiptCounts]) -> Option<u64> {
        self.combined_high_microusd([(model, rows)])
    }

    /// Round once per dispatch. Rounding tiny prices up once per lane
    /// would systematically penalize teams with more participants.
    pub(crate) fn combined_high_microusd<'a>(
        &self,
        turns: impl IntoIterator<Item = (&'a str, &'a [ReceiptCounts])>,
    ) -> Option<u64> {
        let mut usd = 0.;
        let mut any = false;
        for (model, rows) in turns {
            if rows.is_empty() {
                return None;
            }
            any = true;
            let rate = self.0.rates.get(&model_id(model))?;
            for row in rows {
                usd += rate.counts(row)?.1;
            }
        }
        if !any {
            return None;
        }
        let amount = usd * 1e6;
        if !amount.is_finite() || amount < 0. || amount >= u64::MAX as f64 {
            return None;
        }
        let lower = amount.floor();
        let rounded = if amount - lower <= amount * 8. * f64::EPSILON {
            lower
        } else {
            amount.ceil()
        };
        Some(rounded as u64)
    }
}

impl Rate {
    fn observed(&self, usage: &aris_llm::ModelUsage) -> Option<(f64, f64)> {
        self.counts(&usage.into())
    }

    fn counts(&self, usage: &ReceiptCounts) -> Option<(f64, f64)> {
        let (low, high) = match self.unit {
            Unit::Request(price) => (price, price),
            Unit::Token {
                input,
                output_ratio,
                read_ratio,
                write_ratio,
            } => {
                let (low, high) = input_bounds(
                    usage.input?,
                    usage.read,
                    usage.write,
                    read_ratio,
                    write_ratio.unwrap_or(DEFAULT_WRITE),
                )?;
                let completion = usage.output? as f64 * output_ratio;
                ((low + completion) * input, (high + completion) * input)
            }
        };
        self.group_range(low, high)
    }
}

impl Catalog {
    /// The cheapest path may be a single successful backup. The conservative
    /// estimate includes a full set of attempts on *every* direct route.
    /// An unknown backup price invalidates the lane for budgeted dispatch.
    pub(super) fn quote_routes(
        &self,
        primary: &str,
        backups: &[String],
        usage: &Usage,
    ) -> (&'static str, Option<f64>, Option<f64>) {
        let first = self.quote(primary, usage);
        let (kind, Some(mut low), Some(mut high)) = first else {
            return first;
        };
        for model in backups {
            let next = self.quote(model, usage);
            let (_, Some(min), Some(max)) = next else {
                return next;
            };
            low = low.min(min);
            high += max;
        }
        if !high.is_finite() {
            return ("unsupported", None, None);
        }
        (kind, Some(low), Some(high))
    }

    pub(super) fn quote(
        &self,
        model: &str,
        usage: &Usage,
    ) -> (&'static str, Option<f64>, Option<f64>) {
        if usage.calls == 0 {
            return ("no_receipts", None, None);
        }
        let id = model_id(model);
        match self.rates.get(&id) {
            Some(rate) => rate.quote(usage),
            None if self.unsupported.contains(&id) => ("unsupported", None, None),
            None => ("unknown_model", None, None),
        }
    }
}

impl Rate {
    fn quote(&self, usage: &Usage) -> (&'static str, Option<f64>, Option<f64>) {
        let (kind, low, high) = match self.unit {
            Unit::Request(price) => {
                // A logical call can have several transport attempts. Some
                // retries fail before billing, others return billable usage.
                (
                    "request",
                    price * usage.calls as f64,
                    price * usage.attempts.max(usage.calls) as f64,
                )
            }
            Unit::Token {
                input,
                output_ratio,
                read_ratio,
                write_ratio,
            } => {
                let incomplete = ("incomplete_usage", None, None);
                let (Some(prompt), Some(output)) = (usage.input_tokens, usage.output_tokens) else {
                    return incomplete;
                };
                // Preserve the existing dispatch policy: project unreported
                // writes only for a model with an explicit write rate.
                let writes = usage
                    .cache_write_tokens
                    .or_else(|| write_ratio.is_none().then_some(0));
                let Some((low, high)) = input_bounds(
                    prompt,
                    usage.cache_read_tokens,
                    writes,
                    read_ratio,
                    write_ratio.unwrap_or(DEFAULT_WRITE),
                ) else {
                    return incomplete;
                };
                let completion = output as f64 * output_ratio;
                (
                    "token",
                    (low.min(prompt as f64) + completion) * input,
                    (high.max(prompt as f64) + completion) * input,
                )
            }
        };
        if let Some((low, high)) = self.group_range(low, high) {
            (kind, Some(low), Some(high))
        } else {
            ("unsupported", None, None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upper_quotes_round_up_without_charging_for_float_noise() {
        for (value, expected) in [
            (0., "$0.00"),
            (-0., "$0.00"),
            (0.001000004, "$0.00100001"),
            (0.00100001, "$0.00100001"),
            (0.00100001000001, "$0.00100002"),
            (0.1 + 0.2, "$0.30"),
            (0.0000000001, "$0.00000001"),
            (f64::MIN_POSITIVE, "$0.00000001"),
            (1234.999999999, "$1235.00"),
        ] {
            let rendered = upper_usd(value);
            assert_eq!(rendered, expected);
            let copied = rendered[1..].parse::<f64>().unwrap();
            assert!(copied >= value || value - copied <= value * 8.0 * f64::EPSILON);
        }
        for value in [-0.1, f64::NAN, f64::INFINITY] {
            assert_eq!(upper_usd(value), "未完整计价");
        }
    }

    fn catalog() -> Catalog {
        let data = json!({
            "success": true,
            "group_ratio": {"a": 0.8, "b": 1.0, "ignored": 16, "auto": 0.0},
            "data": [
                {"model_name":"text","quota_type":0,"enable_groups":["auto","b","a"],
                 "model_ratio":1.25,"completion_ratio":4,"cache_ratio":0.1},
                {"model_name":"cache","quota_type":0,"enable_groups":["b"],
                 "model_ratio":1,"completion_ratio":2,"cache_ratio":0,"create_cache_ratio":1.5},
                {"model_name":"flat","quota_type":1,"enable_groups":["a","b"],"model_price":0.25},
                {"model_name":"tier","quota_type":1,"enable_groups":["a"],"model_price":0.25,
                 "billing_mode":"tiered_expr","billing_expr":"custom"},
                {"model_name":"negative","quota_type":1,"enable_groups":["b"],"model_price":-1},
                {"model_name":"free","quota_type":1,"enable_groups":["b"],"model_price":0}
            ]
        });
        parse(&serde_json::to_vec(&data).unwrap()).unwrap()
    }

    fn check(actual: (&str, Option<f64>, Option<f64>), status: &str, low: f64, high: f64) {
        assert_eq!(actual.0, status);
        assert!((actual.1.unwrap() - low).abs() < 1e-12, "{actual:?}");
        assert!((actual.2.unwrap() - high).abs() < 1e-12, "{actual:?}");
    }

    fn receipt(reads: Option<u64>, writes: Option<u64>) -> aris_llm::ModelUsage {
        serde_json::from_value(json!({
            "model":"reported-alias", "protocol":"responses",
            "input_tokens":1000, "output_tokens":200,
            "cache_read_tokens":reads, "cache_write_tokens":writes,
        }))
        .unwrap()
    }

    fn check_observed(actual: Option<(f64, f64)>, low: f64, high: f64) {
        let (min, max) = actual.unwrap();
        assert!((min - low).abs() < 1e-12, "{actual:?}");
        assert!((max - high).abs() < 1e-12, "{actual:?}");
    }

    #[test]
    fn whole_turn_estimates_keep_per_call_charges_and_cache_boundaries() {
        let prices = ReceiptPrices(catalog());
        let first = ReceiptCounts::from(&receipt(Some(600), Some(0)));
        let second = ReceiptCounts::from(&receipt(None, None));
        let rows = [first, second];
        assert_eq!(prices.high_microusd("flat", &rows), Some(500_000));
        assert_eq!(prices.high_microusd("free", &rows), Some(0));
        assert_eq!(prices.high_microusd("unknown", &rows), None);
        assert_eq!(prices.high_microusd("tier", &rows), None);
        assert_eq!(prices.high_microusd("flat", &[]), None);
        // Rate 2 micro-USD, read 0x, unknown write up to 1.5x, output 2x.
        assert_eq!(prices.high_microusd("cache", &rows), Some(5400));
        let mut broken = rows;
        broken[1].read = Some(5000);
        assert_eq!(prices.high_microusd("cache", &broken), None);
    }

    #[test]
    fn observed_charges_only_the_receipt_mix_even_when_a_cold_run_would_differ() {
        let prices = catalog();
        let mut usage = receipt(Some(600), Some(0));
        check_observed(prices.observed("text", &usage), 0.00252, 0.00315);
        usage.cache_write_tokens = Some(100);
        // 300 uncached + 60 read + 125 written + 800 output-equivalent.
        check_observed(prices.observed("text", &usage), 0.00257, 0.0032125);
        usage.cache_write_tokens = None;
        // Only the remaining 400 can be writes at ArkAPI's default 1.25.
        check_observed(prices.observed("text", &usage), 0.00252, 0.0034);
        usage.output_tokens = Some(0);
        usage.cache_write_tokens = Some(400);
        check_observed(prices.observed("cache", &usage), 0.0012, 0.0012);
        usage.cache_read_tokens = Some(0);
        usage.cache_write_tokens = Some(1000);
        check_observed(prices.observed("cache", &usage), 0.003, 0.003);
    }

    #[test]
    fn missing_counters_bound_only_unclassified_tokens_and_invalid_usage_is_unpriced() {
        let prices = catalog();
        let mut usage = receipt(None, None);
        usage.output_tokens = Some(0);
        check_observed(prices.observed("cache", &usage), 0., 0.003);
        usage.cache_write_tokens = Some(400);
        check_observed(prices.observed("cache", &usage), 0.0012, 0.0024);
        usage.cache_read_tokens = Some(601);
        assert_eq!(prices.observed("cache", &usage), None);
        usage.cache_read_tokens = Some(u64::MAX);
        assert_eq!(prices.observed("cache", &usage), None);
        usage.cache_read_tokens = None;
        usage.output_tokens = None;
        assert_eq!(prices.observed("cache", &usage), None);
        usage.output_tokens = Some(50);
        usage.input_tokens = None;
        assert_eq!(prices.observed("cache", &usage), None);
    }

    #[test]
    fn observed_flat_price_is_one_request_and_unknown_prices_stay_unknown() {
        let prices = catalog();
        let usage = serde_json::from_value(json!({"model":"flat","protocol":"responses"})).unwrap();
        check_observed(prices.observed("flat", &usage), 0.2, 0.25);
        check_observed(prices.observed("free", &usage), 0., 0.);
        for model in ["flat-other", "tier", "negative"] {
            assert_eq!(prices.observed(model, &usage), None);
        }
    }

    #[test]
    fn failover_prices_each_direct_route_and_rejects_incomplete_budgets() {
        let usage = Usage {
            calls: 1,
            attempts: 1,
            input_tokens: Some(1_000),
            output_tokens: Some(200),
            cache_read_tokens: Some(600),
            ..Usage::default()
        };
        let prices = catalog();
        check(
            prices.quote_routes("flat", &["text".into()], &usage),
            "request",
            0.00252,
            0.2545,
        );
        check(
            prices.quote_routes("text", &["flat".into(), "free".into()], &usage),
            "token",
            0.,
            0.2545,
        );
        assert_eq!(
            prices.quote_routes("flat", &["unknown".into()], &usage),
            ("unknown_model", None, None)
        );
        assert_eq!(
            prices.quote_routes("text", &["tier".into()], &usage),
            ("unsupported", None, None)
        );
    }

    #[test]
    fn text_prices_span_enabled_groups_and_cold_rerun() {
        let usage = Usage {
            calls: 1,
            input_tokens: Some(1_000),
            output_tokens: Some(200),
            cache_read_tokens: Some(600),
            ..Usage::default()
        };
        // (400 + 600*0.1 + 200*4) * 2.5 * 0.8 vs (1000 + 200*4) * 2.5 per million.
        check(catalog().quote("text", &usage), "token", 0.00252, 0.0045);
    }

    #[test]
    fn missing_cache_counts_differ_from_explicit_zero_and_never_overlap() {
        let prices = catalog();
        let mut usage = Usage {
            calls: 1,
            input_tokens: Some(1_000),
            output_tokens: Some(0),
            ..Usage::default()
        };
        check(prices.quote("cache", &usage), "token", 0.0, 0.003);
        usage.cache_read_tokens = Some(0);
        usage.cache_write_tokens = Some(0);
        check(prices.quote("cache", &usage), "token", 0.002, 0.002);
        usage.cache_read_tokens = Some(600);
        usage.cache_write_tokens = Some(400);
        check(prices.quote("cache", &usage), "token", 0.0012, 0.002);
        usage.cache_write_tokens = Some(401);
        assert_eq!(
            prices.quote("cache", &usage),
            ("incomplete_usage", None, None)
        );
    }

    #[test]
    fn per_request_spans_logical_calls_and_retries_without_token_counters() {
        let prices = catalog();
        let usage = Usage {
            calls: 2,
            attempts: 3,
            ..Usage::default()
        };
        check(prices.quote("flat", &usage), "request", 0.4, 0.75);
        check(prices.quote("free", &usage), "request", 0.0, 0.0);
        assert_eq!(
            prices.quote("text", &usage),
            ("incomplete_usage", None, None)
        );
    }

    #[test]
    fn invalid_or_unavailable_prices_do_not_become_zero() {
        assert!(parse(b"not json").is_none());
        assert!(parse(br#"{"success":false,"data":[]}"#).is_none());
        let prices = catalog();
        assert_eq!(
            prices.quote("flat", &Usage::default()),
            ("no_receipts", None, None)
        );
        let usage = Usage {
            calls: 1,
            ..Usage::default()
        };
        for model in ["tier", "negative"] {
            assert_eq!(prices.quote(model, &usage), ("unsupported", None, None));
        }
        assert_eq!(
            prices.quote("text-plus", &usage),
            ("unknown_model", None, None)
        );
    }
}
