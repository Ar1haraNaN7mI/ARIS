use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::str::FromStr;
use thiserror::Error;

/// OpenAI-compatible transport presets.  The client deliberately keeps one
/// wire format so local open-source servers can be swapped without changing
/// the agent loop or tool protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmBackend {
    /// KEI's configured gateway. No public URL is assumed.
    #[serde(alias = "kei_api")]
    Kei,
    #[serde(alias = "deepseek", alias = "deep_seek")]
    #[default]
    DeepSeek,
    Ollama,
    #[serde(alias = "llamacpp", alias = "llama.cpp")]
    LlamaCpp,
    Vllm,
    Sglang,
    #[serde(alias = "lite_llm")]
    LiteLlm,
    #[serde(alias = "openai", alias = "compatible")]
    OpenAiCompatible,
    /// LocalAI's OpenAI-compatible gateway.
    #[serde(alias = "local-ai", alias = "localai")]
    LocalAi,
    /// Hugging Face Text Generation Inference OpenAI-compatible router.
    #[serde(
        alias = "text-generation-inference",
        alias = "text_generation_inference"
    )]
    Tgi,
    /// The MLX-LM OpenAI-compatible server, primarily for Apple Silicon.
    #[serde(alias = "mlx", alias = "mlx_lm")]
    MlxLm,
    /// LM Studio's local OpenAI-compatible server.
    #[serde(alias = "lm-studio", alias = "lmstudio", alias = "lm studio")]
    LmStudio,
}

impl LlmBackend {
    pub const ALL: [Self; 12] = [
        Self::Kei,
        Self::DeepSeek,
        Self::Ollama,
        Self::LlamaCpp,
        Self::Vllm,
        Self::Sglang,
        Self::LiteLlm,
        Self::OpenAiCompatible,
        Self::LocalAi,
        Self::Tgi,
        Self::MlxLm,
        Self::LmStudio,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Kei => "KEI API",
            Self::DeepSeek => "deepseek",
            Self::Ollama => "ollama",
            Self::LlamaCpp => "llama.cpp",
            Self::Vllm => "vLLM",
            Self::Sglang => "SGLang",
            Self::LiteLlm => "LiteLLM",
            Self::OpenAiCompatible => "openai-compatible",
            Self::LocalAi => "LocalAI",
            Self::Tgi => "TGI",
            Self::MlxLm => "MLX-LM",
            Self::LmStudio => "LM Studio",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Kei => "kei",
            Self::DeepSeek => "deepseek",
            Self::Ollama => "ollama",
            Self::LlamaCpp => "llama_cpp",
            Self::Vllm => "vllm",
            Self::Sglang => "sglang",
            Self::LiteLlm => "litellm",
            Self::OpenAiCompatible => "openai_compatible",
            Self::LocalAi => "localai",
            Self::Tgi => "tgi",
            Self::MlxLm => "mlx_lm",
            Self::LmStudio => "lm_studio",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::Kei => "https://kei-code.com/v1",
            Self::DeepSeek => "https://api.deepseek.com",
            Self::Ollama => "http://127.0.0.1:11434/v1",
            Self::LlamaCpp => "http://127.0.0.1:8080/v1",
            Self::Vllm => "http://127.0.0.1:8000/v1",
            Self::Sglang => "http://127.0.0.1:30000/v1",
            Self::LiteLlm => "http://127.0.0.1:4000/v1",
            Self::OpenAiCompatible => "http://127.0.0.1:8000/v1",
            // LocalAI, TGI and MLX-LM commonly use port 8080.  Keep the
            // presets explicit even though users may run more than one on a
            // host and override the URL in that case.
            Self::LocalAi => "http://127.0.0.1:8080/v1",
            Self::Tgi => "http://127.0.0.1:8080/v1",
            Self::MlxLm => "http://127.0.0.1:8080/v1",
            Self::LmStudio => "http://127.0.0.1:1234/v1",
        }
    }

    /// Local OSS servers (including a local LiteLLM gateway) generally accept
    /// an empty bearer token. DeepSeek's hosted endpoint requires one; a
    /// remote compatible endpoint can still enforce auth server-side and
    /// return its own error.
    pub fn requires_api_key(self) -> bool {
        matches!(self, Self::DeepSeek | Self::Kei)
    }

    pub fn supports_deepseek_thinking_field(self) -> bool {
        matches!(self, Self::DeepSeek)
    }

    /// Whether the preset is intended for a local, self-hosted runtime. This
    /// is informational and does not bypass server-side authentication.
    pub fn is_local(self) -> bool {
        matches!(
            self,
            Self::Ollama
                | Self::LlamaCpp
                | Self::Vllm
                | Self::Sglang
                | Self::LiteLlm
                | Self::LocalAi
                | Self::Tgi
                | Self::MlxLm
                | Self::LmStudio
        )
    }

    /// Most presets can carry OpenAI tool definitions, but TGI/MLX-LM/LM
    /// Studio only support them when the selected chat template exposes
    /// function calling.
    /// The client keeps sending tools by default; this capability is exposed
    /// to frontends so they can warn or choose a fallback before a run.
    pub fn tool_calling_is_template_dependent(self) -> bool {
        matches!(
            self,
            Self::Tgi | Self::MlxLm | Self::LlamaCpp | Self::LmStudio
        )
    }

    /// Best-effort inference for a fallback URL when its TOML entry omits a
    /// backend. Explicit `backend` always wins; unknown URLs deliberately
    /// return `None` and are handled as generic OpenAI-compatible endpoints.
    pub fn infer_from_base_url(base_url: &str) -> Option<Self> {
        let lower = base_url.to_ascii_lowercase();
        if lower.contains(":11434") {
            Some(Self::Ollama)
        } else if lower.contains(":30000") {
            Some(Self::Sglang)
        } else if lower.contains(":4000") {
            Some(Self::LiteLlm)
        } else if lower.contains(":1234") {
            Some(Self::LmStudio)
        } else if lower.contains(":8000") {
            Some(Self::Vllm)
        } else if lower.contains(":8080") {
            Some(Self::OpenAiCompatible)
        } else {
            None
        }
    }
}

