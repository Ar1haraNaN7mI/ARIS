//! Diff only the same locked batch that the operator will see. A comparison
//! selector can never load another revision or supply text, flags or versions.
use aris_core::project_memory::{ReferenceKey, Segment};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

fn pointer(value: &Value) -> Option<ReferenceKey> {
    value.as_object()?;
    ReferenceKey::deserialize(value).ok()
}

pub(super) fn resolve(keys: &[ReferenceKey], rows: &[Value], pairs: &[Value]) -> Vec<Value> {
    if pairs.is_empty() || rows.len() < 2 {
        return Vec::new();
    }
    let requested: HashSet<_> = keys.iter().collect();
    let records: HashMap<_, _> = rows
        .iter()
        .filter_map(|row| {
            let key = pointer(row)?;
            if !requested.contains(&key) || row["deleted"] == true || row["unavailable"] == true {
                return None;
            }
            let version = row["version"].as_u64().filter(|v| *v > 0)?;
            Some((key, (version, row["content"].as_str()?)))
        })
        .collect();

    // Allow a full chain A → B → C. Accept the first valid link in each
    // direction, so repeated or cross-product requests cannot amplify bodies.
    let mut outgoing = HashSet::new();
    let mut incoming = HashSet::new();
    pairs
        .iter()
        .filter_map(|pair| {
            let (previous, (old_version, old)) =
                records.get_key_value(&pointer(&pair["previous"])?)?;
            let (current, (new_version, new)) =
                records.get_key_value(&pointer(&pair["current"])?)?;
            if previous.id != current.id
                || new_version <= old_version
                || outgoing.contains(previous)
                || incoming.contains(current)
            {
                return None;
            }
            outgoing.insert(previous);
            incoming.insert(current);
            let segments = Segment::compare(new, old);
            Some(json!({"previous":previous, "current":current, "segments":segments}))
        })
        .collect()
}
