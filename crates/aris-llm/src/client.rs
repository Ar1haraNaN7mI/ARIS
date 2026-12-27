use crate::tool_names::ProviderTools;
use crate::transport::{
    cancelled, configured_timeout, http_error, read_json_body, stream_error, ModelProgress,
};
use crate::types::*;
use crate::{attempt::Attempt, AttemptRoute, AttemptStatus, ModelUsage};
use anyhow::Context;
use eventsource_stream::Eventsource;
use futures::StreamExt;
use parking_lot::RwLock;
use reqwest::Client;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;
use tokio::sync::mpsc;

pub struct DeepSeekClient {
    http: Client,
    read_timeout: Duration,
    progress_timeout: Duration,
    config: RwLock<LlmConfig>,
    send_local_api_key: RwLock<Option<bool>>,
    attempt_gate: Option<std::sync::Arc<dyn crate::AttemptGate>>,
}

/// Provider-neutral name for new integrations. `DeepSeekClient` remains the
/// compatibility name used by the existing core and CLI.
pub type OpenAiCompatibleClient = DeepSeekClient;

mod kei_failover;
#[cfg(test)]
mod kei_failover_tests;
#[cfg(test)]
mod protocol_tests;
#[cfg(test)]
mod timeout_tests;

impl DeepSeekClient {
    /// Construct a client. Empty API key is allowed so the CLI/TUI can boot
    /// and configure credentials later (`set_api_key`).
    pub fn new(config: LlmConfig) -> Result<Self, LlmError> {
        Self::with_timeouts(
            config,
            configured_timeout("ARIS_LLM_READ_TIMEOUT_SECS", 240)?,
            configured_timeout("ARIS_LLM_PROGRESS_TIMEOUT_SECS", 900)?,
        )
    }

