use crate::{LlmBackend, LlmProtocol};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFamily {
    Deepseek,
    Grok,
    Gemini,
    Gpt,
    Glm,
    Kimi,
}

impl ModelFamily {
    pub const ALL: [Self; 6] = [
        Self::Deepseek,
        Self::Grok,
        Self::Gemini,
        Self::Gpt,
        Self::Glm,
        Self::Kimi,
    ];

    pub fn id(self) -> &'static str {
        match self {
            Self::Deepseek => "deepseek",
            Self::Grok => "grok",
            Self::Gemini => "gemini",
            Self::Gpt => "gpt",
            Self::Glm => "glm",
            Self::Kimi => "kimi",
        }
    }

    fn from_model(model: &str) -> Option<Self> {
        let name = model.rsplit('/').next()?.to_ascii_lowercase();
        match name.split(['-', ':']).next()? {
            "gpt" | "codex" | "chatgpt" | "o1" | "o3" | "o4" => Some(Self::Gpt),
            "grok" => Some(Self::Grok),
            "gemini" => Some(Self::Gemini),
            "deepseek" => Some(Self::Deepseek),
            "glm" | "chatglm" => Some(Self::Glm),
            "kimi" | "moonshot" => Some(Self::Kimi),
            _ => None,
        }
    }
}

/// Opaque, restart-stable scope for a conversation or a workspace service.
/// The gateway never receives the workspace path or the underlying lane ID.
pub fn prompt_cache_scope(workspace: &Path, lane: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(workspace.as_os_str().as_encoded_bytes());
    digest.update([0]);
    digest.update(lane.as_bytes());
    format!("{:x}", digest.finalize())
}

pub(crate) fn route_family(
    backend: LlmBackend,
    url: &str,
    model: &str,
    declared: Option<ModelFamily>,
) -> Option<ModelFamily> {
    if backend.is_local() {
        return None;
    }
    if backend == LlmBackend::Kei {
        return declared.or_else(|| ModelFamily::from_model(model));
    }
    if backend == LlmBackend::DeepSeek {
        return Some(ModelFamily::Deepseek);
    }
    let url = reqwest::Url::parse(url).ok()?;
    match url.host_str()? {
        "kei-code.com" => declared.or_else(|| ModelFamily::from_model(model)),
        "api.openai.com" => Some(ModelFamily::Gpt),
        "api.x.ai" | "api.grok.com" => Some(ModelFamily::Grok),
        "generativelanguage.googleapis.com" => Some(ModelFamily::Gemini),
        "api.deepseek.com" => Some(ModelFamily::Deepseek),
        "api.z.ai" | "open.bigmodel.cn" => Some(ModelFamily::Glm),
        "api.moonshot.ai" | "api.moonshot.cn" | "api.kimi.com" => Some(ModelFamily::Kimi),
        _ => None,
    }
}

impl crate::LlmConfig {
    /// Native reasoning and encrypted items can be replayed only on their
    /// original route. Visible text and tool calls are portable history.
    pub(crate) fn replay_route(&self) -> String {
        let mut digest = Sha256::new();
        let protocol = match self.protocol {
            LlmProtocol::Responses => "responses",
            LlmProtocol::ChatCompletions => "chat_completions",
        };
        for part in [
            self.base_url.trim_end_matches('/'),
            &self.model,
            protocol,
            &self.api_key,
        ] {
            digest.update(part.as_bytes());
            digest.update([0]);
        }
        format!("{:x}", digest.finalize())
    }

    pub(crate) fn cache_family(&self) -> Option<ModelFamily> {
        route_family(self.backend, &self.base_url, &self.model, self.model_family)
    }

    pub(crate) fn is_kei_gpt(&self) -> bool {
        (self.backend == LlmBackend::Kei
            || reqwest::Url::parse(&self.base_url)
                .is_ok_and(|url| url.host_str() == Some("kei-code.com")))
            && self.cache_family() == Some(ModelFamily::Gpt)
    }

    pub fn with_protocol(mut self, preference: Option<LlmProtocol>) -> Self {
        self.auto_protocol = preference.is_none();
        self.protocol = preference.unwrap_or_else(|| self.preferred_protocol());
        self
    }

    pub(crate) fn preferred_protocol(&self) -> LlmProtocol {
        explicit_url_protocol(&self.base_url).unwrap_or_else(|| {
            if self.is_kei_gpt() {
                LlmProtocol::Responses
            } else {
                LlmProtocol::ChatCompletions
            }
        })
    }
}

