//! OpenAI Responses wire adapter for KEI gateways exposing /responses.
//! This is an API-key transport, not a Codex CLI login/session implementation.
use crate::tool_names::ProviderTools;
use crate::transport::{cancelled, read_json_body, stream_error, ModelProgress};
use crate::{
    AssembledResponse, ChatMessage, ContentPart, FinishReason, FunctionCallDelta, LlmConfig,
    LlmError, LlmEvent, LlmRequestOptions, Role, ToolCallDelta, ToolSpec,
};
use eventsource_stream::Eventsource;
use futures::StreamExt;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use tokio::sync::{mpsc, watch};

pub(crate) fn response_url(base: &str) -> String {
    let base = base.trim_end_matches('/');
    let base = base.strip_suffix("/chat/completions").unwrap_or(base);
    if base.ends_with("/responses") {
        base.into()
    } else {
        format!("{base}/responses")
    }
}

pub(crate) fn request_body(
    config: &LlmConfig,
    messages: &[ChatMessage],
    tools: &[ToolSpec],
    options: Option<&LlmRequestOptions>,
) -> Value {
    let family = crate::cache::route_family(
        config.backend,
        &config.base_url,
        &config.model,
        config.model_family,
    );
    let modern_gpt = crate::cache::has_developer_cache_boundary(family, &config.model);
    let transient_index = options
        .and_then(|o| o.turn_context_index)
        .filter(|_| crate::cache::is_gpt_at_least(family, &config.model, (6, 2)))
        .filter(|&i| messages.get(i).is_some_and(|m| m.role == Role::User));
    let mut input = Vec::new();
    let mut opening = true;
    let mut developer_boundary = None;
    let mut user_boundary = None;
    let route = config.replay_route();
    for (index, message) in messages.iter().enumerate() {
        if Some(index) == transient_index {
            continue;
        }
        opening &= message.role == Role::System;
        if let Some(items) = message
            .provider_items
            .as_ref()
            .filter(|_| message.can_replay_reasoning(&route, &config.model))
        {
            input.extend(
                items
                    .iter()
                    .filter(|item| item["type"] == "reasoning")
                    .cloned(),
            );
        }
        if message.role == Role::Tool {
            input.push(json!({"type":"function_call_output", "call_id":message.tool_call_id, "output":message.text()}));
            continue;
        }
        let role = match message.role {
            Role::System if opening && modern_gpt => "developer",
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
            Role::Tool => unreachable!(),
        };
        let content = match &message.content {
            Some(ContentPart::Text(text)) if !text.is_empty() => vec![json!({"type":if message.role == Role::Assistant {"output_text"} else {"input_text"},"text":text})],
            Some(ContentPart::Parts(parts)) => parts.iter().filter_map(|part| {
                match part.get("type").and_then(Value::as_str) {
                    Some("text") => Some(json!({"type":"input_text","text":part["text"]})),
                    Some("image_url") => Some(json!({"type":"input_image","image_url":part["image_url"]["url"],"detail":part["image_url"].get("detail").cloned().unwrap_or(json!("auto"))})),
                    _ => None,
                }
            }).collect(),
            _ => Vec::new(),
        };
        if !content.is_empty() {
            if message.role == Role::Assistant {
                input.push(json!({"role":role,"content":message.text()}));
            } else {
                if role == "developer" {
                    developer_boundary = Some(input.len());
                } else if role == "user"
                    && Some(index) != options.and_then(|o| o.turn_context_index)
                {
                    user_boundary.get_or_insert(input.len());
                }
                input.push(json!({"role":role,"content":content}));
            }
        }
        for call in message.tool_calls.as_deref().unwrap_or_default() {
            if let Some(function) = &call.function {
                input.push(json!({"type":"function_call","call_id":call.id,"name":function.name,"arguments":function.arguments.as_deref().unwrap_or("{}") }));
            }
        }
    }
    let mut body = json!({"model":config.model,"input":input,"stream":true,"store":false,"include":["reasoning.encrypted_content"],
        "max_output_tokens":options.and_then(|o| o.max_tokens).unwrap_or(config.max_tokens)});
    if let Some(index) = transient_index {
        // GPT-6.2 processes request-local instructions after the reusable
        // conversation. Never move the actual user's message or tool result.
        body["instructions"] = json!(messages[index].text());
    }
    // Reasoning deployments often reject temperature. The field is optional in
    // Responses, so send it only for profiles explicitly running without thinking.
    if !options.and_then(|o| o.thinking).unwrap_or(config.thinking) {
        body["temperature"] = json!(options
            .and_then(|o| o.temperature)
            .unwrap_or(config.temperature));
    }
    if !tools.is_empty() {
        body["tools"] = json!(tools.iter().map(|tool| json!({"type":"function","name":tool.function.name,"description":tool.function.description,"parameters":tool.function.parameters,"strict":false})).collect::<Vec<_>>());
        body["tool_choice"] = json!("auto");
        if let Some(value) = options.and_then(|o| o.parallel_tool_calls) {
            body["parallel_tool_calls"] = json!(value);
        }
    }
    for extra in [
        config.extra_body.as_ref(),
        options.and_then(|o| o.extra_body.as_ref()),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(object) = extra.as_object() {
            for (key, value) in object {
                if !matches!(
                    key.as_str(),
                    "model"
                        | "input"
                        | "stream"
                        | "store"
                        | "tools"
                        | "tool_choice"
                        | "max_output_tokens"
                        | "previous_response_id"
                        | "conversation"
                        | "instructions"
                ) {
                    body[key] = value.clone();
                }
            }
        }
    }
    if config.auto_protocol && config.is_kei_gpt() {
        crate::cache::normalize_auto_responses_fields(&mut body);
    }
    // The KEI Codex route rejects explicit breakpoints even on GPT-6.2 Sol.
    if modern_gpt
        && options.and_then(|o| o.cache_scope.as_ref()).is_some()
        && config.backend != crate::LlmBackend::Kei
        && reqwest::Url::parse(&config.base_url).is_ok_and(|url| {
            url.scheme() == "https"
                && url.host_str() == Some("api.openai.com")
                && url.port().is_none()
        })
        && body["prompt_cache_options"]["mode"] != "explicit"
    {
        for index in [developer_boundary, user_boundary].into_iter().flatten() {
            if let Some(part) = body["input"][index]["content"]
                .as_array_mut()
                .and_then(|parts| parts.iter_mut().rfind(|part| part["type"] == "input_text"))
            {
                part["prompt_cache_breakpoint"] = json!({"mode":"explicit"});
            }
        }
    }
    crate::cache::apply(
        &mut body,
        crate::LlmProtocol::Responses,
        family,
        options.and_then(|o| o.cache_scope.as_deref()),
        &config.base_url,
        &config.model,
        &config.api_key,
    );
    body
}