    fn with_timeouts(
        config: LlmConfig,
        read_timeout: Duration,
        progress_timeout: Duration,
    ) -> Result<Self, LlmError> {
        let http = Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(read_timeout)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().first().is_some_and(|original| {
                    original.host_str() == Some("kei-code.com")
                        && original.origin() != attempt.url().origin()
                }) {
                    attempt.stop()
                } else {
                    reqwest::redirect::Policy::default().redirect(attempt)
                }
            }))
            .build()
            .map_err(|error| LlmError::Http(error.to_string()))?;
        Ok(Self {
            http,
            read_timeout,
            progress_timeout,
            config: RwLock::new(config),
            send_local_api_key: RwLock::new(None),
            attempt_gate: None,
        })
    }

    /// Gate each outbound model request, including calls without a receipt
    /// callback. Multiple clients may share the same gate.
    pub fn with_attempt_gate(
        mut self,
        gate: Option<std::sync::Arc<dyn crate::AttemptGate>>,
    ) -> Self {
        self.attempt_gate = gate;
        self
    }

    pub fn config(&self) -> LlmConfig {
        self.config.read().clone()
    }

    /// Allow the transport's first response and stream-progress watchdogs to
    /// report their own failure before a controller declares the dispatch idle.
    pub fn watchdog_grace(&self) -> Duration {
        self.read_timeout + self.progress_timeout + Duration::from_secs(30)
    }

    pub fn has_api_key(&self) -> bool {
        !self.config.read().api_key.trim().is_empty()
    }

    /// Return whether at least one configured endpoint can be attempted with
    /// the currently available credentials. A local fallback therefore keeps
    /// the CLI usable even when the primary hosted provider is not configured.
    pub fn is_ready(&self) -> bool {
        let cfg = self.config.read();
        if cfg.model.trim().is_empty() || cfg.base_url.trim().is_empty() {
            return false;
        }
        if !cfg.backend.requires_api_key() || !cfg.api_key.trim().is_empty() {
            return true;
        }
        cfg.fallbacks.iter().any(|endpoint| {
            if endpoint.kei_profile.is_some() {
                // Missing primary credentials are not a transient outage.
                return false;
            }
            let backend = endpoint
                .backend
                .or_else(|| LlmBackend::infer_from_base_url(&endpoint.base_url))
                .unwrap_or(LlmBackend::OpenAiCompatible);
            let endpoint_key = endpoint
                .api_key
                .clone()
                .or_else(|| {
                    endpoint
                        .api_key_env
                        .as_deref()
                        .and_then(|name| std::env::var(name).ok())
                })
                .unwrap_or_else(|| cfg.api_key.clone());
            !backend.requires_api_key() || !endpoint_key.trim().is_empty()
        })
    }

    pub fn set_api_key(&self, api_key: impl Into<String>) {
        let mut config = self.config.write();
        config.api_key = api_key.into();
        if config.api_key.trim().is_empty() {
            config.clear_kei_profiles();
        }
    }

    pub fn clear_api_key(&self) {
        self.set_api_key(String::new());
    }

    pub fn set_model(&self, model: impl Into<String>) {
        let model = model.into();
        let mut config = self.config.write();
        if config.model != model {
            config.clear_kei_profiles();
            config.model = model;
            config.model_family = None;
            if config.auto_protocol {
                config.protocol = config.preferred_protocol();
            }
        }
    }

    pub fn replace_config(&self, config: LlmConfig) {
        *self.config.write() = config;
    }

    pub fn set_thinking(&self, thinking: bool) {
        self.config.write().thinking = thinking;
    }

    pub fn set_backend(&self, backend: LlmBackend) {
        let mut config = self.config.write();
        if config.backend != backend {
            config.clear_kei_profiles();
        }
        config.backend = backend;
        if config.auto_protocol {
            config.protocol = config.preferred_protocol();
        }
    }

    pub fn set_base_url(&self, base_url: impl Into<String>) {
        let mut config = self.config.write();
        let base_url = base_url.into();
        if config.base_url.trim_end_matches('/') != base_url.trim_end_matches('/') {
            config.clear_kei_profiles();
        }
        config.base_url = base_url;
        if config.auto_protocol {
            config.protocol = config.preferred_protocol();
        }
    }

    pub fn set_extra_body(&self, extra_body: Option<Value>) {
        self.config.write().extra_body = extra_body;
    }

    pub fn set_fallbacks(&self, fallbacks: Vec<LlmEndpoint>) {
        self.config.write().fallbacks = fallbacks;
    }

    pub fn set_temperature(&self, temperature: f32) {
        self.config.write().temperature = temperature;
    }

    pub fn set_max_tokens(&self, max_tokens: u32) {
        self.config.write().max_tokens = max_tokens;
    }

    pub fn set_send_local_api_key(&self, enabled: bool) {
        *self.send_local_api_key.write() = Some(enabled);
    }

    pub fn sends_local_api_key(&self) -> bool {
        self.send_local_api_key.read().unwrap_or_else(|| {
            std::env::var("ARIS_LLM_SEND_API_KEY")
                .ok()
                .is_some_and(|value| {
                    matches!(
                        value.trim().to_ascii_lowercase().as_str(),
                        "1" | "true" | "yes" | "on"
                    )
                })
        })
    }

    pub async fn stream_chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        tx: mpsc::Sender<LlmEvent>,
    ) -> Result<AssembledResponse, LlmError> {
        self.stream_chat_cancellable_with_options(messages, tools, tx, None, None)
            .await
    }

    pub async fn stream_chat_cancellable(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        tx: mpsc::Sender<LlmEvent>,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<AssembledResponse, LlmError> {
        self.stream_chat_cancellable_with_options(messages, tools, tx, cancel, None)
            .await
    }

    /// Stream a request while applying ephemeral per-request overrides. This
    /// is used by the <70B policy so concurrent sessions do not race on global
    /// client settings.
    pub async fn stream_chat_cancellable_with_options(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        tx: mpsc::Sender<LlmEvent>,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
        options: Option<LlmRequestOptions>,
    ) -> Result<AssembledResponse, LlmError> {
        self.stream_wire_chat(messages, tools, tx, cancel, options, None)
            .await
    }

    /// Emit a transport receipt for every attempted request, including
    /// automatic protocol retries and fallback routes. The callback runs
    /// synchronously, and may run when the request future is dropped.
    pub async fn stream_chat_cancellable_with_receipts(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        tx: mpsc::Sender<LlmEvent>,
        cancel: Option<tokio::sync::watch::Receiver<bool>>,
        options: Option<LlmRequestOptions>,
        on_receipt: impl Fn(crate::AttemptReceipt) + Send + Sync,
    ) -> Result<AssembledResponse, LlmError> {
        self.stream_wire_chat(messages, tools, tx, cancel, options, Some(&on_receipt))
            .await
    }

    async fn stream_wire_chat(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
        tx: mpsc::Sender<LlmEvent>,
        mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
        options: Option<LlmRequestOptions>,
        on_receipt: Option<&crate::attempt::Reporter<'_>>,
    ) -> Result<AssembledResponse, LlmError> {
        let names = ProviderTools::new(tools);
        let history = names.history(messages);
        let messages = history.as_ref();
        let tools = names.specs.as_ref();
        let config = self.config();
        let health_home = config.kei_health_home().map(std::path::Path::to_owned);
        if config.base_url.trim().is_empty() {
            return Err(LlmError::Api(
                "Model endpoint is missing; configure KEI_BASE_URL".into(),
            ));
        }
        if config.model.trim().is_empty() {
            return Err(LlmError::Api(
                "Model ID is missing; set KEI_MODEL or choose an exact ID from aris models".into(),
            ));
        }
        let mut primary = config;
        if primary.api_key.trim().is_empty() {
            // A generic local fallback may still be intentionally keyless.
            primary.clear_kei_profiles();
        }
        let routes = std::mem::take(&mut primary.fallbacks);
        let guarded = routes.iter().any(|r| r.kei_profile.is_some());
        let health_home = health_home.filter(|_| {
            guarded
                && routes.iter().any(|route| {
                    route.kei_profile.is_some()
                        && !route.base_url.trim().is_empty()
                        && route.model.as_ref().is_some_and(|m| !m.trim().is_empty())
                        && route.api_key.as_ref().is_some_and(|k| !k.trim().is_empty())
                })
        });
        let fallbacks: Vec<_> = routes
            .iter()
            .map(|route| {
                let (config, own) = fallback_config(&primary, route);
                (config, own, route.kei_profile.is_some())
            })
            .collect();

        let primary_route = (primary.protocol, primary.cache_family());
        if cancel.as_ref().is_some_and(|receiver| *receiver.borrow()) {
            let _ = tx.send(LlmEvent::Error("cancelled".into())).await;
            return Err(LlmError::Api("cancelled".into()));
        }

        // Fail over only before consuming a stream. Once deltas have been
        // emitted, retrying could duplicate visible output and tool calls.
        let mut last_error = None;
        let mut request_count: u32 = 0;
        let mut protocol_retry = false;
        let mut probe_permit = None;
        let mut skipped_routes = Vec::new();
        let mut routes: std::collections::VecDeque<_> = std::iter::once((primary, true, false))
            .chain(fallbacks)
            .enumerate()
            .collect();
        while let Some((attempt, (mut endpoint, own_credential, isolated))) = routes.pop_front() {
            let route = if std::mem::take(&mut protocol_retry) {
                AttemptRoute::ProtocolRetry
            } else if attempt == 0 {
                AttemptRoute::Primary
            } else {
                AttemptRoute::Fallback
            };
            let mut request_options = options.clone();
            if isolated {
                // Keep conversation scope, context indexing and the caller's
                // tool serialization policy, not the primary model's tuning.
                if let Some(settings) = request_options.as_mut() {
                    settings.thinking = None;
                    settings.temperature = None;
                    settings.max_tokens = None;
                    settings.extra_body = None;
                }
            } else if primary_route != (endpoint.protocol, endpoint.cache_family()) {
                if let Some(settings) = request_options.as_mut() {
                    if primary_route.0 != endpoint.protocol {
                        settings.extra_body = None;
                    } else {
                        clear_route_overrides(&mut settings.extra_body);
                    }
                }
            }
            let request_options = request_options.as_ref();
            if cancel.as_ref().is_some_and(|receiver| *receiver.borrow()) {
                let _ = tx.send(LlmEvent::Error("cancelled".into())).await;
                return Err(LlmError::Api("cancelled".into()));
            }
            if endpoint.backend.requires_api_key() && endpoint.api_key.trim().is_empty() {
                if guarded {
                    return Err(LlmError::MissingApiKey);
                }
                last_error = Some(LlmError::MissingApiKey);
                continue;
            }
            if isolated && (endpoint.base_url.trim().is_empty() || endpoint.model.trim().is_empty())
            {
                return Err(LlmError::Api("Incomplete KEI fallback profile".into()));
            }
            let permit = if route == AttemptRoute::ProtocolRetry {
                // A protocol probe belongs to the same route. Reacquiring its
                // half-open slot would exclude our own second request.
                probe_permit.take()
            } else if let Some(home) = health_home.as_deref().filter(|_| attempt == 0 || isolated) {
                match crate::health::acquire(home, &endpoint) {
                    Ok(permit) => Some(permit),
                    Err(skipped) => {
                        skipped_routes.push(skipped);
                        continue;
                    }
                }
            } else {
                None
            };
            let portable = isolated.then(|| kei_failover::history(&endpoint, messages));
            let messages = portable.as_deref().unwrap_or(messages);
            let base_url = if endpoint.base_url.trim().is_empty() {
                endpoint.backend.default_base_url().to_string()
            } else {
                endpoint.base_url.clone()
            };
            let (url, body) = match endpoint.protocol {
                LlmProtocol::Responses => (
                    crate::responses::response_url(&base_url),
                    crate::responses::request_body(&endpoint, messages, tools, request_options),
                ),
                LlmProtocol::ChatCompletions => {
                    let tuning = RequestTuning {
                        cache_scope: request_options.and_then(|o| o.cache_scope.as_deref()),
                        thinking: request_options
                            .and_then(|o| o.thinking)
                            .unwrap_or(endpoint.thinking),
                        temperature: request_options
                            .and_then(|o| o.temperature)
                            .unwrap_or(endpoint.temperature),
                        max_tokens: request_options
                            .and_then(|o| o.max_tokens)
                            .unwrap_or(endpoint.max_tokens),
                        parallel_tool_calls: request_options.and_then(|o| o.parallel_tool_calls),
                    };
                    (
                        completion_url(&base_url),
                        request_body(
                            messages,
                            tools,
                            &endpoint,
                            tuning,
                            request_options.and_then(|o| o.extra_body.as_ref()),
                        ),
                    )
                }
            };
            let mut request = self
                .http
                .post(&url)
                .header("Content-Type", "application/json");
            request = crate::cache::add_session_headers(
                request,
                &endpoint,
                request_options.and_then(|o| o.cache_scope.as_deref()),
            );
            let send_key = should_send_api_key(
                &endpoint,
                &base_url,
                self.sends_local_api_key(),
                own_credential,
            );
            if send_key {
                request = request.bearer_auth(&endpoint.api_key);
            }
            // Missing credentials, local request construction errors and
            // pre-cancelled calls are not HTTP attempts.
            let request = match request.json(&body).build() {
                Ok(request) => request,
                Err(error) => {
                    if guarded {
                        return Err(http_error(error, "building request"));
                    }
                    last_error = Some(http_error(error, "building request"));
                    continue;
                }
            };
            let (sent, mut record) = tokio::select! {
                biased;
                _ = cancelled(&mut cancel) => return Err(LlmError::Api("cancelled".into())),
                result = async {
                    let model = body["model"].as_str().unwrap_or(&endpoint.model);
                    let kei_gateway = crate::attempt::kei_target(&url, request.url());
                    let mut budget = self.attempt_gate.as_ref()
                        .map(|gate| gate.acquire(model, kei_gateway))
                        .transpose()?;
                    if let Some(permit) = budget.as_mut().filter(|_| send_key) {
                        if let Some(route) = crate::RouteIdentity::for_model(&endpoint, model) {
                            permit.dispatched(&route);
                        }
                    }
                    request_count = request_count.saturating_add(1);
                    let mut record = Attempt::start(
                        on_receipt,
                        &endpoint.api_key,
                        model,
                        endpoint.protocol,
                        route,
                        request_count,
                        kei_gateway,
                    );
                    record.permit = budget;
                    record.skipped_routes = std::mem::take(&mut skipped_routes);
                    Ok::<_, String>((self.http.execute(request).await, record))
                } => result.map_err(LlmError::Api)?,
            };
            if let Ok(candidate) = &sent {
                record.headers(candidate);
            }
            match sent {
                Ok(candidate) if candidate.status().is_success() => {
                    let replay_route = endpoint.replay_route();
                    if attempt > 0 {
                        tracing::info!(
                            backend = endpoint.backend.label(),
                            attempt,
                            "LLM request succeeded on fallback endpoint"
                        );
                    }
                    let result = match endpoint.protocol {
                        LlmProtocol::Responses => {
                            crate::responses::consume(
                                candidate,
                                &mut record.usage,
                                &names,
                                tx,
                                cancel,
                                self.progress_timeout,
                            )
                            .await
                        }
                        LlmProtocol::ChatCompletions => {
                            self.consume_chat(candidate, &mut record.usage, &names, tx, cancel)
                                .await
                        }
                    };
                    if result.is_ok() {
                        if let Some(permit) = permit {
                            permit.success();
                        }
                    }
                    record.complete(&result);
                    return result.map(|r| r.bind_reasoning(replay_route));
                }
                Ok(candidate) => {
                    let status = candidate.status();
                    let retry_after = candidate
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    let probe = matches!(status.as_u16(), 404 | 405 | 501)
                        && endpoint.auto_protocol
                        && endpoint.protocol == LlmProtocol::Responses
                        && endpoint.is_kei_gpt()
                        && crate::cache::explicit_url_protocol(&base_url).is_none();
                    // A gateway can return a hard billing/auth error under 429
                    // or 5xx. Inspect it before either kind of new dispatch.
                    let (retry, description) = if guarded {
                        let retry = (probe || !routes.is_empty() || permit.is_some())
                            && tokio::select! {
                                biased;
                                _ = cancelled(&mut cancel) => return Err(LlmError::Api("cancelled".into())),
                                allowed = kei_failover::retryable(candidate, probe, self.read_timeout) => allowed,
                            };
                        (retry, format!("Model endpoint returned {status}"))
                    } else if endpoint.protocol == LlmProtocol::Responses {
                        (true, format!("Responses endpoint returned {status}"))
                    } else {
                        let text = tokio::select! {
                            _ = cancelled(&mut cancel) => return Err(LlmError::Api("cancelled".into())),
                            body = tokio::time::timeout(self.progress_timeout, candidate.text()) => body.ok().and_then(Result::ok).unwrap_or_default(),
                        };
                        (true, format!("{status}: {text}"))
                    };
                    if retry && probe {
                        record.protocol_rejected();
                        tracing::info!(%status, model = %endpoint.model, "KEI Responses unavailable; using Chat Completions");
                        endpoint.protocol = LlmProtocol::ChatCompletions;
                        endpoint.auto_protocol = false;
                        let extras = merge_extra_values(
                            endpoint.extra_body.take(),
                            request_options.and_then(|o| o.extra_body.clone()),
                        );
                        endpoint.extra_body = extras
                            .as_ref()
                            .and_then(crate::cache::compatible_chat_fields);
                        routes.push_front((attempt, (endpoint, own_credential, isolated)));
                        protocol_retry = true;
                        probe_permit = permit;
                        continue;
                    }
                    if retry {
                        if let Some(permit) = permit {
                            permit.failure(
                                Some(status.as_u16()),
                                matches!(status.as_u16(), 408 | 504),
                                retry_after.as_deref(),
                            );
                        }
                    }
                    record.finish(match status.as_u16() {
                        408 | 504 => AttemptStatus::Timeout,
                        _ => AttemptStatus::Failed,
                    });
                    if !retry {
                        return Err(LlmError::Api(description));
                    }
                    last_error = Some(LlmError::Api(description));
                    if !routes.is_empty() {
                        tracing::warn!(
                            backend = endpoint.backend.label(),
                            status = %status,
                            "LLM endpoint rejected request; trying fallback"
                        );
                    }
                }
                Err(error) if error.is_builder() => {
                    // execute() validates the URI and scheme after build().
                    record.not_dispatched();
                    if guarded {
                        return Err(http_error(error, "building request"));
                    }
                    request_count -= 1;
                    last_error = Some(http_error(error, "building request"));
                }
                Err(error) => {
                    let transient = guarded && kei_failover::connection_failure(&error);
                    if transient {
                        if let Some(permit) = permit {
                            permit.failure(None, error.is_timeout(), None);
                        }
                    }
                    record.finish(if error.is_timeout() {
                        AttemptStatus::Timeout
                    } else {
                        AttemptStatus::Failed
                    });
                    if guarded && !transient {
                        return Err(http_error(error, "waiting for response headers"));
                    }
                    if !routes.is_empty() {
                        tracing::warn!(
                            backend = endpoint.backend.label(),
                            error = %error,
                            "LLM endpoint unavailable; trying fallback"
                        );
                    }
                    last_error = Some(http_error(error, "waiting for response headers"));
                }
            }
        }
        if request_count == 0 {
            if let Some(seconds) = skipped_routes
                .iter()
                .map(|s| s.health.retry_after_secs)
                .min()
            {
                if seconds == 0 {
                    return Err(LlmError::Api("已有任务正在尝试恢复，请稍后再试。".into()));
                }
                return Err(LlmError::Api(format!(
                    "所有 KEI 线路都在冷却中，最早可在 {seconds} 秒后重试，也可手动解除冷却。"
                )));
            }
        }
        Err(last_error.unwrap_or_else(|| LlmError::Http("no LLM endpoint configured".into())))
    }

    async fn consume_chat(
        &self,
        response: reqwest::Response,
        usage: &mut ModelUsage,
        names: &ProviderTools<'_>,
        tx: mpsc::Sender<LlmEvent>,
        mut cancel: Option<tokio::sync::watch::Receiver<bool>>,
    ) -> Result<AssembledResponse, LlmError> {
        // A few OpenAI-compatible local servers ignore `stream=true` unless a
        // feature flag is enabled and return one JSON completion instead. It
        // is still safe to expose that response through the same event API.
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_ascii_lowercase();
        // Missing content-type was common in older llama.cpp builds and those
        // responses are SSE, so preserve the streaming path unless the server
        // explicitly declares a JSON (non-stream) payload.
        if content_type.contains("application/json")
            || content_type.contains("application/problem+json")
        {
            if cancel.as_ref().is_some_and(|receiver| *receiver.borrow()) {
                let _ = tx.send(LlmEvent::Error("cancelled".into())).await;
                return Err(LlmError::Api("cancelled".into()));
            }
            let payload = read_json_body(response, &mut cancel, self.progress_timeout).await?;
            return assemble_non_stream_response(
                &String::from_utf8_lossy(&payload),
                tx,
                usage.clone(),
                names,
            )
            .await;
        }

        let mut stream = response.bytes_stream().eventsource();
        let mut text = String::new();
        let mut reasoning = String::new();
        let mut tool_acc: BTreeMap<usize, AccumToolCall> = BTreeMap::new();
        let mut finish = FinishReason::Stop;
        let mut terminal_choice = false;
        let mut progress = ModelProgress::new(self.progress_timeout);

        loop {
            let next = tokio::select! {
                biased;
                _ = cancelled(&mut cancel) => {
                    let _ = tx.try_send(LlmEvent::Error("cancelled".into()));
                    return Err(LlmError::Api("cancelled".into()));
                }
                error = progress.expired() => {
                    if terminal_choice { break; }
                    return Err(error);
                }
                item = stream.next() => item,
            };

            let Some(item) = next else {
                if terminal_choice {
                    break;
                }
                return Err(LlmError::Http(
                    "Chat Completions stream ended before a terminal event".into(),
                ));
            };
            let event = match item {
                Err(eventsource_stream::EventStreamError::Transport(error))
                    if terminal_choice && error.is_timeout() =>
                {
                    break
                }
                other => other.map_err(stream_error)?,
            };
            if event.data.trim() == "[DONE]" {
                break;
            }
            let chunk: StreamChunk = match serde_json::from_str(&event.data) {
                Ok(c) => c,
                Err(_) => continue,
            };
            if let Some(choice) = chunk.choices.first() {
                usage.observe(None, &choice.usage, &Value::Null);
            }
            usage.observe(chunk.model.as_deref(), &chunk.usage, &chunk.usage_metadata);
            if chunk.error.is_some() || event.event == "error" {
                return Err(LlmError::ResponseError(
                    "Chat Completions API reported a failed response",
                    Box::new(usage.clone()),
                ));
            }
            let Some(choice) = chunk.choices.first() else {
                continue;
            };
            if let Some(delta) = &choice.delta {
                if let Some(c) = &delta.content {
                    if !c.is_empty() {
                        progress.advance();
                        text.push_str(c);
                        let _ = tx.send(LlmEvent::TextDelta(c.clone())).await;
                    }
                }
                if let Some(r) = &delta.reasoning_content {
                    if !r.is_empty() {
                        progress.advance();
                        reasoning.push_str(r);
                        let _ = tx.send(LlmEvent::ReasoningDelta(r.clone())).await;
                    }
                }
                if let Some(calls) = &delta.tool_calls {
                    for call in calls {
                        if call.id.as_ref().is_some_and(|id| !id.is_empty())
                            || call.function.as_ref().is_some_and(|f| {
                                f.name.as_ref().is_some_and(|s| !s.is_empty())
                                    || f.arguments.as_ref().is_some_and(|s| !s.is_empty())
                            })
                        {
                            progress.advance();
                        }
                        let idx = call.index.unwrap_or(0);
                        let entry = tool_acc.entry(idx).or_default();
                        let mut visible = call.clone();
                        if let Some(id) = &call.id {
                            entry.id = id.clone();
                        }
                        if let Some(func) = &mut visible.function {
                            if let Some(fragment) = func.name.as_deref().filter(|s| !s.is_empty()) {
                                entry.name.push_str(fragment);
                                if let Some(canonical) = names.canonical_name(&entry.name) {
                                    func.name = Some(canonical.to_owned());
                                    entry.name_pending = false;
                                } else if names.is_alias_prefix(&entry.name) {
                                    // Keep partial aliases out of the public stream. Argument
                                    // slices and call IDs are still delivered immediately.
                                    func.name = None;
                                    entry.name_pending = true;
                                } else if entry.name_pending {
                                    func.name = Some(entry.name.clone());
                                    entry.name_pending = false;
                                }
                            }
                            if let Some(args) = &func.arguments {
                                entry.arguments.push_str(args);
                            }
                        }
                        let _ = tx.send(LlmEvent::ToolCallDelta(visible)).await;
                    }
                }
            }
            if let Some(reason) = &choice.finish_reason {
                if !terminal_choice {
                    // Some gateways leave the connection open for keepalives
                    // even after finishing. Allow the normal usage trailer.
                    progress =
                        ModelProgress::new(self.progress_timeout.min(Duration::from_secs(15)));
                }
                terminal_choice = true;
                finish = match reason.as_str() {
                    "stop" => FinishReason::Stop,
                    "tool_calls" => FinishReason::ToolCalls,
                    "length" => FinishReason::Length,
                    other => FinishReason::Other(other.to_string()),
                };
            }
        }

        // An ordinary tool may have a complete name that is itself the prefix
        // of a registered alias. Release that name without duplicating arguments.
        for (index, acc) in tool_acc.iter().filter(|(_, acc)| acc.name_pending) {
            let delta = ToolCallDelta {
                index: Some(*index),
                id: (!acc.id.is_empty()).then(|| acc.id.clone()),
                function: Some(FunctionCallDelta {
                    name: Some(acc.name.clone()),
                    arguments: None,
                }),
                ..Default::default()
            };
            let _ = tx.send(LlmEvent::ToolCallDelta(delta)).await;
        }
        let mut tool_calls: Vec<ToolCallDelta> = tool_acc
            .into_iter()
            .map(|(index, acc)| ToolCallDelta {
                index: Some(index),
                id: if acc.id.is_empty() {
                    Some(format!("call_{index}"))
                } else {
                    Some(acc.id)
                },
                r#type: Some("function".into()),
                function: Some(FunctionCallDelta {
                    name: Some(acc.name),
                    arguments: Some(acc.arguments),
                }),
            })
            .collect();
        names.restore(&mut tool_calls);

        // Tool bytes can be a valid JSON prefix even when generation was truncated.
        // Preserve the provider's failure reason so callers cannot dispatch it.
        if !tool_calls.is_empty() && finish == FinishReason::Stop {
            finish = FinishReason::ToolCalls;
        }

        let _ = tx.send(LlmEvent::Finished(finish.clone())).await;

        Ok(AssembledResponse {
            usage: usage.clone(),
            replay_route: None,
            provider_items: None,
            text,
            reasoning: if reasoning.is_empty() {
                None
            } else {
                Some(reasoning)
            },
            tool_calls,
            finish_reason: finish,
        })
    }

    pub async fn complete_once(
        &self,
        messages: &[ChatMessage],
        tools: &[ToolSpec],
    ) -> Result<AssembledResponse, LlmError> {
        let (tx, mut rx) = mpsc::channel(64);
        let handle = tokio::spawn(async move { while rx.recv().await.is_some() {} });
        let result = self.stream_chat(messages, tools, tx).await;
        let _ = handle.await;
        result
    }
}