impl FromStr for LlmBackend {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value
            .trim()
            .to_ascii_lowercase()
            .replace(['-', '.', ' '], "_")
            .as_str()
        {
            "kei" | "kei_api" => Ok(Self::Kei),
            "deepseek" | "deep_seek" => Ok(Self::DeepSeek),
            "ollama" => Ok(Self::Ollama),
            "llama_cpp" | "llamacpp" => Ok(Self::LlamaCpp),
            "vllm" => Ok(Self::Vllm),
            "sglang" => Ok(Self::Sglang),
            "litellm" | "lite_llm" => Ok(Self::LiteLlm),
            "openai" | "openai_compatible" | "compatible" => Ok(Self::OpenAiCompatible),
            "localai" | "local_ai" => Ok(Self::LocalAi),
            "tgi" | "text_generation_inference" => Ok(Self::Tgi),
            "mlx" | "mlx_lm" => Ok(Self::MlxLm),
            "lm_studio" | "lmstudio" => Ok(Self::LmStudio),
            other => Err(format!(
                "unknown LLM backend `{other}` (expected kei|deepseek|ollama|llama_cpp|vllm|sglang|litellm|openai_compatible|localai|tgi|mlx_lm|lm_studio)"
            )),
        }
    }
}

/// An optional OpenAI-compatible endpoint used when the primary endpoint is
/// unavailable before streaming starts.  Keeping this as data in `LlmConfig`
/// lets a local setup fail over from (for example) Ollama to llama.cpp without
/// coupling the agent loop to a particular serving framework.
#[derive(Clone, Serialize, Deserialize)]
pub struct LlmEndpoint {
    pub base_url: String,
    /// A full API path can also select the wire protocol. A bare base URL
    /// without this field inherits the primary protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<LlmProtocol>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub backend: Option<LlmBackend>,
    /// Prefer an environment variable for secrets. This field is accepted for
    /// backwards-compatible config files but is never serialized by clients.
    #[serde(default, skip_serializing)]
    pub api_key: Option<String>,
    /// Name of an environment variable containing the endpoint key.
    #[serde(default)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    pub extra_body: Option<Value>,
    /// Runtime-only, explicitly resolved profile. Generic TOML endpoints
    /// continue to use the legacy overlay and credential inheritance rules.
    #[serde(skip)]
    pub(crate) kei_profile: Option<KeiProfile>,
}

