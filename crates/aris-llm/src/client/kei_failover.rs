//! Only pre-response transient failures can move a call to another KEI profile.
use crate::{ChatMessage, LlmConfig};
use serde_json::Value;
use std::{borrow::Cow, error::Error, io, time::Duration};

/// Reasoning may be model-specific or encrypted. Older transcripts without a
/// complete route identity still carry portable text, tool calls and results.
pub(super) fn history<'a>(
    config: &LlmConfig,
    messages: &'a [ChatMessage],
) -> Cow<'a, [ChatMessage]> {
    let route = config.replay_route();
    let mut result = Cow::Borrowed(messages);
    for (i, message) in messages.iter().enumerate() {
        if (message.reasoning_content.is_some() || message.provider_items.is_some())
            && message.replay_route.as_deref() != Some(route.as_str())
        {
            let item = &mut result.to_mut()[i];
            item.reasoning_content = None;
            item.provider_items = None;
        }
    }
    result
}

/// Called only when execute() failed before handing back any headers.
pub(super) fn connection_failure(error: &reqwest::Error) -> bool {
    if error.is_timeout() || error.is_connect() {
        return true;
    }
    if !error.is_request() || error.is_redirect() {
        return false;
    }
    let mut source = error.source();
    while let Some(cause) = source {
        if cause.downcast_ref::<io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
            )
        }) || cause.to_string() == "connection closed before message completed"
        {
            return true;
        }
        source = cause.source();
    }
    false
}

pub(super) async fn retryable(response: reqwest::Response, probe: bool, timeout: Duration) -> bool {
    if !probe
        && !matches!(response.status().as_u16(), 408 | 429 | 500 | 502..=504 | 520..=524 | 529)
    {
        return false;
    }
    if response
        .headers()
        .get("x-should-retry")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|s| s.eq_ignore_ascii_case("false"))
    {
        return false;
    }
    let Ok(Ok(body)) = tokio::time::timeout(timeout, response.text()).await else {
        return false;
    };
    !permanent_error(&body)
}

fn permanent_error(body: &str) -> bool {
    let value = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    let error = &value["error"];
    if [&value, error, &error["metadata"]]
        .iter()
        .any(|v| v["retryable"] == false || v["should_retry"] == false || v["skip_retry"] == true)
    {
        return true;
    }
    // KEI forwards both OpenAI-style {error:{code,type,message}} and
    // provider-specific errors. Include plain text gateway responses too.
    let text = if value.is_null() {
        body.to_owned()
    } else {
        value.to_string()
    }
    .to_ascii_lowercase()
    .replace(['_', '-', ':'], " ");
    [
        "insufficient quota",
        "insufficient user quota",
        "pre consume token quota failed",
        "insufficient balance",
        "insufficient credit",
        "credit balance is too low",
        "quota exhausted",
        "quota insufficient",
        "exceeded your current quota",
        "billing hard limit",
        "billing not active",
        "payment required",
        "余额不足",
        "额度不足",
        "配额不足",
        "欠费",
        "余额已用尽",
        "额度已用尽",
        "invalid api key",
        "invalid key",
        "authentication error",
        "unauthorized",
        "permission denied",
        "access denied",
        "forbidden",
        "account disabled",
        "invalid request",
        "invalid argument",
        "bad request",
        "context length exceeded",
        "model not found",
        "model price error",
        "sensitive words detected",
        "prompt blocked",
        "content policy",
        "content filter",
        "non retryable",
        "not retryable",
        "do not retry",
    ]
    .iter()
    .any(|reason| text.contains(reason))
}
