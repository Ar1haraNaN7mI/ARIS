use crate::{EventEnvelope, EventSource, Runtime};
use anyhow::{Context, Result};
use aris_llm::{LlmProtocol, ModelUsage};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufRead, BufReader, ErrorKind, Read};
use std::path::{Path, PathBuf};

const EVENT_TYPE: &str = "model.usage";

impl Runtime {
    pub fn record_model_usage(&self, usage: &ModelUsage, stage: &str, session: Option<&str>) {
        let workspace = self
            .workspace_root
            .canonicalize()
            .unwrap_or_else(|_| self.workspace_root.clone());
        let event = EventEnvelope::new(
            EVENT_TYPE,
            json!({
                "workspace":workspace, "stage":stage, "session_id":session, "usage":usage
            }),
        )
        .with_source(EventSource::Model);
        if let Err(error) = self.record_event(event) {
            tracing::warn!(%error, "Could not persist model usage");
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ProviderReceipt {
    pub workspace: PathBuf,
    pub session_id: Option<String>,
    pub stage: Option<String>,
    pub usage: ModelUsage,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct TimedReceipt {
    pub occurred_at: Option<String>,
    pub payload: ProviderReceipt,
}

/// Read a bounded, read-only snapshot, skipping unrelated events and an
/// unfinished final record from a concurrent writer.
fn visit_receipts(
    outer_home: &Path,
    workspace: &Path,
    session: Option<&str>,
    mut visit: impl FnMut(TimedReceipt),
) -> Result<()> {
    #[derive(Deserialize)]
    struct Header<'a> {
        event_type: &'a str,
    }
    let log = outer_home.join("events/events.jsonl");
    let file = match File::open(&log) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error).with_context(|| format!("open {}", log.display())),
    };
    let limit = file.metadata()?.len();
    let mut lines = BufReader::new(file.take(limit));
    let workspace = workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_owned());
    let mut line = Vec::new();
    let mut number = 0;
    loop {
        line.clear();
        if lines.read_until(b'\n', &mut line)? == 0 {
            break;
        }
        number += 1;
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let header: Header = match serde_json::from_slice(&line) {
            Ok(header) => header,
            Err(error) if !line.ends_with(b"\n") && error.is_eof() => break,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("invalid event at {}:{number}", log.display()))
            }
        };
        if header.event_type != EVENT_TYPE {
            continue;
        }
        let receipt: TimedReceipt = serde_json::from_slice(&line)
            .with_context(|| format!("invalid model usage at {}:{number}", log.display()))?;
        let row = &receipt.payload;
        if row.workspace != workspace
            || session.is_some_and(|id| row.session_id.as_deref() != Some(id))
        {
            continue;
        }
        visit(receipt);
    }
    Ok(())
}

pub fn receipts(
    outer_home: &Path,
    workspace: &Path,
    session: Option<&str>,
) -> Result<Vec<TimedReceipt>> {
    let mut rows = Vec::new();
    visit_receipts(outer_home, workspace, session, |receipt| rows.push(receipt))?;
    Ok(rows)
}

pub fn cache_stats(
    outer_home: &Path,
    workspace: &Path,
    session: Option<&str>,
) -> Result<Vec<ModelCacheStats>> {
    let mut groups = BTreeMap::new();
    visit_receipts(outer_home, workspace, session, |receipt| {
        let row = receipt.payload;
        let group = groups
            .entry((row.usage.model.clone(), row.usage.protocol))
            .or_insert_with(|| ModelCacheStats::new(&row.usage));
        group.add(&row.usage);
    })?;
    Ok(groups.into_values().collect())
}

#[derive(Debug, Serialize)]
pub struct ModelCacheStats {
    pub model: String,
    pub protocol: LlmProtocol,
    pub requests: u64,
    pub input_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub measured_requests: u64,
    pub measured_input_tokens: u64,
    pub measured_cache_read_tokens: u64,
    pub cache_hit_rate: Option<f64>,
}

impl ModelCacheStats {
    fn new(usage: &ModelUsage) -> Self {
        Self {
            model: usage.model.clone(),
            protocol: usage.protocol,
            requests: 0,
            input_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            output_tokens: None,
            measured_requests: 0,
            measured_input_tokens: 0,
            measured_cache_read_tokens: 0,
            cache_hit_rate: None,
        }
    }

