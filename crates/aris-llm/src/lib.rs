//! OpenAI-compatible streaming client for DeepSeek and local open-source
//! inference servers.

mod attempt;
mod cache;
pub use attempt::{
    AttemptGate, AttemptPermit, AttemptReceipt, AttemptRoute, AttemptStatus, RouteIdentity,
};
mod client;
mod health;
pub use health::{
    reset_kei_health, KeiFailure, KeiHealth, KeiHealthSnapshot, KeiHealthState, SkippedRoute,
};
mod responses;
mod tool_names;
pub use tool_names::provider_tool_alias;
mod transport;
mod types;
mod usage;
pub use usage::ModelUsage;

pub use cache::{prompt_cache_scope, ModelFamily};
pub use client::{AssembledResponse, DeepSeekClient, OpenAiCompatibleClient};
pub use types::{
    ChatMessage, ContentPart, FinishReason, FunctionCallDelta, LlmBackend, LlmConfig, LlmEndpoint,
    LlmError, LlmEvent, LlmProtocol, LlmRequestOptions, Role, ToolCallDelta, ToolFunctionSpec,
    ToolSpec,
};
