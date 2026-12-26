//! Provider counters. A missing cache counter is distinct from a reported zero.
use crate::LlmProtocol;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelUsage {
    /// Effective name for existing consumers: last provider-reported name, or the
    /// request name when the provider omits it.
    pub model: String,
    /// Model sent on the HTTP attempt that produced this receipt, including fallback routes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_model: Option<String>,
    /// Last nonempty model field actually observed on the response. Old receipts
    /// only had an effective name, so their request/response provenance stays unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reported_model: Option<String>,
    pub protocol: LlmProtocol,
    /// Receipt identifier supplied by the gateway, for matching a local
    /// usage event to the provider's billing and routing log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// The returned HTTP x-gateway-request-id, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_request_id: Option<String>,
    /// The returned x-upstream-request-id, falling back to x-request-id
    /// when distinct from request_id.
    /// Its source depends on which intermediaries supplied or relayed the header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_request_id: Option<String>,
    /// The ID on the provider's Responses object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response_id: Option<String>,
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

impl ModelUsage {
    pub(crate) fn new(model: &str, protocol: LlmProtocol) -> Self {
        Self {
            model: model.to_owned(),
            requested_model: Some(model.to_owned()),
            reported_model: None,
            protocol,
            request_id: None,
            gateway_request_id: None,
            upstream_request_id: None,
            response_id: None,
            input_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            output_tokens: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_request_id(mut self, headers: &reqwest::header::HeaderMap) -> Self {
        self.observe_headers(headers);
        self
    }

    /// Returns whether request_id came from an explicit x-oneapi-request-id.
    pub(crate) fn observe_headers(&mut self, headers: &reqwest::header::HeaderMap) -> bool {
        let header_id =
            |name: &'static str| {
                headers.get(name)?.to_str().ok().filter(|value| {
                    !value.is_empty() && value.bytes().all(|b| b.is_ascii_graphic())
                })
            };
        let returned_id = header_id("x-request-id");
        let oneapi = header_id("x-oneapi-request-id");
        self.request_id = oneapi.or(returned_id).map(str::to_owned);
        self.gateway_request_id = header_id("x-gateway-request-id").map(str::to_owned);
        self.upstream_request_id = header_id("x-upstream-request-id")
            .or_else(|| returned_id.filter(|id| Some(*id) != self.request_id.as_deref()))
            .map(str::to_owned);
        oneapi.is_some()
    }

    /// Gateways can send cumulative snapshots on several chunks or only on the
    /// empty-choices trailer. Updating individual counters avoids double counting.
    pub(crate) fn observe(&mut self, model: Option<&str>, usage: &Value, gemini: &Value) {
        if let Some(name) =
            model.filter(|m| !m.is_empty() && self.reported_model.as_deref() != Some(*m))
        {
            self.reported_model = Some(name.to_owned());
            if self.model != name {
                name.clone_into(&mut self.model);
            }
        }
        if usage.is_null() && gemini.is_null() {
            return;
        }
        let (input, output, details) = match self.protocol {
            LlmProtocol::ChatCompletions => (
                "prompt_tokens",
                "completion_tokens",
                "prompt_tokens_details",
            ),
            LlmProtocol::Responses => ("input_tokens", "output_tokens", "input_tokens_details"),
        };
        let hit = usage["prompt_cache_hit_tokens"].as_u64();
        let miss = usage["prompt_cache_miss_tokens"].as_u64();
        self.input_tokens = usage[input]
            .as_u64()
            .or_else(|| hit?.checked_add(miss?))
            .or_else(|| gemini["promptTokenCount"].as_u64())
            .or(self.input_tokens);
        self.cache_read_tokens = usage[details]["cached_tokens"]
            .as_u64()
            .or(hit)
            .or_else(|| usage["cached_tokens"].as_u64())
            .or_else(|| gemini["cachedContentTokenCount"].as_u64())
            .or(self.cache_read_tokens);
        self.cache_write_tokens = usage[details]["cache_write_tokens"]
            .as_u64()
            .or_else(|| usage[details]["cached_creation_tokens"].as_u64())
            .or_else(|| usage["cache_creation_input_tokens"].as_u64())
            .or(self.cache_write_tokens);
        self.output_tokens = usage[output]
            .as_u64()
            .or_else(|| {
                gemini["candidatesTokenCount"]
                    .as_u64()?
                    .checked_add(gemini["thoughtsTokenCount"].as_u64().unwrap_or(0))
            })
            .or(self.output_tokens);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn local_receipt_prefers_gateway_id_and_reads_older_events() {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("x-request-id", "upstream-1".parse().unwrap());
        headers.insert("x-oneapi-request-id", "kei-1".parse().unwrap());
        headers.insert("x-gateway-request-id", "gateway-1".parse().unwrap());
        headers.insert("x-unrelated-header", "do-not-record".parse().unwrap());
        let receipt = ModelUsage::new("gpt", LlmProtocol::Responses).with_request_id(&headers);
        assert_eq!(receipt.request_id.as_deref(), Some("kei-1"));
        assert_eq!(receipt.upstream_request_id.as_deref(), Some("upstream-1"));
        assert_eq!(receipt.gateway_request_id.as_deref(), Some("gateway-1"));
        assert!(!serde_json::to_string(&receipt)
            .unwrap()
            .contains("do-not-record"));
        headers.insert("x-oneapi-request-id", "upstream-1".parse().unwrap());
        assert!(receipt
            .clone()
            .with_request_id(&headers)
            .upstream_request_id
            .is_none());
        headers.remove("x-oneapi-request-id");
        let direct = receipt.with_request_id(&headers);
        assert_eq!(direct.request_id.as_deref(), Some("upstream-1"));
        assert!(direct.upstream_request_id.is_none());
        assert_eq!(direct.gateway_request_id.as_deref(), Some("gateway-1"));
        let legacy: ModelUsage = serde_json::from_value(
            json!({"model":"gpt","protocol":"responses","input_tokens":4200}),
        )
        .unwrap();
        assert!(legacy.request_id.is_none());
        assert!(legacy.upstream_request_id.is_none());
        assert!(legacy.gateway_request_id.is_none());
        assert!(legacy.response_id.is_none());
        assert!(legacy.requested_model.is_none());
        assert!(legacy.reported_model.is_none());
        assert!(!serde_json::to_string(&legacy).unwrap().contains("_id"));
    }

    #[test]
    fn model_labels_keep_the_wire_request_and_only_observed_response_names() {
        let mut meter = ModelUsage::new("requested-alias", LlmProtocol::ChatCompletions);
        meter.observe(None, &json!({"prompt_tokens":10}), &Value::Null);
        assert_eq!(meter.model, "requested-alias");
        assert_eq!(meter.requested_model.as_deref(), Some("requested-alias"));
        assert_eq!(meter.reported_model, None);
        meter.observe(Some("requested-alias"), &Value::Null, &Value::Null);
        assert_eq!(meter.reported_model.as_deref(), Some("requested-alias"));
        meter.observe(Some("upstream-label"), &Value::Null, &Value::Null);
        meter.observe(Some(""), &json!({"completion_tokens":1}), &Value::Null);
        assert_eq!(meter.model, "upstream-label");
        assert_eq!(meter.requested_model.as_deref(), Some("requested-alias"));
        assert_eq!(meter.reported_model.as_deref(), Some("upstream-label"));
    }

    #[test]
    fn reports_native_counters_and_preserves_partial_snapshots() {
        let mut meter = ModelUsage::new("deepseek", LlmProtocol::ChatCompletions);
        let snap = json!({"prompt_cache_hit_tokens":40,"prompt_cache_miss_tokens":20});
        for _ in 0..2 {
            meter.observe(None, &snap, &Value::Null);
        }
        meter.observe(None, &json!({"completion_tokens":8}), &Value::Null);
        assert_eq!(
            (
                meter.input_tokens,
                meter.cache_read_tokens,
                meter.output_tokens
            ),
            (Some(60), Some(40), Some(8))
        );
        assert_eq!(meter.cache_write_tokens, None);
        meter.observe(
            None,
            &json!({"prompt_tokens_details":{"cached_creation_tokens":12}}),
            &Value::Null,
        );
        assert_eq!(meter.cache_write_tokens, Some(12));

        let mut gemini = ModelUsage::new("gemini", LlmProtocol::Responses);
        gemini.observe(
            None,
            &Value::Null,
            &json!({"promptTokenCount":30,"candidatesTokenCount":2,"thoughtsTokenCount":3}),
        );
        assert_eq!(gemini.cache_read_tokens, None);
        gemini.observe(None, &Value::Null, &json!({"cachedContentTokenCount":0}));
        assert_eq!(
            (
                gemini.input_tokens,
                gemini.cache_read_tokens,
                gemini.output_tokens
            ),
            (Some(30), Some(0), Some(5))
        );
    }
}
