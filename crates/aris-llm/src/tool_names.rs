//! Keep tool namespaces in the workspace while sending portable function names on the wire.
use crate::types::{ChatMessage, ToolCallDelta, ToolSpec};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::HashMap;

pub(crate) struct ProviderTools<'a> {
    pub specs: Cow<'a, [ToolSpec]>,
    canonical: HashMap<String, &'a str>,
}

pub fn provider_tool_alias(name: &str) -> Option<String> {
    let (namespace, path) = name.split_once('.')?;
    let prefix = match namespace {
        "plugin" => "ext",
        "mcp" => "mcp",
        _ => return None,
    };
    let readable: String = path
        .chars()
        .take(36)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let digest = Sha256::digest(name.as_bytes());
    Some(format!("{prefix}_{readable}_{:.20}", format!("{digest:x}")))
}

impl<'a> ProviderTools<'a> {
    pub fn new(tools: &'a [ToolSpec]) -> Self {
        let mut specs: Cow<'_, [ToolSpec]> = Cow::Borrowed(tools);
        let mut canonical = HashMap::new();
        for (i, tool) in tools.iter().enumerate() {
            if let Some(alias) = provider_tool_alias(&tool.function.name) {
                specs.to_mut()[i].function.name = alias.clone();
                canonical.insert(alias, tool.function.name.as_str());
            }
        }
        Self { specs, canonical }
    }

    pub fn history<'h>(&self, messages: &'h [ChatMessage]) -> Cow<'h, [ChatMessage]> {
        let mut result: Cow<'_, [ChatMessage]> = Cow::Borrowed(messages);
        for (i, message) in messages.iter().enumerate() {
            let Some(calls) = &message.tool_calls else {
                continue;
            };
            for (j, call) in calls.iter().enumerate() {
                if let Some(alias) = call
                    .function
                    .as_ref()
                    .and_then(|f| f.name.as_deref())
                    .and_then(provider_tool_alias)
                {
                    let target = &mut result.to_mut()[i].tool_calls.as_mut().unwrap()[j];
                    target.function.as_mut().unwrap().name = Some(alias);
                }
            }
        }
        result
    }

    pub fn canonical_name(&self, wire: &str) -> Option<&str> {
        self.canonical.get(wire).copied()
    }

    pub fn is_alias_prefix(&self, prefix: &str) -> bool {
        self.canonical.keys().any(|alias| alias.starts_with(prefix))
    }

    pub fn restore(&self, calls: &mut [ToolCallDelta]) {
        for function in calls.iter_mut().filter_map(|c| c.function.as_mut()) {
            if let Some(original) = function
                .name
                .as_deref()
                .and_then(|n| self.canonical_name(n))
            {
                function.name = Some(original.to_owned());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FunctionCallDelta, ToolFunctionSpec};
    #[test]
    fn namespaced_calls_and_prior_turns_keep_the_same_portable_identity() {
        for name in [
            "plugin.广告日报.campaign-metrics.calculate_totals",
            "mcp.广告日报.campaign-metrics.calculate_totals",
        ] {
            check_roundtrip(name);
        }
    }

    fn check_roundtrip(name: &str) {
        let spec = ToolSpec {
            kind: "function".into(),
            function: ToolFunctionSpec {
                name: name.into(),
                description: "Calculate".into(),
                parameters: serde_json::json!({"type":"object"}),
            },
        };
        let tools = [spec];
        let mapped = ProviderTools::new(&tools);
        let alias = &mapped.specs[0].function.name;
        assert!(
            alias.len() <= 64
                && alias
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        );
        assert_ne!(
            alias,
            &provider_tool_alias(&name.replace("广告", "每日")).unwrap()
        );
        let mut calls = vec![ToolCallDelta {
            function: Some(FunctionCallDelta {
                name: Some(alias.clone()),
                arguments: Some("{}".into()),
            }),
            ..Default::default()
        }];
        mapped.restore(&mut calls);
        assert_eq!(
            calls[0].function.as_ref().unwrap().name.as_deref(),
            Some(name)
        );
        let mut message = ChatMessage::assistant("result");
        message.tool_calls = Some(calls);
        let history = [message];
        let disabled = ProviderTools::new(&[]);
        assert_eq!(
            disabled.history(&history)[0].tool_calls.as_ref().unwrap()[0]
                .function
                .as_ref()
                .unwrap()
                .name
                .as_ref(),
            Some(alias)
        );
    }
}