pub(crate) async fn consume(
    response: reqwest::Response,
    model: String,
    names: &ProviderTools<'_>,
    tx: mpsc::Sender<LlmEvent>,
    mut cancel: Option<watch::Receiver<bool>>,
    progress_timeout: std::time::Duration,
) -> Result<AssembledResponse, LlmError> {
    let mut usage = crate::ModelUsage::new(&model, crate::LlmProtocol::Responses)
        .with_request_id(response.headers());
    if response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("application/json"))
    {
        let body = read_json_body(response, &mut cancel, progress_timeout).await?;
        let value: Value = serde_json::from_slice(&body)
            .map_err(|error| LlmError::Api(format!("Invalid Responses JSON: {error}")))?;
        let result = assemble(&value, usage, names)?;
        emit_complete(&result, &tx).await;
        return Ok(result);
    }
    let mut stream = response.bytes_stream().eventsource();
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut calls: BTreeMap<usize, ToolCallDelta> = BTreeMap::new();
    let mut progress = ModelProgress::new(progress_timeout);
    loop {
        let next = tokio::select! {
            biased;
            _ = cancelled(&mut cancel) => return Err(LlmError::Api("cancelled".into())),
            error = progress.expired() => return Err(error),
            item = stream.next() => item,
        };
        let Some(event) = next else {
            return Err(LlmError::Api(
                "Responses stream ended before a terminal response event".into(),
            ));
        };
        let event = event.map_err(stream_error)?;
        let value: Value = serde_json::from_str(&event.data)
            .map_err(|e| LlmError::Api(format!("Invalid Responses event: {e}")))?;
        let kind = value
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or(&event.event);
        // Native tools can deliver typed progress (e.g. partial image data)
        // even when they don't produce an assistant text delta.
        if (kind.ends_with(".delta") && value["delta"].as_str().is_some_and(|s| !s.is_empty()))
            || (kind.ends_with(".partial_image")
                && value["partial_image_b64"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty()))
            || (matches!(
                kind,
                "response.output_item.added" | "response.output_item.done"
            ) && value["item"].is_object())
        {
            progress.advance();
        }
        match kind {
            "response.created" | "response.in_progress" => {
                observe_response(&mut usage, &value["response"]);
            }
            "response.output_text.delta" => {
                let delta = value["delta"].as_str().unwrap_or_default();
                text.push_str(delta);
                let _ = tx.send(LlmEvent::TextDelta(delta.into())).await;
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                let delta = value["delta"].as_str().unwrap_or_default();
                reasoning.push_str(delta);
                let _ = tx.send(LlmEvent::ReasoningDelta(delta.into())).await;
            }
            "response.output_item.added" | "response.output_item.done"
                if value["item"]["type"] == "function_call" =>
            {
                let index = value["output_index"].as_u64().unwrap_or(0) as usize;
                let item = &value["item"];
                let mut call = ToolCallDelta {
                    index: Some(index),
                    id: item["call_id"].as_str().map(str::to_owned),
                    r#type: Some("function".into()),
                    function: Some(FunctionCallDelta {
                        name: item["name"].as_str().map(str::to_owned),
                        arguments: item["arguments"].as_str().map(str::to_owned),
                    }),
                };
                names.restore(std::slice::from_mut(&mut call));
                calls.insert(index, call);
            }
            "response.function_call_arguments.delta" => {
                let index = value["output_index"].as_u64().unwrap_or(0) as usize;
                let call = calls.entry(index).or_default();
                let function = call.function.get_or_insert_with(Default::default);
                function
                    .arguments
                    .get_or_insert_with(String::new)
                    .push_str(value["delta"].as_str().unwrap_or_default());
            }
            "response.completed" | "response.incomplete" => {
                let mut result = assemble(&value["response"], usage, names)?;
                if result.text.is_empty() {
                    result.text = text.clone();
                }
                if result.reasoning.is_none() && !reasoning.is_empty() {
                    result.reasoning = Some(reasoning);
                }
                if result.tool_calls.is_empty() {
                    result.tool_calls = calls.into_values().collect();
                }
                if result.finish_reason == FinishReason::Length && !result.tool_calls.is_empty() {
                    return Err(LlmError::IncompleteToolCalls(
                        result.tool_calls,
                        Box::new(result.usage),
                    ));
                }
                if !result.tool_calls.is_empty() && result.finish_reason != FinishReason::Length {
                    result.finish_reason = FinishReason::ToolCalls;
                }
                if text.is_empty() && !result.text.is_empty() {
                    let _ = tx.send(LlmEvent::TextDelta(result.text.clone())).await;
                }
                for call in &result.tool_calls {
                    let _ = tx.send(LlmEvent::ToolCallDelta(call.clone())).await;
                }
                let _ = tx
                    .send(LlmEvent::Finished(result.finish_reason.clone()))
                    .await;
                return Ok(result);
            }
            "response.failed" | "error" => {
                if let Some(response) = value.get("response") {
                    observe_response(&mut usage, response);
                } else {
                    // An error event can carry usage and an unrelated event ID.
                    usage.observe(
                        value["model"].as_str(),
                        &value["usage"],
                        &value["usageMetadata"],
                    );
                }
                return Err(LlmError::ResponseError(
                    "Responses API reported a failed response; inspect the gateway request log",
                    Box::new(usage),
                ));
            }
            _ => {}
        }
    }
}

