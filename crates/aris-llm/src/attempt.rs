//! Transport-level receipts. A logical model call can issue several HTTP
//! requests. Each is timed independently, including cancelled requests.
use crate::{AssembledResponse, FinishReason, LlmConfig, LlmError, LlmProtocol, ModelUsage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptStatus {
    Success,
    Truncated,
    Failed,
    Timeout,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptRoute {
    Primary,
    ProtocolRetry,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptReceipt {
    pub usage: ModelUsage,
    pub elapsed_ms: u64,
    pub status: AttemptStatus,
    pub http_status: Option<u16>,
    pub route: AttemptRoute,
    /// One-based HTTP request index within this logical call.
    pub attempt: u32,
    /// True for responses previously counted by the model.usage ledger.
    #[serde(default)]
    pub metered: bool,
    /// The request and, when present, response are on the official KEI origin.
    #[serde(default)]
    pub kei_gateway: bool,
    /// Searchable in KEI's request logs; never sourced from x-request-id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kei_request_id: Option<String>,
    /// Cooling routes bypassed immediately before this HTTP attempt.
    /// They have no request ID, metering data or attempt number of their own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skipped_routes: Vec<crate::SkippedRoute>,
}

/// Admit one outbound model request. A protocol retry or fallback needs its
/// own permit, while skipped routes and pre-cancelled calls never reach here.
/// Returning an error stops the logical call immediately.
pub trait AttemptGate: Send + Sync {
    fn acquire(&self, model: &str, kei_gateway: bool) -> Result<Box<dyn AttemptPermit>, String>;
}

/// An authenticated endpoint without the credential or any request body.
/// The same account can serve several models and both wire protocols.
/// This is deliberately neither serializable nor printable.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RouteIdentity {
    account: [u8; 32],
    model: [u8; 32],
}

impl RouteIdentity {
    pub fn for_config(config: &LlmConfig) -> Option<Self> {
        Self::for_model(config, &config.model)
    }

    pub(crate) fn for_model(config: &LlmConfig, model: &str) -> Option<Self> {
        if config.api_key.trim().is_empty() {
            return None;
        }
        let base = if config.base_url.trim().is_empty() {
            config.backend.default_base_url()
        } else {
            config.base_url.trim()
        };
        let url = reqwest::Url::parse(base).ok()?;
        if !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        let base = url.as_str().trim_end_matches('/');
        let gateway = base
            .strip_suffix("/chat/completions")
            .or_else(|| base.strip_suffix("/responses"))
            .unwrap_or(base);
        let gateway = if gateway == "https://kei-code.com" {
            "https://kei-code.com/v1"
        } else {
            gateway
        };
        let account = Sha256::new()
            .chain_update(b"aris:load:v1\0")
            .chain_update(gateway)
            .chain_update([0])
            .chain_update(&config.api_key)
            .finalize()
            .into();
        Some(Self {
            account,
            model: Sha256::digest(model).into(),
        })
    }

    /// Scope both opaque counters to a single project. Distinct endpoints
    /// never share a model bucket even if their public model names match.
    pub fn scoped(&self, scope: &[u8]) -> ([u8; 32], [u8; 32]) {
        let key: [u8; 32] = Sha256::new()
            .chain_update(scope)
            .chain_update(self.account)
            .finalize()
            .into();
        let route = Sha256::new()
            .chain_update(key)
            .chain_update(self.model)
            .finalize()
            .into();
        (key, route)
    }
}

/// Exactly one callback settles each permit. Both run synchronously and
/// `finish` may run from Drop if the caller abandons a request in flight.
pub trait AttemptPermit: Send + Sync {
    /// The request is built, authenticated and admitted by all gates.
    /// Called separately for protocol retries and backup endpoints.
    fn dispatched(&mut self, _route: &RouteIdentity) {}
    fn finish(&mut self, receipt: &AttemptReceipt);
    /// A rejected Responses protocol negotiation still used an HTTP slot.
    /// Only the transport can identify this case before a Chat retry.
    fn protocol_rejected(&mut self, receipt: &AttemptReceipt) {
        self.finish(receipt);
    }
    /// Release the reservation if the HTTP client rejected the local request
    /// before dispatch. No receipt is emitted in this case.
    fn not_dispatched(&mut self);
}

pub(crate) type Reporter<'a> = dyn Fn(AttemptReceipt) + Send + Sync + 'a;

fn official_origin(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("kei-code.com")
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
}

pub(crate) fn kei_target(original: &str, sent: &reqwest::Url) -> bool {
    // reqwest may already have converted URL credentials into Basic auth.
    official_origin(sent) && reqwest::Url::parse(original).is_ok_and(|url| official_origin(&url))
}

pub(crate) struct Attempt<'a> {
    report: Option<&'a Reporter<'a>>,
    pub permit: Option<Box<dyn AttemptPermit>>,
    credential: &'a str,
    started: Instant,
    http_status: Option<u16>,
    route: AttemptRoute,
    attempt: u32,
    kei_gateway: bool,
    explicit_oneapi_id: bool,
    pub skipped_routes: Vec<crate::SkippedRoute>,
    pub usage: ModelUsage,
}

impl<'a> Attempt<'a> {
    pub fn start(
        report: Option<&'a Reporter<'a>>,
        credential: &'a str,
        model: &str,
        protocol: LlmProtocol,
        route: AttemptRoute,
        attempt: u32,
        kei_gateway: bool,
    ) -> Self {
        Self {
            report,
            permit: None,
            credential,
            started: Instant::now(),
            http_status: None,
            route,
            attempt,
            kei_gateway,
            explicit_oneapi_id: false,
            skipped_routes: Vec::new(),
            usage: ModelUsage::new(model, protocol),
        }
    }

    pub fn headers(&mut self, response: &reqwest::Response) {
        self.http_status = Some(response.status().as_u16());
        self.kei_gateway &= official_origin(response.url());
        self.explicit_oneapi_id = self.usage.observe_headers(response.headers());
    }

    pub fn not_dispatched(mut self) {
        self.report = None;
        if let Some(mut permit) = self.permit.take() {
            permit.not_dispatched();
        }
    }

    pub fn finish(mut self, status: AttemptStatus) {
        self.emit(status, None, false);
    }

    pub fn protocol_rejected(mut self) {
        self.emit(AttemptStatus::Failed, None, true);
    }

    pub fn complete(mut self, result: &Result<AssembledResponse, LlmError>) {
        let status = match result {
            // A gateway can send a terminal tool_calls frame even when the
            // JSON arguments ended in the middle of a value. Keep metering
            // the response, and expose the same truncation the planner sees.
            Ok(response)
                if response.finish_reason == FinishReason::Length
                    || response
                        .tool_calls
                        .iter()
                        .filter_map(|call| call.function.as_ref()?.arguments.as_deref())
                        .any(|raw| {
                            !raw.trim().is_empty()
                                && serde_json::from_str::<serde::de::IgnoredAny>(raw)
                                    .is_err_and(|error| error.is_eof())
                        }) =>
            {
                AttemptStatus::Truncated
            }
            Ok(_) => AttemptStatus::Success,
            Err(LlmError::IncompleteToolCalls(..)) => AttemptStatus::Truncated,
            Err(LlmError::Api(reason)) if reason == "cancelled" => AttemptStatus::Cancelled,
            Err(LlmError::Http(reason)) if reason.starts_with("Model request timed out ") => {
                AttemptStatus::Timeout
            }
            Err(_) => AttemptStatus::Failed,
        };
        // JSON assembly can complete the counters in one operation.
        let returned = match result {
            Ok(response) => Some(&response.usage),
            Err(error) => error.usage(),
        };
        self.emit(status, returned, false);
    }

    fn emit(
        &mut self,
        status: AttemptStatus,
        returned: Option<&ModelUsage>,
        protocol_rejected: bool,
    ) {
        let report = self.report.take();
        let permit = self.permit.take();
        if report.is_none() && permit.is_none() {
            return;
        }
        let elapsed_ms = self
            .started
            .elapsed()
            .as_millis()
            .try_into()
            .unwrap_or(u64::MAX);
        let mut usage = returned.unwrap_or(&self.usage).clone();
        // Identifiers come from untrusted response headers and JSON. Never
        // persist a URL, echoed credential or message in an identifier field.
        let allowed = |value: &str| {
            let credential = self.credential.trim();
            !value.is_empty()
                && !value.contains("://")
                && !value.starts_with("//")
                && value != credential
                && (credential.len() < 8 || !value.contains(credential))
                && !value.to_ascii_lowercase().starts_with("sk-")
                && value
                    .chars()
                    .all(|c| c.is_alphanumeric() || "-_./:@+~=[]".contains(c))
        };
        for field in [
            &mut usage.requested_model,
            &mut usage.reported_model,
            &mut usage.request_id,
            &mut usage.gateway_request_id,
            &mut usage.upstream_request_id,
            &mut usage.response_id,
        ] {
            if field.as_deref().is_some_and(|value| !allowed(value)) {
                *field = None;
            }
        }
        usage.model = usage
            .reported_model
            .clone()
            .or_else(|| usage.requested_model.clone())
            .unwrap_or_default();
        let receipt = AttemptReceipt {
            skipped_routes: std::mem::take(&mut self.skipped_routes),
            kei_request_id: if self.kei_gateway && self.explicit_oneapi_id {
                usage.request_id.clone()
            } else {
                None
            },
            usage,
            elapsed_ms,
            status,
            http_status: self.http_status,
            route: self.route,
            attempt: self.attempt,
            metered: returned.is_some(),
            kei_gateway: self.kei_gateway,
        };
        if let Some(mut permit) = permit {
            if protocol_rejected {
                permit.protocol_rejected(&receipt);
            } else {
                permit.finish(&receipt);
            }
        }
        if let Some(report) = report {
            report(receipt);
        }
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        // select!, shutdown or an enclosing timeout may drop this future
        // before the transport itself observes cancellation.
        self.emit(AttemptStatus::Cancelled, None, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::Url;

    #[test]
    fn only_a_sanitized_explicit_kei_log_identifier_can_open_the_log() {
        for (official, oneapi, expected) in [
            (true, Some("kei-log-id"), Some("kei-log-id")),
            (true, None, None),
            (false, Some("kei-log-id"), None),
            (true, Some("private-key"), None),
            (true, Some("https://example.invalid"), None),
        ] {
            let headers = {
                let mut h = reqwest::header::HeaderMap::new();
                h.insert("x-request-id", "generic-id".parse().unwrap());
                h.insert("x-upstream-request-id", "upstream-id".parse().unwrap());
                if let Some(key) = oneapi {
                    h.insert("x-oneapi-request-id", key.parse().unwrap());
                }
                h
            };
            let reporter = |r: AttemptReceipt| {
                assert_eq!(r.kei_request_id.as_deref(), expected);
                assert_eq!(r.usage.upstream_request_id.as_deref(), Some("upstream-id"));
                if oneapi.is_none() {
                    assert_eq!(r.usage.request_id.as_deref(), Some("generic-id"));
                }
            };
            let mut attempt = Attempt::start(
                Some(&reporter),
                "private-key",
                "m",
                LlmProtocol::Responses,
                AttemptRoute::Primary,
                1,
                official,
            );
            attempt.explicit_oneapi_id = attempt.usage.observe_headers(&headers);
            attempt.finish(AttemptStatus::Failed);
        }
    }

    #[test]
    fn only_the_exact_https_origin_without_credentials_is_kei() {
        let actual = Url::parse("https://kei-code.com/v1/responses").unwrap();
        assert!(kei_target("https://KEI-CODE.COM:443/v1/responses", &actual));
        for other in [
            "https://kei-code.com.other.example",
            "https://sub.kei-code.com",
            "https://kei-code.com:444",
            "http://kei-code.com",
            "https://untrusted.example@kei-code.com",
            "https://:pw@kei-code.com",
            "https://other.example/?next=https://kei-code.com",
        ] {
            assert!(!kei_target(other, &actual));
            assert!(!kei_target(actual.as_str(), &Url::parse(other).unwrap()));
        }
    }
}
