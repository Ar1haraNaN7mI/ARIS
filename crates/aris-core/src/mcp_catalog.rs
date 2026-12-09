use aris_tools::{ToolContext, ToolDefinition, ToolError, ToolHandler, ToolMetadata, ToolRegistry};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::{Arc, Weak};

pub(crate) const SEARCH: &str = "mcp_search";
pub(crate) const GUIDANCE: &str = concat!(
    "Use native MCP functions for service operations. Follow declared arguments and read the preceding result before dependent calls. ",
    "Evaluate a supplied rule set against the available records first. For each matching record, perform the rule's stated action: conditions and attributes describe where or how it applies. A branch with zero matches, or an action with no applicable rule, creates no work. Finish when the applicable actions and deliverables are complete. Distinguish an unavailable required input collection from a successfully inspected empty set. ",
    "For multiple targets, prefer an advertised native bulk operation whose input represents those targets and whose effects match the request. A trimmed catalog can be searched with mcp_search(array_input=true); check what the array represents. Otherwise, when two or more independent native operations have known arguments, submit all ready operations in source order in one mcp_batch. Use the canonical tool names in brackets in the native descriptions. Read the ordered receipts before planning dependent operations. Preserve confirmed changes when continuing. ",
    "Use identifiers from the user, actual service data, or the tool contract. An acknowledgement confirms only what it says. ",
    "If identifiers are missing, finish independent actions and use relevant read-only lookups. Ask for missing fields only for an explicitly assigned action, required input, or concrete match. In mcp_request_input, first finish and locally verify the requested partial deliverables. Then cite the supporting instruction or record and save all pending operations and completed changes in one call. A successful wait immediately ends this turn and displays your question to the operator. ",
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
            "Search connected MCP tools by operation, server, or keywords. Top matches appear in your next step's available functions. Set array_input=true to restrict candidates to tools advertising array parameters; inspect their schema for the intended targets.",
            json!({"type":"object","properties":{"query":{"type":"string","minLength":1},"array_input":{"type":"boolean"}},"required":["query"],"additionalProperties":false}),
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
        let array_input = args
            .get("array_input")
            .map(|v| {
                v.as_bool()
                    .ok_or_else(|| ToolError::Message("array_input must be a boolean".into()))
            })
            .transpose()?
            .unwrap_or(false);
        let names = search(&registry.definitions(), query, array_input);
        serde_json::to_string(&names).map_err(|error| ToolError::Message(error.to_string()))
    }
}

// Search the declared input schema, including local references. An array of
// labels on one issue and an array of target issues have different contracts;
// the caller sees the complete selected schema before dispatching.
fn declares_array_input(root: &Value) -> bool {
    let mut schemas = vec![root];
    let mut references = std::collections::HashSet::new();
    while let Some(schema) = schemas.pop() {
        let ty = &schema["type"];
        if ty == "array"
            || ty
                .as_array()
                .is_some_and(|types| types.iter().any(|t| t == "array"))
        {
            return true;
        }
        if let Some(properties) = schema["properties"].as_object() {
            schemas.extend(properties.values());
        }
        for key in ["anyOf", "oneOf", "allOf"] {
            if let Some(options) = schema[key].as_array() {
                schemas.extend(options);
            }
        }
        if let Some(reference) = schema["$ref"].as_str().and_then(|s| s.strip_prefix('#')) {
            if references.insert(reference) {
                schemas.extend(root.pointer(reference));
            }
        }
    }
    false
}

fn search(definitions: &[ToolDefinition], query: &str, array_input: bool) -> Vec<String> {
    let query = query.trim().to_lowercase();
    let words: Vec<_> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let mut matches = Vec::new();
    for tool in definitions.iter().filter(|tool| is_native(&tool.name)) {
        let name = tool.name.to_lowercase();
        let description = tool.description.to_lowercase();
        let properties = tool.parameters["properties"].as_object();
        let score: usize = words
            .iter()
            .map(|word| {
                2 * usize::from(name.contains(word))
                    + usize::from(description.contains(word))
                    + usize::from(properties.is_some_and(|fields| {
                        fields
                            .keys()
                            .any(|field| field.to_lowercase().contains(word))
                    }))
            })
            .sum();
        if score > 0 && (!array_input || declares_array_input(&tool.parameters)) {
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

        let matches = search(&catalogs(), "play", false);
        assert_eq!(matches, ["mcp.music.play"]);
        let followup = select(catalogs(), "find", Some(1), &matches);
        assert_eq!(names(followup), ["mcp.music.play", SEARCH]);
        assert!(search(&catalogs(), "read_file", false).is_empty());
        assert!(search(&catalogs(), "unavailable", false).is_empty());
    }

    #[test]
    fn discover_collection_operations_only_when_the_service_advertises_an_array() {
        let move_one = ToolDefinition::builtin(
            "mcp.files.move_file",
            "Move one file.",
            json!({"type":"object","properties":{"source":{"type":"string"},"destination":{"type":"string"}}}),
        );
        let mut tools = vec![move_one];
        assert!(search(&tools, "move", true).is_empty());
        assert_eq!(search(&tools, "move", false), ["mcp.files.move_file"]);

        tools.push(ToolDefinition::builtin(
            "mcp.files.apply", "Apply changes.",
            json!({"type":"object","properties":{"moves":{"$ref":"#/$defs/changes"}},
                   "$defs":{"changes":{"oneOf":[{"type":"null"},{"type":"array","items":{"type":"object"}}]}}}),
        ));
        let matches = search(&tools, "move", true);
        assert_eq!(matches, ["mcp.files.apply"]);
        tools.push(ToolDefinition::builtin(SEARCH, "Discover tools", json!({})));
        let selected = select(tools, "move", Some(1), &matches);
        assert_eq!(selected[0].name, "mcp.files.apply");
        assert!(selected[0].parameters["$defs"].is_object());
    }

    #[test]
    fn collection_search_ignores_unreferenced_definitions_and_recursive_scalars() {
        let schema = json!({"type":"object","properties":{"next":{"$ref":"#"},"state":{"enum":["open","closed"]}},
                            "$defs":{"unused":{"type":"array"}}});
        assert!(!declares_array_input(&schema));
        assert!(declares_array_input(&json!({"type":"object","properties":{
            "targets":{"type":["null","array"],"items":{"type":"string"}}
        }})));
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