fn observe_response(usage: &mut crate::ModelUsage, value: &Value) {
    if let Some(id) = value["id"].as_str().filter(|id| !id.trim().is_empty()) {
        usage.response_id = Some(id.to_owned());
    }
    usage.observe(
        value["model"].as_str(),
        &value["usage"],
        &value["usageMetadata"],
    );
}

fn assemble(
    value: &Value,
    mut usage: crate::ModelUsage,
    names: &ProviderTools<'_>,
) -> Result<AssembledResponse, LlmError> {
    observe_response(&mut usage, value);
    if value.get("error").is_some_and(|v| !v.is_null()) || value["status"] == "failed" {
        return Err(LlmError::ResponseError(
            "Responses API returned an error",
            Box::new(usage),
        ));
    }
    let Some(output) = value.get("output").and_then(Value::as_array) else {
        return Err(LlmError::ResponseError(
            "Responses payload has no output array",
            Box::new(usage),
        ));
    };
    let mut text = String::new();
    let mut reasoning = String::new();
    let mut tool_calls = Vec::new();
    for (index, item) in output.iter().enumerate() {
        match item["type"].as_str().unwrap_or_default() {
            "message" => {
                for content in item["content"].as_array().into_iter().flatten() {
                    if content["type"] == "output_text" {
                        text.push_str(content["text"].as_str().unwrap_or_default());
                    }
                    if content["type"] == "refusal" {
                        text.push_str(content["refusal"].as_str().unwrap_or_default());
                    }
                }
            }
            "reasoning" => {
                for part in item["summary"].as_array().into_iter().flatten() {
                    reasoning.push_str(part["text"].as_str().unwrap_or_default());
                }
            }
            "function_call" => tool_calls.push(ToolCallDelta {
                index: Some(index),
                id: item["call_id"].as_str().map(str::to_owned),
                r#type: Some("function".into()),
                function: Some(FunctionCallDelta {
                    name: item["name"].as_str().map(str::to_owned),
                    arguments: item["arguments"].as_str().map(str::to_owned),
                }),
            }),
            _ => {}
        }
    }
    names.restore(&mut tool_calls);
    let finish_reason = if value["status"] == "incomplete" {
        FinishReason::Length
    } else if !tool_calls.is_empty() {
        FinishReason::ToolCalls
    } else {
        FinishReason::Stop
    };
    if finish_reason == FinishReason::Length && !tool_calls.is_empty() {
        return Err(LlmError::IncompleteToolCalls(tool_calls, Box::new(usage)));
    }
    let provider_items: Vec<Value> = output
        .iter()
        .filter(|item| item["type"] == "reasoning")
        .cloned()
        .collect();
    Ok(AssembledResponse {
        usage,
        replay_route: None,
        text,
        reasoning: if reasoning.is_empty() {
            None
        } else {
            Some(reasoning)
        },
        tool_calls,
        finish_reason,
        provider_items: if provider_items.is_empty() {
            None
        } else {
            Some(provider_items)
        },
    })
}