fn fallback_config(primary: &LlmConfig, route: &LlmEndpoint) -> (LlmConfig, bool) {
    if let Some(config) = route.resolved_kei() {
        return (config, true);
    }
    let base_url = route.base_url.trim_end_matches('/');
    let backend = route
        .backend
        .or_else(|| LlmBackend::infer_from_base_url(base_url))
        .unwrap_or(LlmBackend::OpenAiCompatible);
    let model = route.model.as_deref().unwrap_or(&primary.model);
    let credential = route.api_key.clone().or_else(|| {
        route
            .api_key_env
            .as_ref()
            .and_then(|name| std::env::var(name).ok())
    });
    let own_credential = credential.is_some();
    let endpoint = LlmConfig {
        base_url: base_url.to_owned(),
        model: model.into(),
        backend,
        model_family: None,
        api_key: credential.unwrap_or_else(|| primary.api_key.clone()),
        ..primary.clone()
    };
    let preference = route
        .protocol
        .or_else(|| crate::cache::explicit_url_protocol(base_url))
        .or_else(|| (!primary.auto_protocol && !endpoint.is_kei_gpt()).then_some(primary.protocol));
    let mut endpoint = endpoint.with_protocol(preference);
    let mut inherited = if primary.protocol == endpoint.protocol {
        endpoint.extra_body.take()
    } else {
        None
    };
    if primary.cache_family() != endpoint.cache_family() {
        clear_route_overrides(&mut inherited);
    }
    endpoint.extra_body = merge_extra_values(inherited, route.extra_body.clone());
    (endpoint, own_credential)
}

