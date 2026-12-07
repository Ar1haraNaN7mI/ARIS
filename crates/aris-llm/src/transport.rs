use crate::LlmError;
use eventsource_stream::EventStreamError;
use std::{future::pending, time::Duration};
use tokio::sync::watch;
use tokio::time::Instant;

pub(crate) fn configured_timeout(name: &str, default_secs: u32) -> Result<Duration, LlmError> {
    let seconds = match std::env::var(name) {
        Ok(value) => value
            .parse::<u32>()
            .ok()
            .filter(|seconds| *seconds > 0)
            .ok_or_else(|| {
                LlmError::Http(format!("{name} must be a positive number of seconds"))
            })?,
        Err(std::env::VarError::NotPresent) => default_secs,
        Err(_) => return Err(LlmError::Http(format!("Invalid {name}"))),
    };
    Ok(Duration::from_secs(seconds.into()))
}

/// Transport keepalives still count as network activity. Only observed model
/// output, tool activity or JSON payload data should extend this second clock.
pub(crate) struct ModelProgress {
    limit: Duration,
    deadline: Instant,
}

impl ModelProgress {
    pub fn new(limit: Duration) -> Self {
        Self {
            limit,
            deadline: Instant::now() + limit,
        }
    }

    pub fn advance(&mut self) {
        self.deadline = Instant::now() + self.limit;
    }

    pub async fn expired(&self) -> LlmError {
        tokio::time::sleep_until(self.deadline).await;
        LlmError::Http("Model request timed out waiting for model progress".into())
    }
}

pub(crate) async fn read_json_body(
    mut response: reqwest::Response,
    cancel: &mut Option<watch::Receiver<bool>>,
    limit: Duration,
) -> Result<Vec<u8>, LlmError> {
    let mut progress = ModelProgress::new(limit);
    let mut bytes = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    loop {
        let chunk = tokio::select! {
            biased;
            _ = cancelled(cancel) => return Err(LlmError::Api("cancelled".into())),
            error = progress.expired() => return Err(error),
            result = response.chunk() => result.map_err(|e| http_error(e, "reading the response body"))?,
        };
        let Some(chunk) = chunk else { return Ok(bytes) };
        let mut has_data = false;
        for &byte in &chunk {
            // Whitespace inside a JSON string belongs to the result. Outside a
            // string it can be gateway padding, even after the opening brace.
            has_data |= in_string || !byte.is_ascii_whitespace();
            if escaped {
                escaped = false;
            } else if in_string && byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_string = !in_string;
            }
        }
        if has_data {
            progress.advance();
        }
        bytes.extend_from_slice(&chunk);
    }
}

pub(crate) async fn cancelled(cancel: &mut Option<watch::Receiver<bool>>) {
    if let Some(receiver) = cancel {
        loop {
            if *receiver.borrow_and_update() {
                return;
            }
            if receiver.changed().await.is_err() {
                break;
            }
        }
    }
    pending::<()>().await
}

pub(crate) fn http_error(error: reqwest::Error, phase: &str) -> LlmError {
    if error.is_timeout() {
        let phase = if error.is_connect() {
            "connecting to the model endpoint"
        } else {
            phase
        };
        return LlmError::Http(format!("Model request timed out while {phase}"));
    }
    LlmError::Http(error.to_string())
}

pub(crate) fn stream_error(error: EventStreamError<reqwest::Error>) -> LlmError {
    match error {
        EventStreamError::Transport(error) => {
            http_error(error, "waiting for the next stream bytes")
        }
        other => LlmError::Http(other.to_string()),
    }
}