async fn emit_complete(result: &AssembledResponse, tx: &mpsc::Sender<LlmEvent>) {
    if !result.text.is_empty() {
        let _ = tx.send(LlmEvent::TextDelta(result.text.clone())).await;
    }
    if let Some(reasoning) = &result.reasoning {
        let _ = tx.send(LlmEvent::ReasoningDelta(reasoning.clone())).await;
    }
    for call in &result.tool_calls {
        let _ = tx.send(LlmEvent::ToolCallDelta(call.clone())).await;
    }
    let _ = tx
        .send(LlmEvent::Finished(result.finish_reason.clone()))
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn projects_tool_roundtrip_and_images_to_responses() {
        let mut assistant = ChatMessage::assistant("");
        assistant.tool_calls = Some(vec![ToolCallDelta {
            index: Some(0),
            id: Some("call-one".into()),
            r#type: Some("function".into()),
            function: Some(FunctionCallDelta {
                name: Some("read_file".into()),
                arguments: Some("{}".into()),
            }),
        }]);
        let mut image = ChatMessage::user("");
        image.content = Some(ContentPart::Parts(vec![
            json!({"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}),
        ]));
        let body = request_body(
            &LlmConfig::default(),
            &[
                ChatMessage::system("role"),
                assistant,
                ChatMessage::tool_result("call-one", "file content"),
                image,
            ],
            &[],
            None,
        );
        assert_eq!(body["input"][1]["type"], "function_call");
        assert_eq!(body["input"][2]["call_id"], "call-one");
        assert_eq!(body["input"][3]["content"][0]["type"], "input_image");
        assert_eq!(
            response_url("https://gateway/v1/chat/completions"),
            "https://gateway/v1/responses"
        );
        assert!(body.get("temperature").is_none());
    }
    #[test]
    fn modern_gpt_preserves_the_initial_developer_cache_boundary_across_turns() {
        let mut config = LlmConfig {
            backend: crate::LlmBackend::Kei,
            model: "gpt-6.2-sol".into(),
            protocol: crate::LlmProtocol::Responses,
            ..Default::default()
        };
        let options = LlmRequestOptions {
            cache_scope: Some("same-session".into()),
            ..Default::default()
        };
        let mut history = vec![
            ChatMessage::system("persistent policy"),
            ChatMessage::user("first"),
        ];
        let warm = request_body(&config, &history, &[], Some(&options));
        history.push(ChatMessage::assistant("answer"));
        history.push(ChatMessage::user("follow-up"));
        let next = request_body(&config, &history, &[], Some(&options));
        assert_eq!(warm["input"][0]["role"], "developer");
        assert_eq!(warm["input"], json!(next["input"].as_array().unwrap()[..2]));
        assert_eq!(next["prompt_cache_key"], warm["prompt_cache_key"]);
        assert!(next["prompt_cache_key"].is_string());
        assert!(next.get("instructions").is_none());
        for name in ["gpt-4o", "gpt-5.5", "gemini-3.8-flash", "grok-4"] {
            config.model = name.into();
            assert_eq!(
                request_body(&config, &history, &[], Some(&options))["input"][0]["role"],
                "system"
            );
        }
    }

    #[test]
    fn transient_turn_guidance_keeps_the_original_question_in_the_reusable_history() {
        let mut config = LlmConfig {
            backend: crate::LlmBackend::Kei,
            model: "gpt-6.2-sol".into(),
            ..Default::default()
        };
        let original =
            "ARIS context for the preceding request (routing, recalled notes and verification).";
        let history = [
            ChatMessage::system("persistent policy"),
            ChatMessage::user(original),
            ChatMessage::user("runtime notes"),
        ];
        let options = LlmRequestOptions {
            turn_context_index: Some(2),
            ..Default::default()
        };
        let body = request_body(&config, &history, &[], Some(&options));
        assert_eq!(body["input"].as_array().unwrap().len(), 2);
        assert_eq!(body["input"][1]["role"], "user");
        assert_eq!(body["input"][1]["content"][0]["text"], original);
        assert_eq!(body["instructions"], "runtime notes");

        for model in ["gpt-5.6", "gemini-3.8-flash"] {
            config.model = model.into();
            let body = request_body(&config, &history, &[], Some(&options));
            assert!(body.get("instructions").is_none());
            assert_eq!(body["input"][2]["content"][0]["text"], "runtime notes");
        }
    }

    #[test]
    fn explicit_breakpoints_only_mark_reusable_text_on_direct_openai() {
        let mut config = LlmConfig {
            backend: crate::LlmBackend::OpenAiCompatible,
            base_url: "https://api.openai.com/v1".into(),
            model: "gpt-5.6".into(),
            ..Default::default()
        };
        let history = [
            ChatMessage::system("base"),
            ChatMessage::system("policy"),
            ChatMessage::user("transient routing instruction"),
            ChatMessage::user("initial brief"),
            ChatMessage::assistant("first answer"),
            ChatMessage::user("follow-up"),
        ];
        let options = LlmRequestOptions {
            cache_scope: Some("same conversation".into()),
            turn_context_index: Some(2),
            ..Default::default()
        };
        let first = request_body(&config, &history[..4], &[], Some(&options));
        let warm = request_body(&config, &history, &[], Some(&options));
        assert_eq!(
            first["input"],
            json!(warm["input"].as_array().unwrap()[..4])
        );
        let mode =
            |i: usize| warm["input"][i]["content"][0]["prompt_cache_breakpoint"]["mode"].as_str();
        assert_eq!(mode(1), Some("explicit"));
        assert_eq!(mode(3), Some("explicit"));
        for i in [0, 2, 5] {
            assert_eq!(mode(i), None);
        }
        assert!(warm.get("prompt_cache_options").is_none());
        for (backend, url, model) in [
            (
                crate::LlmBackend::Kei,
                "https://kei-code.com/v1",
                "gpt-6.2-sol",
            ),
            (
                crate::LlmBackend::Kei,
                "https://private.example/v1",
                "gpt-6.2-sol",
            ),
            (
                crate::LlmBackend::OpenAiCompatible,
                "https://api.openai.com.example/v1",
                "gpt-6.2-sol",
            ),
            (
                crate::LlmBackend::OpenAiCompatible,
                "https://api.openai.com/v1",
                "gpt-5.5",
            ),
        ] {
            config.backend = backend;
            config.model = model.into();
            config.base_url = url.into();
            assert!(!request_body(&config, &history, &[], Some(&options))
                .to_string()
                .contains("prompt_cache_breakpoint"));
        }
    }

    #[tokio::test]
    async fn streams_real_http_function_calls_and_correlates_terminal_events() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let progress = json!({"type":"response.in_progress","response":{"model":"upstream-version","usage":{"input_tokens":150}}});
            let done = json!({"type":"response.completed","response":{"id":"resp_completed","status":"completed","usage":{"input_tokens_details":{"cached_tokens":100,"cache_write_tokens":30}},"output":[{"type":"function_call","call_id":"call_a","name":"read_file","arguments":"{\"path\":\"a.txt\"}"}]}});
            let failed =
                json!({"type":"response.failed","response":{"id":"resp_failed","status":"failed"}});
            let created = json!({"type":"response.created","response":{"id":"resp_initial"}});
            let error = json!({"type":"error","id":"event_id","usage":{"input_tokens":137}});
            for (first, terminal) in [(&progress, &done), (&progress, &failed), (&created, &error)]
            {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 16384];
                let n = socket.read(&mut request).await.unwrap();
                let request = String::from_utf8_lossy(&request[..n]);
                assert!(request.starts_with("POST /v1/responses"));
                assert!(request.contains("upstream-test"));
                let body = format!("data: {first}\n\ndata: {terminal}\n\n");
                socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).as_bytes()).await.unwrap();
            }
        });
        let config = LlmConfig {
            base_url: format!("http://{address}/v1"),
            model: "upstream-test".into(),
            backend: crate::LlmBackend::OpenAiCompatible,
            protocol: crate::LlmProtocol::Responses,
            ..Default::default()
        };
        let client = crate::OpenAiCompatibleClient::new(config).unwrap();
        let result = client
            .complete_once(&[ChatMessage::user("Read a file")], &[])
            .await
            .unwrap();
        assert_eq!(result.parsed_tool_calls().unwrap()[0].1, "read_file");
        assert_eq!(result.usage.model, "upstream-version");
        assert_eq!(
            result.usage.requested_model.as_deref(),
            Some("upstream-test")
        );
        assert_eq!(
            result.usage.reported_model.as_deref(),
            Some("upstream-version")
        );
        assert_eq!(result.usage.cache_read_tokens, Some(100));
        assert_eq!(result.usage.cache_write_tokens, Some(30));
        assert_eq!(result.usage.input_tokens, Some(150));
        assert_eq!(result.usage.response_id.as_deref(), Some("resp_completed"));
        assert_eq!(result.finish_reason, FinishReason::ToolCalls);
        for (expected_id, tokens) in [("resp_failed", 150), ("resp_initial", 137)] {
            let error = client
                .complete_once(&[ChatMessage::user("fixture")], &[])
                .await
                .unwrap_err();
            let receipt = error.usage().unwrap();
            assert_eq!(receipt.response_id.as_deref(), Some(expected_id));
            assert_eq!(receipt.input_tokens, Some(tokens));
        }
        server.await.unwrap();
    }

    #[test]
    fn encrypted_reasoning_is_replayed_only_in_responses_and_partial_calls_fail() {
        let output = json!({"id":"resp_json","status":"completed","output":[
            {"type":"reasoning","id":"rs_one","summary":[],"encrypted_content":"opaque-fixture"},
            {"type":"function_call","call_id":"call_one","name":"read_file","arguments":"{}"}
        ]});
        let new_meter = || crate::ModelUsage::new("gpt", crate::LlmProtocol::Responses);
        let names = ProviderTools::new(&[]);
        let response = assemble(&output, new_meter(), &names).unwrap();
        assert_eq!(response.usage.response_id.as_deref(), Some("resp_json"));
        let failed = assemble(
            &json!({"id":"resp_json_failed","status":"failed"}),
            new_meter(),
            &names,
        )
        .unwrap_err();
        assert_eq!(
            failed.usage().unwrap().response_id.as_deref(),
            Some("resp_json_failed")
        );
        let mut earlier = new_meter();
        observe_response(&mut earlier, &json!({"id":"resp_created"}));
        let partial = assemble(&json!({"id":"  ","output":[]}), earlier, &names).unwrap();
        assert_eq!(partial.usage.response_id.as_deref(), Some("resp_created"));
        let assistant = response.as_assistant_message();
        assert!(!serde_json::to_string(&assistant)
            .unwrap()
            .contains("opaque-fixture"));
        let body = request_body(
            &LlmConfig::default(),
            &[assistant, ChatMessage::tool_result("call_one", "done")],
            &[],
            None,
        );
        assert_eq!(body["input"][0]["encrypted_content"], "opaque-fixture");
        assert_eq!(body["input"][1]["type"], "function_call");
        assert_eq!(body["input"][2]["type"], "function_call_output");
        let mut incomplete = output;
        incomplete["status"] = json!("incomplete");
        assert!(assemble(&incomplete, new_meter(), &names).is_err());
    }

    #[tokio::test]
    async fn truncated_response_stream_is_an_error() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 8192];
            socket.read(&mut request).await.unwrap();
            let body = "data: {\"type\":\"response.output_text.delta\",\"delta\":\"partial\"}\n\n";
            socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).as_bytes()).await.unwrap();
        });
        let client = crate::OpenAiCompatibleClient::new(LlmConfig {
            base_url: format!("http://{address}/v1"),
            model: "offline".into(),
            backend: crate::LlmBackend::OpenAiCompatible,
            protocol: crate::LlmProtocol::Responses,
            ..Default::default()
        })
        .unwrap();
        let error = client
            .complete_once(&[ChatMessage::user("fixture")], &[])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("terminal response"));
        server.await.unwrap();
    }

    #[tokio::test]
    async fn cancellation_interrupts_responses_waiting_for_headers() {
        use tokio::io::AsyncReadExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0u8; 8192];
            socket.read(&mut request).await.unwrap();
            ready_tx.send(()).unwrap();
            std::future::pending::<()>().await;
        });
        let client = crate::OpenAiCompatibleClient::new(LlmConfig {
            base_url: format!("http://{address}/v1"),
            model: "offline".into(),
            backend: crate::LlmBackend::OpenAiCompatible,
            protocol: crate::LlmProtocol::Responses,
            ..Default::default()
        })
        .unwrap();
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (tx, _rx) = mpsc::channel(32);
        let task = tokio::spawn(async move {
            client
                .stream_chat_cancellable(&[ChatMessage::user("fixture")], &[], tx, Some(cancel_rx))
                .await
        });
        ready_rx.await.unwrap();
        cancel_tx.send(true).unwrap();
        let result = tokio::time::timeout(std::time::Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(result.unwrap_err().to_string().contains("cancelled"));
        server.abort();
    }
}