pub(crate) fn explicit_url_protocol(url: &str) -> Option<LlmProtocol> {
    let path = url.trim_end_matches('/');
    if path.ends_with("/chat/completions") {
        Some(LlmProtocol::ChatCompletions)
    } else if path.ends_with("/responses") {
        Some(LlmProtocol::Responses)
    } else {
        None
    }
}

pub(crate) fn normalize_auto_responses_fields(body: &mut Value) {
    let Some(fields) = body.as_object_mut() else {
        return;
    };
    fields.remove("stream_options");
    if let Some(effort) = fields.remove("reasoning_effort") {
        if let Some(reasoning) = fields
            .entry("reasoning")
            .or_insert_with(|| json!({}))
            .as_object_mut()
        {
            reasoning.entry("effort").or_insert(effort);
        }
    }
}

pub(crate) fn compatible_chat_fields(responses: &Value) -> Option<Value> {
    let fields = responses.as_object()?;
    let mut chat = serde_json::Map::new();
    for key in [
        "metadata",
        "top_p",
        "service_tier",
        "prompt_cache_key",
        "prompt_cache_retention",
    ] {
        if let Some(value) = fields.get(key) {
            chat.insert(key.into(), value.clone());
        }
    }
    if let Some(effort) = responses
        .pointer("/reasoning/effort")
        .or_else(|| fields.get("reasoning_effort"))
    {
        chat.insert("reasoning_effort".into(), effort.clone());
    }
    (!chat.is_empty()).then_some(Value::Object(chat))
}

fn session_key(scope: &str, url: &str, model: &str, api_key: &str) -> uuid::Uuid {
    let mut digest = Sha256::new();
    for part in [scope, url.trim_end_matches('/'), model, api_key] {
        digest.update(part.as_bytes());
        digest.update([0]);
    }
    let mut bytes: [u8; 16] = digest.finalize()[..16].try_into().unwrap();
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    uuid::Uuid::from_bytes(bytes)
}

pub(crate) fn add_session_headers(
    request: reqwest::RequestBuilder,
    config: &crate::LlmConfig,
    scope: Option<&str>,
) -> reqwest::RequestBuilder {
    let Some(scope) = scope else { return request };
    if config.protocol == LlmProtocol::Responses
        && config.is_kei_gpt()
        && reqwest::Url::parse(&config.base_url).is_ok_and(|url| {
            url.scheme() == "https"
                && url.host_str() == Some("kei-code.com")
                && url.port().is_none()
        })
    {
        let id = session_key(scope, &config.base_url, &config.model, &config.api_key).to_string();
        // KEI forwards turn metadata through its Responses affinity rule. Each ARIS
        // lane owns one independent thread and session on this model route.
        let metadata = json!({"session_id": id, "thread_id": id}).to_string();
        request
            .header("session-id", &id)
            .header("session_id", &id)
            .header("x-codex-turn-metadata", metadata)
    } else {
        request
    }
}

pub(crate) fn has_developer_cache_boundary(family: Option<ModelFamily>, model: &str) -> bool {
    is_gpt_at_least(family, model, (5, 6))
}

pub(crate) fn is_gpt_at_least(
    family: Option<ModelFamily>,
    model: &str,
    minimum: (u32, u32),
) -> bool {
    if family != Some(ModelFamily::Gpt) {
        return false;
    }
    let model = model.rsplit('/').next().unwrap_or(model);
    let Some(version) = model.strip_prefix("gpt-").and_then(|v| v.split('-').next()) else {
        return false;
    };
    let (major, minor) = version.split_once('.').unwrap_or((version, "0"));
    matches!((major.parse::<u32>(), minor.parse::<u32>()),
        (Ok(major), Ok(minor)) if (major, minor) >= minimum)
}