#[derive(Clone)]
pub(crate) struct KeiProfile {
    health_home: Option<std::path::PathBuf>,
    family: Option<crate::ModelFamily>,
    thinking: bool,
    max_tokens: u32,
    temperature: f32,
    extra_body: Option<Value>,
}

impl std::fmt::Debug for LlmEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlmEndpoint")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("backend", &self.backend)
            .field("protocol", &self.protocol)
            .finish_non_exhaustive()
    }
}

impl LlmEndpoint {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            protocol: None,
            model: None,
            // Leave the preset open so a well-known port can be inferred
            // (11434 → Ollama, 4000 → LiteLLM, etc.). Unknown URLs fall back
            // to the generic OpenAI-compatible transport in the client.
            backend: None,
            api_key: None,
            api_key_env: None,
            extra_body: None,
            kei_profile: None,
        }
    }

    /// Accept a fully resolved KEI profile. Only this one hop is retained,
    /// even if the caller itself resolved a profile with more fallbacks.
    pub fn from_kei_profile(config: LlmConfig) -> Self {
        Self {
            base_url: config.base_url,
            model: Some(config.model),
            backend: Some(LlmBackend::Kei),
            protocol: (!config.auto_protocol).then_some(config.protocol),
            api_key: Some(config.api_key),
            api_key_env: None,
            extra_body: None,
            kei_profile: Some(KeiProfile {
                health_home: None,
                family: config.model_family,
                thinking: config.thinking,
                max_tokens: config.max_tokens,
                temperature: config.temperature,
                extra_body: config.extra_body,
            }),
        }
    }

    pub(crate) fn resolved_kei(&self) -> Option<LlmConfig> {
        let profile = self.kei_profile.as_ref()?;
        Some(
            LlmConfig {
                base_url: self.base_url.clone(),
                model: self.model.clone().unwrap_or_default(),
                backend: LlmBackend::Kei,
                api_key: self.api_key.clone().unwrap_or_default(),
                model_family: profile.family,
                thinking: profile.thinking,
                max_tokens: profile.max_tokens,
                temperature: profile.temperature,
                extra_body: profile.extra_body.clone(),
                fallbacks: vec![],
                ..Default::default()
            }
            .with_protocol(self.protocol),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmProtocol {
    #[default]
    #[serde(alias = "chat", alias = "openai")]
    ChatCompletions,
    Responses,
}

#[derive(Debug, Clone)]
pub struct LlmConfig {
    /// Family selected in the KEI profile, including opaque model aliases.
    pub model_family: Option<crate::ModelFamily>,
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    pub thinking: bool,
    pub max_tokens: u32,
    pub temperature: f32,
    pub backend: LlmBackend,
    pub protocol: LlmProtocol,
    /// Re-evaluate the wire protocol when an unpinned route or model changes.
    pub auto_protocol: bool,
    /// Optional provider-specific JSON fields, merged without overwriting
    /// reserved request fields (`model`, `messages`, `stream`, etc.).
    pub extra_body: Option<Value>,
    /// Endpoints tried in order if the primary request cannot be established
    /// or returns a non-success status before any stream is consumed.
    pub fallbacks: Vec<LlmEndpoint>,
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            model_family: None,
            api_key: String::new(),
            base_url: "https://api.deepseek.com".into(),
            model: "deepseek-v4-pro".into(),
            thinking: true,
            max_tokens: 8192,
            temperature: 0.2,
            backend: LlmBackend::DeepSeek,
            protocol: LlmProtocol::ChatCompletions,
            auto_protocol: false,
            extra_body: None,
            fallbacks: Vec::new(),
        }
    }
}

impl LlmConfig {
    /// Runtime-only scope for a group of explicitly configured KEI backups.
    /// Generic endpoints and single-model connections remain direct.
    pub fn with_kei_health_home(mut self, home: &std::path::Path) -> Self {
        for profile in self
            .fallbacks
            .iter_mut()
            .filter_map(|r| r.kei_profile.as_mut())
        {
            profile.health_home = Some(home.to_owned());
        }
        self
    }

    pub(crate) fn kei_health_home(&self) -> Option<&std::path::Path> {
        self.fallbacks
            .iter()
            .find_map(|r| r.kei_profile.as_ref()?.health_home.as_deref())
    }

