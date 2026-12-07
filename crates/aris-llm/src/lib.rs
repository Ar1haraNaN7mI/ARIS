//! OpenAI-compatible streaming client for DeepSeek and local open-source
//! inference servers.

mod cache;
mod client;
mod responses;
mod tool_names;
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