pub(crate) fn apply(
    body: &mut Value,
    protocol: LlmProtocol,
    family: Option<ModelFamily>,
    scope: Option<&str>,
    url: &str,
    model: &str,
    api_key: &str,
) {
    let Some(family) = family else { return };
    if protocol == LlmProtocol::ChatCompletions {
        let stream = body
            .as_object_mut()
            .expect("request body is an object")
            .entry("stream_options")
            .or_insert_with(|| json!({}));
        if let Some(options) = stream.as_object_mut() {
            options.entry("include_usage").or_insert(Value::Bool(true));
        }
    }
    // DeepSeek, Gemini, GLM and Kimi match prefixes automatically. OpenAI
    // and Grok accept a routing key on both wire protocols; KEI also uses it
    // for channel affinity on GPT Responses. An explicit profile override wins.
    if !matches!(family, ModelFamily::Gpt | ModelFamily::Grok)
        || body.get("prompt_cache_key").is_some()
    {
        return;
    }
    if let Some(scope) = scope {
        body["prompt_cache_key"] = json!(session_key(scope, url, model, api_key));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosted_families_and_opaque_kei_aliases_choose_supported_hints() {
        let routes = [
            (ModelFamily::Gpt, "openai/gpt-6.2-sol", true),
            (ModelFamily::Grok, "grok-4", true),
            (ModelFamily::Deepseek, "deepseek-v4-flash", false),
            (ModelFamily::Gemini, "gemini-3.8-flash", false),
            (ModelFamily::Glm, "glm-5", false),
            (ModelFamily::Kimi, "kimi-k2", false),
        ];
        for (family, model, keyed) in routes {
            let url = "https://kei-code.com/v1";
            assert_eq!(
                route_family(LlmBackend::Kei, url, model, None),
                Some(family)
            );
            assert_eq!(
                route_family(LlmBackend::Kei, url, "a-customer-alias", Some(family)),
                Some(family)
            );
            for protocol in [LlmProtocol::ChatCompletions, LlmProtocol::Responses] {
                let mut body = json!({});
                apply(
                    &mut body,
                    protocol,
                    Some(family),
                    Some("scope"),
                    url,
                    model,
                    "test",
                );
                assert_eq!(body.get("prompt_cache_key").is_some(), keyed);
                assert_eq!(
                    body.get("stream_options").is_some(),
                    protocol == LlmProtocol::ChatCompletions
                );
                if protocol == LlmProtocol::ChatCompletions {
                    assert_eq!(body["stream_options"]["include_usage"], true);
                }
                assert!(body.get("prompt_cache_retention").is_none());
            }
        }
        for url in [
            "http://localhost:1234/v1",
            "https://api.openai.com.example/v1",
        ] {
            assert_eq!(
                route_family(LlmBackend::OpenAiCompatible, url, "gpt-6.2-sol", None),
                None
            );
        }
        assert_eq!(
            route_family(LlmBackend::Ollama, "https://api.openai.com", "gpt-6", None),
            None
        );
        assert_eq!(
            route_family(
                LlmBackend::OpenAiCompatible,
                "https://api.x.ai/v1",
                "alias",
                None
            ),
            Some(ModelFamily::Grok)
        );
        let mut strict = json!({});
        apply(
            &mut strict,
            LlmProtocol::ChatCompletions,
            None,
            Some("session"),
            "",
            "model",
            "test",
        );
        assert_eq!(strict, json!({}));
    }

    #[test]
    fn affinity_is_stable_private_and_honors_explicit_overrides() {
        let key = |workspace: &str, session: &str, model: &str, credential: &str| {
            let scope = prompt_cache_scope(Path::new(workspace), session);
            let mut body = json!({});
            apply(
                &mut body,
                LlmProtocol::Responses,
                Some(ModelFamily::Gpt),
                Some(&scope),
                "https://kei-code.com/v1",
                model,
                credential,
            );
            body["prompt_cache_key"].as_str().unwrap().to_owned()
        };
        let a = key("/private/work", "lane-A", "model-A", "tenant-A");
        assert_eq!(a, key("/private/work", "lane-A", "model-A", "tenant-A"));
        assert!(!a.contains("private") && !a.contains("lane") && !a.contains("tenant"));
        assert_ne!(a, key("/elsewhere", "lane-A", "model-A", "tenant-A"));
        assert_ne!(a, key("/private/work", "lane-B", "model-A", "tenant-A"));
        assert_ne!(a, key("/private/work", "lane-A", "model-B", "tenant-A"));
        assert_ne!(a, key("/private/work", "lane-A", "model-A", "tenant-B"));
        let mut body = json!({"prompt_cache_key":"operator","stream_options":{"include_usage":false,"custom":true}});
        let original = body.clone();
        apply(
            &mut body,
            LlmProtocol::ChatCompletions,
            Some(ModelFamily::Grok),
            Some("session"),
            "",
            "",
            "",
        );
        assert_eq!(body, original);
    }
}