    /// An execution budget applies to every route, even though each resolved
    /// KEI profile has its own independent generation settings.
    pub fn cap_output_tokens(&mut self, limit: u32) {
        self.max_tokens = self.max_tokens.min(limit).max(1);
        for profile in self
            .fallbacks
            .iter_mut()
            .filter_map(|r| r.kei_profile.as_mut())
        {
            profile.max_tokens = profile.max_tokens.min(limit).max(1);
        }
    }

    pub(crate) fn clear_kei_profiles(&mut self) {
        self.fallbacks.retain(|r| r.kei_profile.is_none());
    }
}

/// Per-request overrides used by the model-size policy.  `None` preserves the
/// client defaults, so providers and existing callers remain compatible.
#[derive(Debug, Clone, Default)]
pub struct LlmRequestOptions {
    /// Opaque, stable across requests for the same conversation.
    pub cache_scope: Option<String>,
    /// Position of ARIS-generated, turn-local guidance in the projected history.
    /// Responses models with a post-input instructions field can move it there.
    pub turn_context_index: Option<usize>,
    pub thinking: Option<bool>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    /// Ask providers to serialize tool calls. `None` leaves their default.
    pub parallel_tool_calls: Option<bool>,
    /// Additional provider-specific JSON fields. Reserved request fields are
    /// never overwritten by this object.
    pub extra_body: Option<Value>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContentPart {
    Text(String),
    Parts(Vec<Value>),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub role: Role,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content: Option<ContentPart>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCallDelta>>,
    /// DeepSeek reasoning / thinking content when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    /// Responses reasoning items are replayed only by the Responses adapter.
    #[serde(skip)]
    pub provider_items: Option<Vec<Value>>,
    /// Local provenance, never included in provider payloads.
    #[serde(skip)]
    pub replay_route: Option<String>,
}

impl ChatMessage {
    pub(crate) fn can_replay_reasoning(&self, route: &str, model: &str) -> bool {
        self.replay_route
            .as_deref()
            .is_none_or(|origin| origin == route || origin.strip_prefix("model:") == Some(model))
    }

    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: Some(ContentPart::Text(text.into())),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
            provider_items: None,
            replay_route: None,
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: Some(ContentPart::Text(text.into())),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
            provider_items: None,
            replay_route: None,
        }
    }

    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: Some(ContentPart::Text(text.into())),
            name: None,
            tool_call_id: None,
            tool_calls: None,
            reasoning_content: None,
            provider_items: None,
            replay_route: None,
        }
    }

    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: Some(ContentPart::Text(content.into())),
            name: None,
            tool_call_id: Some(tool_call_id.into()),
            tool_calls: None,
            reasoning_content: None,
            provider_items: None,
            replay_route: None,
        }
    }

    pub fn text(&self) -> String {
        match &self.content {
            Some(ContentPart::Text(t)) => t.clone(),
            Some(ContentPart::Parts(_)) => String::new(),
            None => String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FunctionCallDelta {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, deserialize_with = "deserialize_string_or_json")]
    pub arguments: Option<String>,
}