fn clear_route_overrides(extra: &mut Option<Value>) {
    if let Some(map) = extra.as_mut().and_then(Value::as_object_mut) {
        // A fallback opts into vendor-specific cache options in its own profile.
        for key in [
            "prompt_cache_key",
            "prompt_cache_options",
            "prompt_cache_retention",
            "cache_control",
            "stream_options",
        ] {
            map.remove(key);
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct RequestTuning<'a> {
    cache_scope: Option<&'a str>,
    thinking: bool,
    temperature: f32,
    max_tokens: u32,
    parallel_tool_calls: Option<bool>,
}

/// Build one provider-neutral request. Provider-specific fields are supplied
/// through `extra_body`; reserved OpenAI fields always win so a config typo
/// cannot silently change the active model, messages, or streaming mode.
fn request_body(
    messages: &[ChatMessage],
    tools: &[ToolSpec],
    endpoint: &LlmConfig,
    tuning: RequestTuning<'_>,
    request_extra: Option<&Value>,
) -> Value {
    let mut body = json!({
        "model": endpoint.model,
        "messages": messages,
        "stream": true,
        "temperature": tuning.temperature,
        "max_tokens": tuning.max_tokens,
    });
    let route = endpoint.replay_route();
    if let Some(history) = body["messages"].as_array_mut() {
        for (source, item) in messages.iter().zip(history) {
            if source.reasoning_content.is_some()
                && !source.can_replay_reasoning(&route, &endpoint.model)
            {
                if let Some(object) = item.as_object_mut() {
                    object.remove("reasoning_content");
                }
            }
        }
    }

    if endpoint.backend.supports_deepseek_thinking_field() {
        body["thinking"] = if tuning.thinking {
            json!({ "type": "enabled" })
        } else {
            json!({ "type": "disabled" })
        };
    }

    if !tools.is_empty() {
        body["tools"] = json!(tools);
        body["tool_choice"] = json!("auto");
        if let Some(parallel) = tuning.parallel_tool_calls {
            body["parallel_tool_calls"] = json!(parallel);
        }
    }

    merge_extra_body(&mut body, endpoint.extra_body.as_ref());
    merge_extra_body(&mut body, request_extra);
    let family = crate::cache::route_family(
        endpoint.backend,
        &endpoint.base_url,
        &endpoint.model,
        endpoint.model_family,
    );
    crate::cache::apply(
        &mut body,
        LlmProtocol::ChatCompletions,
        family,
        tuning.cache_scope,
        &endpoint.base_url,
        &endpoint.model,
        &endpoint.api_key,
    );
    body
}

fn merge_extra_body(body: &mut Value, extra: Option<&Value>) {
    let Some(extra) = extra.and_then(Value::as_object) else {
        return;
    };
    let Some(target) = body.as_object_mut() else {
        return;
    };
    for (key, value) in extra {
        // Request options are intentionally additive. The canonical fields
        // below are controlled by aris and cannot be overridden here.
        if !matches!(
            key.as_str(),
            "model"
                | "messages"
                | "stream"
                | "temperature"
                | "max_tokens"
                | "thinking"
                | "tools"
                | "tool_choice"
                | "parallel_tool_calls"
        ) {
            target.insert(key.clone(), value.clone());
        }
    }
}

fn merge_extra_values(base: Option<Value>, overlay: Option<Value>) -> Option<Value> {
    match (base, overlay) {
        (Some(mut base), Some(overlay)) => {
            if let (Some(target), Some(source)) = (base.as_object_mut(), overlay.as_object()) {
                for (key, value) in source {
                    target.insert(key.clone(), value.clone());
                }
                Some(base)
            } else {
                Some(overlay)
            }
        }
        (Some(base), None) => Some(base),
        (None, Some(overlay)) => Some(overlay),
        (None, None) => None,
    }
}

/// Avoid leaking a hosted credential to a loopback OSS server when a user
/// switches backends in one process. Explicitly opt in with
/// `ARIS_LLM_SEND_API_KEY=1` when a local gateway intentionally requires auth.
fn should_send_api_key(
    endpoint: &LlmConfig,
    base_url: &str,
    send_local_api_key: bool,
    own_credential: bool,
) -> bool {
    if endpoint.api_key.trim().is_empty() {
        return false;
    }
    if own_credential
        && endpoint.protocol == LlmProtocol::ChatCompletions
        && endpoint.backend.requires_api_key()
    {
        return true;
    }
    if send_local_api_key {
        return true;
    }
    !is_loopback_url(base_url)
}

fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_matches(['[', ']']).trim_end_matches('.');
    if host == "localhost" || host.ends_with(".localhost") {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(ip)) => {
            ip.is_loopback()
                || ip.is_unspecified()
                || ip
                    .to_ipv4_mapped()
                    .is_some_and(|v4| v4.is_loopback() || v4.is_unspecified())
        }
        Ok(ip) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => false,
    }
}

