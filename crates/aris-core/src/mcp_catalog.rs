use aris_tools::{ToolContext, ToolDefinition, ToolError, ToolHandler, ToolMetadata, ToolRegistry};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::{Arc, Weak};

pub(crate) const SEARCH: &str = "mcp_search";
pub(crate) const GUIDANCE: &str = concat!(
    "Use native MCP functions for service operations. Follow declared arguments and read the preceding result before dependent calls. ",
    "For multiple records, use a service's bulk operation when it supports the requested changes. Otherwise finish the dependent changes to each record together so an interruption leaves fewer partially updated records. ",
    "Use identifiers from the user, actual service data, or the tool contract. An acknowledgement confirms only what it says. ",
    "If identifiers are missing, finish independent actions and use relevant read-only lookups. When values remain unavailable, call mcp_request_input to save the unfinished operations and completed changes, write any requested partial local deliverables, then ask for the missing values. ",
    "For local workspace deliverables, write the file locally and read it back. Service filesystems have their own storage unless a shared mount is established. Report observed outcomes."
);

pub(crate) fn is_native(name: &str) -> bool {
    name.starts_with("mcp.")
}

struct Search(Weak<ToolRegistry>);

pub(crate) fn register(registry: &Arc<ToolRegistry>) {
    registry.register(Arc::new(Search(Arc::downgrade(registry))));
}

#[async_trait]
impl ToolHandler for Search {
    fn definition(&self) -> ToolDefinition {
        ToolDefinition::builtin(
            SEARCH,
            "Search connected MCP tools by operation, server, or keywords. Top matches appear in your next step's available functions. Search by exact name to narrow the results.",
            json!({"type":"object","properties":{"query":{"type":"string","minLength":1}},"required":["query"],"additionalProperties":false}),
        )
        .with_metadata(ToolMetadata::read_only())
    }

    async fn call(&self, args: Value, _ctx: &ToolContext) -> Result<String, ToolError> {
        let query = args["query"]
            .as_str()
            .ok_or_else(|| ToolError::Message("query is required".into()))?;
        let registry = self
            .0
            .upgrade()
            .ok_or_else(|| ToolError::Message("tool registry unavailable".into()))?;
        let names = search(&registry.definitions(), query);
        serde_json::to_string(&names).map_err(|error| ToolError::Message(error.to_string()))
    }
}

fn search(definitions: &[ToolDefinition], query: &str) -> Vec<String> {
    let query = query.trim().to_lowercase();
    let words: Vec<_> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let mut matches = Vec::new();
    for tool in definitions.iter().filter(|tool| is_native(&tool.name)) {
        let name = tool.name.to_lowercase();
        let description = tool.description.to_lowercase();
        let score: usize = words
            .iter()
            .map(|word| {
                2 * usize::from(name.contains(word)) + usize::from(description.contains(word))
            })
            .sum();
        if score > 0 {
            let exact = name == query || name.rsplit('.').next() == Some(query.as_str());
            matches.push((std::cmp::Reverse((exact, score)), &tool.name));
        }
    }
    matches.sort_unstable();
    matches
        .into_iter()
        .take(4)
        .map(|(_, name)| name.clone())
        .collect()
}

/// Keep the ordinary tool budget for function schemas. Like the mandatory
/// read_file tool, discovery can use one extra slot when the catalog is cut.
pub(crate) fn select(
    mut definitions: Vec<ToolDefinition>,
    query: &str,
    budget: Option<usize>,
    found: &[String],
) -> Vec<ToolDefinition> {
    let router = definitions
        .iter()
        .position(|tool| tool.name == SEARCH)
        .map(|i| definitions.remove(i));
    let mut selection = crate::select_tools_for_query(&definitions, query, budget);
    let Some(limit) = budget.filter(|limit| *limit > 0) else {
        return selection;
    };
    if let Some(router) = router {
        let mut pinned: Vec<_> = found
            .iter()
            .filter_map(|name| {
                definitions
                    .iter()
                    .find(|tool| tool.name == *name && is_native(name))
                    .cloned()
            })
            .take(limit)
            .collect();
        selection.retain(|tool| !pinned.iter().any(|matched| matched.name == tool.name));
        selection.truncate(limit - pinned.len());
        selection.append(&mut pinned);
        if definitions
            .iter()
            .filter(|tool| is_native(&tool.name))
            .any(|tool| !selection.iter().any(|selected| selected.name == tool.name))
        {
            selection.push(router);
        }
    }
    selection
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalogs() -> Vec<ToolDefinition> {
        ["read_file", "mcp.music.find", "mcp.music.play", SEARCH]
            .into_iter()
            .map(|name| ToolDefinition::builtin(name, name, json!({"type":"object"})))
            .collect()
    }

    #[test]
    fn compact_catalog_exposes_followup_discovered_after_first_step() {
        let names = |tools: Vec<ToolDefinition>| {
            tools.into_iter().map(|tool| tool.name).collect::<Vec<_>>()
        };
        let initial = select(catalogs(), "find", Some(1), &[]);
        assert_eq!(names(initial), ["mcp.music.find", SEARCH]);

        let matches = search(&catalogs(), "play");
        assert_eq!(matches, ["mcp.music.play"]);
        let followup = select(catalogs(), "find", Some(1), &matches);
        assert_eq!(names(followup), ["mcp.music.play", SEARCH]);
        assert!(search(&catalogs(), "read_file").is_empty());
        assert!(search(&catalogs(), "unavailable").is_empty());
    }

    #[test]
    fn search_router_is_hidden_when_all_native_tools_are_visible_or_absent() {
        for budget in [None, Some(3)] {
            let visible = select(catalogs(), "", budget, &[]);
            assert_eq!(visible.len(), 3);
            assert!(visible.iter().all(|tool| tool.name != SEARCH));
        }
        let local = catalogs()
            .into_iter()
            .filter(|tool| !is_native(&tool.name))
            .collect();
        let visible = select(local, "", Some(1), &[]);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].name, "read_file");
    }
}