/// OpenAI uses a JSON string for streamed function arguments, while several
/// local servers (notably Ollama-compatible adapters) return an object in a
/// non-stream response. Normalize both forms to the string representation the
/// agent loop already validates.
fn deserialize_string_or_json<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<Value>::deserialize(deserializer)?;
    match value {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(other) => serde_json::to_string(&other)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ToolCallDelta {
    #[serde(default)]
    pub index: Option<usize>,
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub r#type: Option<String>,
    #[serde(default)]
    pub function: Option<FunctionCallDelta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolSpec {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: ToolFunctionSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolFunctionSpec {
    pub name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    Stop,
    ToolCalls,
    Length,
    Other(String),
}

#[derive(Debug, Clone)]
pub enum LlmEvent {
    TextDelta(String),
    ReasoningDelta(String),
    ToolCallDelta(ToolCallDelta),
    Finished(FinishReason),
    Error(String),
}

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("missing LLM API key — run `aris config set-api-key <KEY>` or TUI `/apikey <KEY>`")]
    MissingApiKey,
    #[error("http error: {0}")]
    Http(String),
    #[error("api error: {0}")]
    Api(String),
    #[error("api error: {0}")]
    ResponseError(&'static str, Box<crate::ModelUsage>),
    #[error("Responses tool call was truncated; increase max_tokens before retrying")]
    IncompleteToolCalls(Vec<ToolCallDelta>, Box<crate::ModelUsage>),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

impl LlmError {
    /// An accepted model response can carry usage even when its output failed.
    pub fn usage(&self) -> Option<&crate::ModelUsage> {
        match self {
            Self::ResponseError(_, usage) | Self::IncompleteToolCalls(_, usage) => Some(usage),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_aliases_and_presets_are_stable() {
        assert_eq!(
            "deepseek".parse::<LlmBackend>().unwrap(),
            LlmBackend::DeepSeek
        );
        assert_eq!(
            "llama.cpp".parse::<LlmBackend>().unwrap(),
            LlmBackend::LlamaCpp
        );
        assert_eq!(
            LlmBackend::Ollama.default_base_url(),
            "http://127.0.0.1:11434/v1"
        );
        assert_eq!(
            LlmBackend::LiteLlm.default_base_url(),
            "http://127.0.0.1:4000/v1"
        );
        assert_eq!(
            LlmBackend::LmStudio.default_base_url(),
            "http://127.0.0.1:1234/v1"
        );
        assert!(!LlmBackend::Ollama.requires_api_key());
        assert!(LlmBackend::DeepSeek.requires_api_key());
    }

    #[test]
    fn backend_config_serde_accepts_deepseek_alias() {
        let parsed: LlmBackend = serde_json::from_str("\"deepseek\"").unwrap();
        assert_eq!(parsed, LlmBackend::DeepSeek);
    }

    #[test]
    fn backend_config_serde_accepts_lm_studio_alias() {
        let parsed: LlmBackend = serde_json::from_str("\"lm-studio\"").unwrap();
        assert_eq!(parsed, LlmBackend::LmStudio);
    }

    #[test]
    fn function_arguments_accept_string_and_object_forms() {
        let string_form: FunctionCallDelta =
            serde_json::from_value(serde_json::json!({"arguments": "{\"x\":1}"})).unwrap();
        assert_eq!(string_form.arguments.as_deref(), Some("{\"x\":1}"));
        let object_form: FunctionCallDelta =
            serde_json::from_value(serde_json::json!({"arguments": {"x": 1}})).unwrap();
        assert_eq!(object_form.arguments.as_deref(), Some("{\"x\":1}"));
    }

    #[test]
    fn open_source_backend_aliases_are_stable() {
        assert_eq!(
            "local-ai".parse::<LlmBackend>().unwrap(),
            LlmBackend::LocalAi
        );
        assert_eq!(
            "text-generation-inference".parse::<LlmBackend>().unwrap(),
            LlmBackend::Tgi
        );
        assert_eq!("mlx".parse::<LlmBackend>().unwrap(), LlmBackend::MlxLm);
        assert_eq!(
            "lm-studio".parse::<LlmBackend>().unwrap(),
            LlmBackend::LmStudio
        );
        assert_eq!(
            "lmstudio".parse::<LlmBackend>().unwrap(),
            LlmBackend::LmStudio
        );
        assert_eq!(
            "lm studio".parse::<LlmBackend>().unwrap(),
            LlmBackend::LmStudio
        );
        assert!(LlmBackend::Tgi.tool_calling_is_template_dependent());
        assert!(LlmBackend::LmStudio.tool_calling_is_template_dependent());
        assert!(LlmBackend::LocalAi.is_local());
        assert!(LlmBackend::LmStudio.is_local());
        assert!(!LlmBackend::LmStudio.requires_api_key());
        assert!(!LlmBackend::OpenAiCompatible.is_local());
        assert_eq!(
            LlmBackend::infer_from_base_url("http://127.0.0.1:11434/v1"),
            Some(LlmBackend::Ollama)
        );
        assert_eq!(
            LlmBackend::infer_from_base_url("http://127.0.0.1:1234/v1"),
            Some(LlmBackend::LmStudio)
        );
        assert!(LlmEndpoint::new("http://127.0.0.1:11434/v1")
            .backend
            .is_none());
    }
}