async fn assemble_non_stream_response(
    payload: &str,
    tx: mpsc::Sender<LlmEvent>,
    mut usage: ModelUsage,
    names: &ProviderTools<'_>,
) -> Result<AssembledResponse, LlmError> {
    let response: CompletionResponse = serde_json::from_str(payload)
        .map_err(|error| LlmError::Api(format!("invalid non-stream completion: {error}")))?;
    let choice = response.choices.into_iter().next();
    if let Some(choice) = &choice {
        usage.observe(None, &choice.usage, &Value::Null);
    }
    usage.observe(
        response.model.as_deref(),
        &response.usage,
        &response.usage_metadata,
    );
    if response.error.is_some() {
        return Err(LlmError::ResponseError(
            "Chat Completions API reported a failed response",
            Box::new(usage),
        ));
    }
    let Some(choice) = choice else {
        return Err(LlmError::ResponseError(
            "non-stream completion contained no choices",
            Box::new(usage),
        ));
    };
    let message = choice.message.unwrap_or_default();
    let text = message.content.or(choice.text).unwrap_or_default();
    if !text.is_empty() {
        let _ = tx.send(LlmEvent::TextDelta(text.clone())).await;
    }
    let reasoning = message.reasoning_content.filter(|value| !value.is_empty());
    if let Some(value) = &reasoning {
        let _ = tx.send(LlmEvent::ReasoningDelta(value.clone())).await;
    }
    let mut tool_calls = message.tool_calls.unwrap_or_default();
    names.restore(&mut tool_calls);
    for call in &tool_calls {
        let _ = tx.send(LlmEvent::ToolCallDelta(call.clone())).await;
    }
    let mut finish_reason = finish_reason(choice.finish_reason.as_deref());
    if !tool_calls.is_empty() && finish_reason == FinishReason::Stop {
        finish_reason = FinishReason::ToolCalls;
    }
    let _ = tx.send(LlmEvent::Finished(finish_reason.clone())).await;
    Ok(AssembledResponse {
        usage,
        replay_route: None,
        provider_items: None,
        text,
        reasoning,
        tool_calls,
        finish_reason,
    })
}

