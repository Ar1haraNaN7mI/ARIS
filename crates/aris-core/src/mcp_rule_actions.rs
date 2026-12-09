//! Derive an advisory action list from an observed, unambiguous literal rule table.
use indexmap::IndexMap;
use serde::{de, Deserialize, Deserializer};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::fmt;

#[derive(Deserialize)]
struct Table {
    rules: Vec<Rule>,
    #[serde(flatten)]
    collections: IndexMap<String, Records>,
}

// Parse the map from the observed text so "10" followed by "2" stays in that
// order. Duplicate target IDs make the interpretation ambiguous.
struct Records(IndexMap<String, Value>);

impl<'de> Deserialize<'de> for Records {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> de::Visitor<'de> for Visitor {
            type Value = Records;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a single mapping of distinct target IDs to scalar values")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Records, A::Error> {
                let mut rows = IndexMap::new();
                while let Some((id, value)) = map.next_entry::<String, Value>()? {
                    if id.trim().is_empty() || !scalar(&value) || rows.insert(id, value).is_some() {
                        return Err(de::Error::custom("invalid or ambiguous record"));
                    }
                }
                Ok(Records(rows))
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

fn scalar(value: &Value) -> bool {
    value.is_string() || value.is_boolean() || value.is_number()
}

#[derive(Deserialize)]
struct Rule {
    action: String,
    #[serde(default)]
    pattern: Option<Value>,
    #[serde(default)]
    equals: Option<Value>,
    #[serde(flatten)]
    attributes: IndexMap<String, Value>,
}

impl Table {
    fn plan(&self) -> Option<Value> {
        if self.collections.len() != 1 {
            return None;
        }
        let (collection, Records(records)) = self.collections.first()?;
        let mut conditions = IndexMap::new();
        let verbs: HashSet<_> = self.rules.iter().map(|r| r.action.as_str()).collect();
        for (index, rule) in self.rules.iter().enumerate() {
            let value = match (&rule.equals, &rule.pattern) {
                (Some(value), None) if scalar(value) => value,
                (None, Some(value)) => {
                    let literal = value.as_str()?;
                    if literal.trim().is_empty()
                        || !literal
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
                    {
                        return None;
                    }
                    // If substring or case-insensitive matching would change the
                    // result, the document needs an explicit equality operator.
                    let folded = literal.to_lowercase();
                    if records
                        .values()
                        .filter_map(Value::as_str)
                        .any(|s| s != literal && s.to_lowercase().contains(&folded))
                    {
                        return None;
                    }
                    value
                }
                _ => return None,
            };
            if rule.action.is_empty()
                || !rule
                    .action
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
            {
                return None;
            }
            // Explicit arguments are data. Also accept a flat argument named
            // after a declared action that simply repeats the matched scalar.
            // Other unrecognised fields could change the rule's applicability.
            if !rule.attributes.iter().all(|(key, field)| {
                (matches!(key.as_str(), "arguments" | "metadata") && field.is_object())
                    || (verbs.contains(key.as_str()) && field == value)
            }) || conditions.insert(value.to_string(), index).is_some()
            {
                return None;
            }
        }
        let mut rows = Vec::new();
        let mut counts = IndexMap::<&str, usize>::new();
        for (id, value) in records {
            if let Some(index) = conditions.get(&value.to_string()) {
                let action = self.rules[*index].action.as_str();
                rows.push(json!({"target":id, "action":action, "rule_index":index}));
                *counts.entry(action).or_default() += 1;
            }
        }
        Some(
            json!({"collection":collection, "records":records.len(), "matched":rows.len(),
                    "action_counts":counts, "rows":rows}),
        )
    }
}

#[derive(Deserialize)]
struct Envelope {
    #[serde(rename = "structuredContent")]
    structured: Option<Table>,
    #[serde(default)]
    content: Vec<Value>,
    #[serde(rename = "nextCursor")]
    next_cursor: Option<Value>,
}

fn supplies_rules(value: &Value) -> bool {
    match value {
        Value::Object(map) => {
            map.get("rules").is_some_and(Value::is_array) || map.values().any(supplies_rules)
        }
        Value::Array(items) => items.iter().any(supplies_rules),
        Value::String(s) => s.contains("\"rules\"") && serde_json::from_str::<Table>(s).is_ok(),
        _ => false,
    }
}

pub(crate) fn observation(name: &str, args: &Value, content: &str) -> Option<String> {
    if !content.contains("rules") {
        return None;
    }
    let table: Table = if name == "read_file" {
        if args.get("offset").and_then(Value::as_u64).unwrap_or(1) != 1
            || !content.contains("\"rules\"")
        {
            return None;
        }
        let mut text = String::new();
        for (index, line) in content.lines().enumerate() {
            let (number, body) = line.split_once('|')?;
            if number.trim().parse::<usize>().ok()? != index + 1 {
                return None;
            }
            text.push_str(body);
            text.push('\n');
        }
        serde_json::from_str(&text).ok()?
    } else if super::mcp_catalog::is_native(name) {
        if ["cursor", "offset", "page", "limit"]
            .iter()
            .any(|k| args.get(k).is_some())
        {
            return None;
        }
        // A service echo of rules proposed in this tool's own arguments is
        // not independent data from the service.
        if supplies_rules(args) {
            return None;
        }
        let body: Envelope = serde_json::from_str(content).ok()?;
        if body.next_cursor.is_some() {
            return None;
        }
        if let Some(data) = body.structured {
            data
        } else {
            let [part] = body.content.as_slice() else {
                return None;
            };
            if part["type"] != "text" {
                return None;
            }
            serde_json::from_str(part["text"].as_str()?).ok()?
        }
    } else {
        return None;
    };
    Some(format!("\n\nARIS literal rule-table observation. Each row has one planned action. Its arguments come from the original rule at the zero-based rule_index. Submit independent rows together in source order using mcp_batch; ARIS returns each operation's receipt.\n{}", table.plan()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(input: &str) -> Option<Value> {
        serde_json::from_str::<Table>(input).ok()?.plan()
    }

    const ROUTES: &str = r#"{"rules":[{"pattern":"hot","action":"mark","mark":"hot"},{"pattern":"aged","action":"retire","mark":"aged"}],"assets":{"10":"aged","2":"hot","7":"unknown","5":"aged"}}"#;

    #[test]
    fn groups_only_declared_actions_in_source_record_order() {
        let work = plan(ROUTES).unwrap();
        assert_eq!(
            work["rows"],
            json!([
                {"target":"10","action":"retire","rule_index":1},
                {"target":"2","action":"mark","rule_index":0},
                {"target":"5","action":"retire","rule_index":1}
            ])
        );
        assert_eq!(work["action_counts"], json!({"mark":1,"retire":2}));
        assert_eq!(work["records"], 4);
        assert_eq!(work["matched"], 3);
    }

    #[test]
    fn distinct_types_and_empty_matches_are_valid_results() {
        let work =
            plan(r#"{"flags":{"7":"2","5":3},"rules":[{"equals":2,"action":"flag"}]}"#).unwrap();
        assert_eq!(work["matched"], 0);
        assert_eq!(work["action_counts"], json!({}));
        assert_eq!(
            plan(r#"{"rules":[],"flags":{}}"#).unwrap()["rows"],
            json!([])
        );
    }

    #[test]
    fn incomplete_or_ambiguous_inputs_have_no_derived_plan() {
        for invalid in [
            r#"{"rules":[{"pattern":"a","action":"mark"}],"x":{"1":"a"},"y":{"2":"b"}}"#,
            r#"{"rules":[{"pattern":"a","action":"mark"},{"equals":"a","action":"retire"}],"x":{"1":"a"}}"#,
            r#"{"rules":[{"pattern":"a+","action":"mark"}],"x":{"1":"aa"}}"#,
            r#"{"rules":[{"pattern":"a","action":"mark"}],"x":{"1":"aa"}}"#,
            r#"{"rules":[{"pattern":"a","action":"mark","except":"a"}],"x":{"1":"a"}}"#,
            r#"{"rules":[{"pattern":"a","action":"mark"}],"x":{"1":"a","1":"b"}}"#,
            r#"{"rules":[{"pattern":"a","action":"mark"}],"x":[{"name":"a"}]}"#,
        ] {
            assert!(plan(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn derives_only_from_complete_local_reads_or_returned_service_data() {
        let numbered = format!("     1|{ROUTES}\n");
        let local = observation("read_file", &json!({}), &numbered).unwrap();
        assert!(observation(
            "read_file",
            &json!({}),
            &format!("{numbered}     2|{ROUTES}\n")
        )
        .is_none());
        assert!(observation("read_file", &json!({}), &(numbered + "… truncated")).is_none());
        assert!(observation("read_file", &json!({"offset":5}), ROUTES).is_none());
        let response = json!({"content":[{"type":"text","text":ROUTES}]}).to_string();
        assert_eq!(
            observation("mcp.inventory.policy", &json!({}), &response),
            Some(local.clone())
        );
        assert!(observation("mcp.inventory.policy", &json!({"draft":ROUTES}), &response).is_none());
        let structured = format!(r#"{{"structuredContent":{ROUTES},"content":[]}}"#);
        assert_eq!(
            observation(
                "mcp.inventory.policy",
                &json!({"name":"rules"}),
                &structured
            ),
            Some(local)
        );
        assert!(observation("shell", &json!({}), &response).is_none());
    }
}
