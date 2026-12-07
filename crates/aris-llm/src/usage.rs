//! Provider counters. A missing cache counter is distinct from a reported zero.
use crate::LlmProtocol;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelUsage {
    pub model: String,
    pub protocol: LlmProtocol,
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

impl ModelUsage {
    pub(crate) fn new(model: &str, protocol: LlmProtocol) -> Self {
        Self {
            model: model.to_owned(),
            protocol,
            input_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            output_tokens: None,
        }
    }

    /// Gateways can send cumulative snapshots on several chunks or only on the
    /// empty-choices trailer. Updating individual counters avoids double counting.
    pub(crate) fn observe(&mut self, model: Option<&str>, usage: &Value, gemini: &Value) {
        if let Some(name) = model.filter(|m| !m.is_empty() && *m != self.model) {
            self.model = name.to_owned();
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