    fn add(&mut self, usage: &ModelUsage) {
        self.requests += 1;
        for (total, count) in [
            (&mut self.input_tokens, usage.input_tokens),
            (&mut self.cache_read_tokens, usage.cache_read_tokens),
            (&mut self.cache_write_tokens, usage.cache_write_tokens),
            (&mut self.output_tokens, usage.output_tokens),
        ] {
            if let Some(value) = count {
                *total = Some(total.unwrap_or(0).saturating_add(value));
            }
        }
        if let (Some(input), Some(read)) = (usage.input_tokens, usage.cache_read_tokens) {
            if read <= input {
                self.measured_requests += 1;
                self.measured_input_tokens = self.measured_input_tokens.saturating_add(input);
                self.measured_cache_read_tokens =
                    self.measured_cache_read_tokens.saturating_add(read);
                if self.measured_input_tokens > 0 {
                    self.cache_hit_rate = Some(
                        self.measured_cache_read_tokens as f64 / self.measured_input_tokens as f64,
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_usage_is_read_only_and_scopes_an_in_progress_log() {
        let root = std::env::temp_dir().join(format!("aris-read-usage-{}", uuid::Uuid::new_v4()));
        let workspace = root.join("work");
        assert!(cache_stats(&root, &workspace, None).unwrap().is_empty());
        assert!(!root.exists());
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir(root.join("events")).unwrap();
        let log = root.join("events/events.jsonl");
        let entry = |path: &Path, session: &str| {
            json!({"event_type":EVENT_TYPE, "payload":{
            "workspace":path,"session_id":session,"usage":{
                "model":"provider-model","protocol":"responses","input_tokens":100,"cache_read_tokens":40
            }
        }}).to_string()
        };
        let canonical = workspace.canonicalize().unwrap();
        let complete = [
            entry(&canonical, "s1"),
            entry(&root, "s1"),
            entry(&canonical, "s2"),
            entry(&canonical, "s1"),
        ]
        .join("\n");
        for tail in ["", "\n{\"event_type\":\"model.us"] {
            let bytes = format!("{complete}{tail}");
            std::fs::write(&log, &bytes).unwrap();
            let stats = cache_stats(&root, &workspace, Some("s1")).unwrap();
            assert_eq!(stats[0].requests, 2);
            assert_eq!(stats[0].cache_hit_rate, Some(0.4));
            let rows = receipts(&root, &workspace, Some("s1")).unwrap();
            assert_eq!(rows.len(), 2);
            assert!(rows
                .iter()
                .all(|row| row.payload.usage.requested_model.is_none()
                    && row.payload.usage.reported_model.is_none()
                    && row.payload.session_id.as_deref() == Some("s1")));
            assert_eq!(std::fs::read(&log).unwrap(), bytes.as_bytes());
        }
        let corrupt = format!("{complete}\n{{bad}}\n");
        std::fs::write(&log, &corrupt).unwrap();
        assert!(cache_stats(&root, &workspace, None).is_err());
        assert_eq!(std::fs::read(&log).unwrap(), corrupt.as_bytes());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn hit_rate_is_input_weighted_and_counts_only_paired_measurements() {
        let mut receipt = ModelUsage {
            protocol: LlmProtocol::Responses,
            model: "gpt".into(),
            requested_model: Some("gpt".into()),
            reported_model: Some("gpt".into()),
            request_id: None,
            gateway_request_id: None,
            upstream_request_id: None,
            response_id: None,
            input_tokens: Some(1000),
            cache_read_tokens: None,
            cache_write_tokens: None,
            output_tokens: None,
        };
        let mut group = ModelCacheStats::new(&receipt);
        group.add(&receipt);
        assert_eq!(group.cache_hit_rate, None);
        assert_eq!(group.cache_read_tokens, None);
        receipt.input_tokens = Some(80);
        receipt.cache_read_tokens = Some(0);
        group.add(&receipt);
        receipt.input_tokens = Some(20);
        receipt.cache_read_tokens = Some(10);
        group.add(&receipt);
        assert_eq!(group.input_tokens, Some(1100));
        assert_eq!(group.cache_hit_rate, Some(0.1));
        assert_eq!((group.measured_requests, group.requests), (2, 3));
    }
}
