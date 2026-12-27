//! Public KEI text prices for a rerun. Historical quota logs can reflect
//! account-specific rates and per-call rounding, including subscription usage.
use super::usage::Usage;
use serde_json::Value;
use std::collections::HashMap;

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

#[derive(Debug)]
pub(super) struct Catalog(HashMap<String, Option<Rate>>);

#[derive(Debug)]
struct Rate {
    groups: (f64, f64),
    unit: Unit,
}

#[derive(Debug)]
enum Unit {
    Request(f64),
    Token {
        input: f64,
        output_ratio: f64,
        read_ratio: f64,
        write_ratio: Option<f64>,
    },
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
    let mut prices = HashMap::new();
    for row in response["data"].as_array()? {
        let Some(name) = row["model_name"].as_str().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        // Reject ambiguous rows locally without losing prices of other models.
        prices
            .entry(name.to_owned())
            .and_modify(|entry| *entry = None)
            .or_insert_with(|| rate(row, &response));
    }
    Some(Catalog(prices))
}

impl Catalog {
    pub(super) fn models(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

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
        let unsupported = ("unsupported", None, None);
        if usage.calls == 0 {
            return ("no_receipts", None, None);
        }
        let Some(entry) = self.0.get(model) else {
            return ("unknown_model", None, None);
        };
        let Some(rate) = entry else {
            return unsupported;
        };
        let (kind, low, high) = match rate.unit {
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
                // OpenAI-compatible input already includes cache reads and writes.
                let reads = usage.cache_read_tokens.unwrap_or_default();
                let writes = usage.cache_write_tokens.unwrap_or_default();
                let Some(rest) = prompt
                    .checked_sub(reads)
                    .and_then(|n| n.checked_sub(writes))
                else {
                    return incomplete;
                };
                // Bound the previous cache mix and a cold rerun. Missing counters
                // can each claim the remaining input, but never the same token twice.
                let known = reads as f64 * read_ratio + writes as f64 * write_ratio.unwrap_or(1.25);
                let read = if usage.cache_read_tokens.is_none() {
                    read_ratio
                } else {
                    1.0
                };
                let write = if usage.cache_write_tokens.is_none() {
                    write_ratio.unwrap_or(1.0)
                } else {
                    1.0
                };
                let low = (known + rest as f64 * read.min(write).min(1.0)).min(prompt as f64);
                let high = (known + rest as f64 * read.max(write).max(1.0)).max(prompt as f64);
                let completion = output as f64 * output_ratio;
                (
                    "token",
                    (low + completion) * input,
                    (high + completion) * input,
                )
            }
        };
        let low = low * rate.groups.0;
        let high = high * rate.groups.1;
        if low.is_finite() && high.is_finite() {
            (kind, Some(low), Some(high))
        } else {
            unsupported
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