fn finish_reason(reason: Option<&str>) -> FinishReason {
    match reason.unwrap_or("stop") {
        "stop" => FinishReason::Stop,
        "tool_calls" => FinishReason::ToolCalls,
        "length" => FinishReason::Length,
        other => FinishReason::Other(other.to_string()),
    }
}

fn completion_url(base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let base = base.strip_suffix("/responses").unwrap_or(base);
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

#[derive(Default)]
struct AccumToolCall {
    id: String,
    name: String,
    name_pending: bool,
    arguments: String,
}

#[derive(Debug, Deserialize)]
struct CompletionResponse {
    error: Option<serde::de::IgnoredAny>,
    model: Option<String>,
    #[serde(default)]
    usage: Value,
    #[serde(default, rename = "usageMetadata")]
    usage_metadata: Value,
    #[serde(default)]
    choices: Vec<CompletionChoice>,
}

#[derive(Debug, Deserialize)]
struct CompletionChoice {
    #[serde(default)]
    usage: Value,
    #[serde(default)]
    message: Option<CompletionMessage>,
    #[serde(default)]
    text: Option<String>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct CompletionMessage {
    #[serde(default)]
    content: Option<String>,
    #[serde(default)]
    #[serde(alias = "reasoning")]
    reasoning_content: Option<String>,
    #[serde(default)]
    tool_calls: Option<Vec<ToolCallDelta>>,
}

#[derive(Debug, Clone)]
pub struct AssembledResponse {
    pub usage: ModelUsage,
    pub replay_route: Option<String>,
    pub provider_items: Option<Vec<Value>>,
    pub text: String,
    pub reasoning: Option<String>,
    pub tool_calls: Vec<ToolCallDelta>,
    pub finish_reason: FinishReason,
}

impl AssembledResponse {
    fn bind_reasoning(mut self, route: String) -> Self {
        if self.reasoning.is_some() || self.provider_items.is_some() {
            self.replay_route = Some(route);
        }
        self
    }

    pub fn as_assistant_message(&self) -> ChatMessage {
        ChatMessage {
            role: Role::Assistant,
            content: if self.text.is_empty() {
                None
            } else {
                Some(ContentPart::Text(self.text.clone()))
            },
            name: None,
            tool_call_id: None,
            tool_calls: if self.tool_calls.is_empty() {
                None
            } else {
                Some(self.tool_calls.clone())
            },
            reasoning_content: self.reasoning.clone(),
            provider_items: self.provider_items.clone(),
            replay_route: self.replay_route.clone(),
        }
    }

    pub fn parsed_tool_calls(&self) -> anyhow::Result<Vec<(String, String, Value)>> {
        let mut out = Vec::new();
        for call in &self.tool_calls {
            let id = call.id.clone().unwrap_or_else(|| "call".into());
            let func = call
                .function
                .as_ref()
                .context("tool call missing function")?;
            let name = func.name.clone().unwrap_or_default();
            let args_raw = func.arguments.clone().unwrap_or_else(|| "{}".into());
            let args: Value = serde_json::from_str(&args_raw)
                .context("tool call arguments contain invalid JSON")?;
            out.push((id, name, args));
        }
        Ok(out)
    }
}

#[derive(Debug, Deserialize)]
struct StreamChunk {
    error: Option<serde::de::IgnoredAny>,
    model: Option<String>,
    #[serde(default)]
    usage: Value,
    #[serde(default, rename = "usageMetadata")]
    usage_metadata: Value,
    #[serde(default)]
    choices: Vec<StreamChoice>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    usage: Value,
    delta: Option<StreamDelta>,
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct StreamDelta {
    content: Option<String>,
    #[serde(alias = "reasoning")]
    reasoning_content: Option<String>,
    tool_calls: Option<Vec<ToolCallDelta>>,
}

#[cfg(test)]
mod tests {
    use super::{
        completion_url, is_loopback_url, merge_extra_values, request_body, should_send_api_key,
        RequestTuning,
    };
    use crate::types::{
        ChatMessage, FinishReason, LlmBackend, LlmConfig, LlmEndpoint, LlmEvent, ToolSpec,
    };
    use serde_json::json;

    #[test]
    fn completion_url_accepts_base_or_full_endpoint() {
        assert_eq!(
            completion_url("http://127.0.0.1:8000/v1"),
            "http://127.0.0.1:8000/v1/chat/completions"
        );
        assert_eq!(
            completion_url("http://127.0.0.1:8000/v1/chat/completions/"),
            "http://127.0.0.1:8000/v1/chat/completions"
        );
    }

    #[test]
    fn extra_body_is_additive_and_reserved_fields_are_protected() {
        let endpoint = LlmConfig {
            api_key: String::new(),
            base_url: "http://127.0.0.1:8080/v1".into(),
            model: "qwen2.5:14b".into(),
            backend: LlmBackend::Ollama,
            extra_body: Some(json!({
                "cache_prompt": true,
                "model": "wrong-model"
            })),
            ..Default::default()
        };
        let tool = ToolSpec {
            kind: "function".into(),
            function: crate::types::ToolFunctionSpec {
                name: "read_file".into(),
                description: "read".into(),
                parameters: json!({"type": "object"}),
            },
        };
        let body = request_body(
            &[ChatMessage::user("hi")],
            &[tool],
            &endpoint,
            RequestTuning {
                cache_scope: None,
                thinking: false,
                temperature: 0.1,
                max_tokens: 256,
                parallel_tool_calls: Some(false),
            },
            Some(&json!({"top_k": 20, "stream": false})),
        );
        assert_eq!(body["model"], "qwen2.5:14b");
        assert_eq!(body["stream"], true);
        assert_eq!(body["cache_prompt"], true);
        assert_eq!(body["top_k"], 20);
        assert_eq!(body["parallel_tool_calls"], false);
    }

    #[test]
    fn switching_route_replays_visible_context_and_keeps_native_reasoning_on_its_source() {
        for protocol in [
            crate::LlmProtocol::Responses,
            crate::LlmProtocol::ChatCompletions,
        ] {
            let route = LlmConfig {
                model: "research-model".into(),
                base_url: "https://gateway.test/v1".into(),
                api_key: "fixture-A".into(),
                protocol,
                ..Default::default()
            };
            let mut answer = ChatMessage::assistant("document found");
            answer.reasoning_content = Some("native-detail".into());
            answer.provider_items = Some(vec![
                json!({"type":"reasoning","encrypted_content":"native-detail"}),
            ]);
            answer.replay_route = Some(route.replay_route());
            let history = [
                ChatMessage::user("read this"),
                answer,
                ChatMessage::tool_result("tool-1", "shared receipt"),
            ];
            let wire = |config: &LlmConfig| {
                match protocol {
                    crate::LlmProtocol::Responses => {
                        crate::responses::request_body(config, &history, &[], None)
                    }
                    crate::LlmProtocol::ChatCompletions => request_body(
                        &history,
                        &[],
                        config,
                        RequestTuning {
                            cache_scope: None,
                            thinking: true,
                            temperature: 0.2,
                            max_tokens: 1024,
                            parallel_tool_calls: None,
                        },
                        None,
                    ),
                }
                .to_string()
            };
            assert!(wire(&route).contains("native-detail"));
            for other in [
                LlmConfig {
                    model: "writer".into(),
                    ..route.clone()
                },
                LlmConfig {
                    api_key: "fixture-B".into(),
                    ..route.clone()
                },
                LlmConfig {
                    base_url: "https://second.test/v1".into(),
                    ..route.clone()
                },
            ] {
                let request = wire(&other);
                assert!(request.contains("document found") && request.contains("shared receipt"));
                assert!(!request.contains("native-detail"));
                assert!(!request.contains("replay_route"));
            }
        }
    }

    #[test]
    fn endpoint_extra_body_overlays_without_dropping_global_fields() {
        let merged = merge_extra_values(
            Some(json!({"cache_prompt": true, "top_k": 20})),
            Some(json!({"top_k": 10})),
        )
        .unwrap();
        assert_eq!(merged["cache_prompt"], true);
        assert_eq!(merged["top_k"], 10);
    }

    #[test]
    fn hosted_keys_are_not_sent_to_loopback_local_backends_by_default() {
        let endpoint = LlmConfig {
            api_key: "secret".into(),
            base_url: "http://127.0.0.1:11434/v1".into(),
            model: "qwen".into(),
            backend: LlmBackend::Ollama,
            extra_body: None,
            ..Default::default()
        };
        assert!(is_loopback_url(&endpoint.base_url));
        for url in [
            "http://127.0.0.2:80/v1",
            "http://127.255.42.1/v1",
            "http://127.1/v1",
            "http://[::1]/v1",
            "http://[::ffff:127.0.0.2]/v1",
            "http://LOCALHOST./v1",
            "http://service.localhost/v1",
            "http://0.0.0.0/v1",
        ] {
            assert!(is_loopback_url(url), "{url}");
            assert!(!should_send_api_key(&endpoint, url, false, true));
            assert!(should_send_api_key(&endpoint, url, true, false));
        }
        assert!(!is_loopback_url("https://localhost.example.org/v1"));
        let remote = LlmConfig {
            base_url: "https://llm.example/v1".into(),
            ..endpoint
        };
        assert!(should_send_api_key(&remote, &remote.base_url, false, false));
    }

    #[test]
    fn local_fallback_makes_missing_primary_key_ready() {
        let config = LlmConfig {
            fallbacks: vec![LlmEndpoint::new("http://127.0.0.1:11434/v1")],
            ..LlmConfig::default()
        };
        let client = super::DeepSeekClient::new(config).unwrap();
        assert!(client.is_ready());
    }

    #[tokio::test]
    async fn fallback_endpoint_is_used_before_streaming() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0_u8; 4096];
            let _ = socket.read(&mut request).await.unwrap();
            let body = concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"fallback-ok\"},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":150,\"prompt_tokens_details\":{\"cached_tokens\":96,\"cache_write_tokens\":40},\"completion_tokens\":2}}\n\n",
                "data: [DONE]\n\n"
            );
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket.write_all(response.as_bytes()).await.unwrap();
        });

        let config = LlmConfig {
            base_url: "http://127.0.0.1:1/v1".into(),
            backend: LlmBackend::OpenAiCompatible,
            fallbacks: vec![LlmEndpoint {
                model: Some("fallback-model".into()),
                backend: Some(LlmBackend::OpenAiCompatible),
                ..LlmEndpoint::new(format!("http://{address}/v1"))
            }],
            ..LlmConfig::default()
        };
        let client = super::DeepSeekClient::new(config).unwrap();
        let result = client
            .complete_once(&[ChatMessage::user("hello")], &[])
            .await
            .unwrap();
        assert_eq!(result.text, "fallback-ok");
        assert_eq!(result.usage.model, "fallback-model");
        assert_eq!(
            result.usage.requested_model.as_deref(),
            Some("fallback-model")
        );
        assert_eq!(result.usage.input_tokens, Some(150));
        assert_eq!(result.usage.cache_read_tokens, Some(96));
        assert_eq!(result.usage.cache_write_tokens, Some(40));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn fallback_uses_its_own_protocol_family_and_usage() {
        use crate::{LlmProtocol, LlmRequestOptions, ModelFamily};
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        for (primary, fallback, backend, model) in [
            (
                LlmProtocol::Responses,
                LlmProtocol::ChatCompletions,
                LlmBackend::Kei,
                "gemini-3.8-flash",
            ),
            (
                LlmProtocol::ChatCompletions,
                LlmProtocol::Responses,
                LlmBackend::OpenAiCompatible,
                "gpt-6.2-custom",
            ),
            (
                LlmProtocol::ChatCompletions,
                LlmProtocol::ChatCompletions,
                LlmBackend::Kei,
                "deepseek-chat",
            ),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                for attempt in 0..2 {
                    let (socket, _) = listener.accept().await.unwrap();
                    let mut socket = BufReader::new(socket);
                    let mut headers = String::new();
                    let mut length = None;
                    loop {
                        let mut line = String::new();
                        assert!(socket.read_line(&mut line).await.unwrap() > 0);
                        if line == "\r\n" {
                            break;
                        }
                        if let Some((_, n)) =
                            line.to_ascii_lowercase().split_once("content-length:")
                        {
                            length = Some(n.trim().parse::<usize>().unwrap());
                        }
                        headers.push_str(&line);
                    }
                    let mut buffer = vec![0; length.unwrap()];
                    socket.read_exact(&mut buffer).await.unwrap();
                    let request: serde_json::Value = serde_json::from_slice(&buffer).unwrap();
                    if attempt == 0 {
                        assert_eq!(request["prompt_cache_key"], "request-primary-only");
                        socket.write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
                        continue;
                    }
                    assert!(!headers.to_ascii_lowercase().contains("\r\nauthorization:"));
                    assert!(request.get("prompt_cache_key").is_none(), "{request}");
                    assert!(request.get("prompt_cache_retention").is_none());
                    assert_eq!(request["model"], model);
                    let payload = if fallback == LlmProtocol::ChatCompletions {
                        assert!(headers.starts_with("POST /v1/chat/completions "));
                        assert!(request["messages"].is_array() && request.get("input").is_none());
                        assert_eq!(request["stream_options"]["include_usage"], true);
                        json!({"choices":[{"message":{"content":"ok"},"finish_reason":"stop"}],
                            "usage":{"prompt_tokens":200,"prompt_tokens_details":{"cached_tokens":123}}})
                    } else {
                        assert!(headers.starts_with("POST /v1/responses "));
                        assert!(request["input"].is_array() && request.get("messages").is_none());
                        assert!(request.get("stream_options").is_none());
                        assert_eq!(request["input"][0]["role"], "system");
                        json!({"object":"response","status":"completed","output":[{"type":"message","content":[{"type":"output_text","text":"ok"}]}],
                            "usage":{"input_tokens":200,"input_tokens_details":{"cached_tokens":123}}})
                    }.to_string();
                    socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",payload.len(),payload).as_bytes()).await.unwrap();
                }
            });
            let mut route = LlmEndpoint::new(if fallback == LlmProtocol::ChatCompletions {
                format!("{base}/chat/completions")
            } else {
                base.clone()
            });
            if fallback == LlmProtocol::Responses {
                route.protocol = Some(fallback);
            }
            route.model = Some(model.into());
            route.backend = Some(backend);
            let client = super::DeepSeekClient::new(LlmConfig {
                api_key: "local-test".into(), base_url:base, protocol:primary,
                backend:LlmBackend::Kei, model:"private-deployment".into(), model_family:Some(ModelFamily::Gpt),
                extra_body:Some(json!({"prompt_cache_key":"profile-primary-only","prompt_cache_retention":"24h"})),
                fallbacks:vec![route], ..Default::default()
            }).unwrap();
            client.set_send_local_api_key(false);
            let (tx, _rx) = tokio::sync::mpsc::channel(20);
            let result = client
                .stream_chat_cancellable_with_options(
                    &[ChatMessage::system("persistent"), ChatMessage::user("go")],
                    &[],
                    tx,
                    None,
                    Some(LlmRequestOptions {
                        cache_scope: Some("session-1".into()),
                        extra_body: Some(json!({"prompt_cache_key":"request-primary-only"})),
                        ..Default::default()
                    }),
                )
                .await
                .unwrap();
            assert_eq!(result.text, "ok");
            assert_eq!(result.usage.model, model);
            assert_eq!(result.usage.protocol, fallback);
            assert_eq!(result.usage.cache_read_tokens, Some(123));
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn non_stream_json_response_is_projected_to_events() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let response = super::assemble_non_stream_response(
            r#"{"model":"kimi","choices":[{"message":{"content":"json-ok"},"usage":{"cached_tokens":17},"finish_reason":"stop"}],"usage":{"prompt_tokens":24}}"#,
            tx,
            crate::ModelUsage::new("local", crate::LlmProtocol::ChatCompletions),
            &crate::tool_names::ProviderTools::new(&[]),
        )
        .await
        .unwrap();
        assert_eq!(response.text, "json-ok");
        assert_eq!(response.usage.model, "kimi");
        assert_eq!(response.usage.requested_model.as_deref(), Some("local"));
        assert_eq!(response.usage.reported_model.as_deref(), Some("kimi"));
        assert_eq!(response.usage.cache_read_tokens, Some(17));
        assert_eq!(response.usage.input_tokens, Some(24));
        assert_eq!(response.usage.cache_write_tokens, None);
        assert!(matches!(rx.recv().await, Some(LlmEvent::TextDelta(text)) if text == "json-ok"));
        assert!(matches!(
            rx.recv().await,
            Some(LlmEvent::Finished(FinishReason::Stop))
        ));
    }

    #[tokio::test]
    async fn streamed_tool_slices_are_not_reemitted_and_preserve_length() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let fragments = [
            r#"{"prompt":""#.to_owned(),
            "中".repeat(20_000),
            r#""}"#.to_owned(),
        ];
        let arguments = fragments.concat();
        assert!(arguments.len() < 64 * 1024);
        for (reason, expected) in [
            ("length", FinishReason::Length),
            ("tool_calls", FinishReason::ToolCalls),
        ] {
            let mut body = String::new();
            for (index, fragment) in fragments.iter().enumerate() {
                let chunk = json!({"choices":[{"delta":{"tool_calls":[{
                    "index":0,"id":"call_fixture","type":"function",
                    "function":{"name":(index == 0).then_some("create_sub_agents"),
                                "arguments":fragment}
                }]}}]});
                body.push_str(&format!("data: {chunk}\n\n"));
            }
            let terminal = json!({"choices":[{"delta":{},"finish_reason":reason}]});
            body.push_str(&format!("data: {terminal}\n\ndata: [DONE]\n\n"));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = [0_u8; 8192];
                socket.read(&mut request).await.unwrap();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(response.as_bytes()).await.unwrap();
            });
            let client = super::DeepSeekClient::new(LlmConfig {
                base_url: format!("http://{address}/v1"),
                backend: LlmBackend::OpenAiCompatible,
                ..LlmConfig::default()
            })
            .unwrap();
            let (tx, mut rx) = tokio::sync::mpsc::channel(8);
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                client.stream_chat(&[ChatMessage::user("fixture")], &[], tx),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(result.tool_calls.len(), 1);
            let parsed = result.parsed_tool_calls().unwrap();
            assert_eq!(parsed[0].0, "call_fixture");
            assert_eq!(parsed[0].1, "create_sub_agents");
            assert_eq!(
                parsed[0].2,
                serde_json::from_str::<serde_json::Value>(&arguments).unwrap()
            );
            for fragment in &fragments {
                let Some(LlmEvent::ToolCallDelta(call)) = rx.recv().await else {
                    panic!("expected one event per provider slice");
                };
                assert_eq!(call.id.as_deref(), Some("call_fixture"));
                assert_eq!(call.function.unwrap().arguments.as_ref(), Some(fragment));
            }
            assert_eq!(result.finish_reason, expected);
            assert!(
                matches!(rx.recv().await, Some(LlmEvent::Finished(reason)) if reason == expected)
            );
            assert!(rx.recv().await.is_none(), "no duplicate final tool call");
            server.await.unwrap();
        }
    }

    #[tokio::test]
    async fn non_stream_tools_preserve_provider_failure_reason() {
        for (reason, expected) in [
            ("length", FinishReason::Length),
            (
                "content_filter",
                FinishReason::Other("content_filter".into()),
            ),
            ("tool_calls", FinishReason::ToolCalls),
            ("stop", FinishReason::ToolCalls),
        ] {
            // A valid JSON prefix is not evidence that a truncated call is complete.
            let payload = json!({"choices":[{"message":{"tool_calls":[{
                "id":"call_fixture","type":"function",
                "function":{"name":"create_sub_agents","arguments":"{\"agents\":[]}"}
            }]},"finish_reason":reason}]})
            .to_string();
            let (tx, mut rx) = tokio::sync::mpsc::channel(4);
            let meter = crate::ModelUsage::new("local", crate::LlmProtocol::ChatCompletions);
            let response = super::assemble_non_stream_response(
                &payload,
                tx,
                meter,
                &crate::tool_names::ProviderTools::new(&[]),
            )
            .await
            .unwrap();
            assert_eq!(response.parsed_tool_calls().unwrap().len(), 1);
            assert_eq!(response.finish_reason, expected);
            assert!(matches!(rx.recv().await, Some(LlmEvent::ToolCallDelta(_))));
            assert!(
                matches!(rx.recv().await, Some(LlmEvent::Finished(reason)) if reason == expected)
            );
            assert!(rx.recv().await.is_none());
        }
    }
}
