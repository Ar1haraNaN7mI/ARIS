//! Align every variant to the same base. Never fold pairwise: doing so
//! can change the outcome when another proposal is selected first.
use super::super::MergePart;
use super::{append, edits, lines, Edit, Line};
use std::collections::BTreeMap;

struct Change<'a> {
    owner: Option<&'a str>,
    edit: Edit<'a>,
}

fn section(base: &[Line<'_>], start: usize, end: usize, changes: &[&Edit<'_>]) -> Option<String> {
    let mut cursor = start;
    let mut text = String::new();
    for edit in changes {
        append(&mut text, &base[cursor..edit.start])?;
        append(&mut text, edit.replacement)?;
        cursor = edit.end;
    }
    append(&mut text, &base[cursor..end])?;
    Some(text)
}

fn group(base: &[Line<'_>], start: usize, end: usize, changes: &[Change<'_>]) -> Option<MergePart> {
    let mut per_side = BTreeMap::<_, Vec<_>>::new();
    for change in changes {
        per_side.entry(change.owner).or_default().push(&change.edit);
    }
    let official = per_side.remove(&None);
    let current = section(base, start, end, official.as_deref().unwrap_or_default())?;
    let mut options = BTreeMap::<String, Vec<String>>::new();
    for (owner, edits) in per_side {
        let text = section(base, start, end, &edits)?;
        options.entry(text).or_default().push(owner?.to_owned());
    }
    Some(MergePart::resolve(current, options, official.is_some()))
}

fn literal(parts: &mut Vec<MergePart>, text: &str) -> Option<()> {
    if text.is_empty() {
        return Some(());
    }
    if let Some(last) = parts.last_mut().filter(|p| p.choices.is_empty()) {
        if !last.text.ends_with('\n') {
            return None;
        }
        last.text.push_str(text);
    } else {
        parts.push(MergePart {
            text: text.into(),
            choices: vec![],
        });
    }
    Some(())
}

pub(in crate::project_memory::history::proposals) fn compose<'a>(
    base: &'a str,
    current: &'a str,
    drafts: impl Iterator<Item = (&'a str, &'a str)>,
) -> Option<Vec<MergePart>> {
    let inputs = std::iter::once((None, current))
        .chain(drafts.map(|(id, s)| (Some(id), s)))
        .filter(|(_, value)| *value != base)
        .collect::<Vec<_>>();
    // Match the two-way merge's memory guard. A whole-field fallback keeps
    // the original text rather than cutting lines out of a large document.
    let max = 32 * 1024 * 1024 / std::mem::size_of::<Line<'_>>();
    if std::iter::once(base)
        .chain(inputs.iter().map(|(_, s)| *s))
        .flat_map(|s| s.split_inclusive('\n'))
        .nth(max)
        .is_some()
    {
        return None;
    }
    let base = lines(base);
    let sides = inputs
        .iter()
        .map(|&(owner, s)| (owner, lines(s)))
        .collect::<Vec<_>>();
    let mut changes = vec![];
    for (owner, side) in &sides {
        let mut next = Vec::new();
        edits(&base, side, &mut next)?;
        changes.extend(next.into_iter().map(|edit| Change {
            owner: *owner,
            edit,
        }));
    }
    changes.sort_by_key(|item| (item.edit.start, item.edit.end));
    let mut rest = changes.as_slice();
    let mut cursor = 0;
    let mut parts = Vec::new();
    while let Some(first) = rest.first() {
        let start = first.edit.start;
        let mut end = first.edit.end;
        let mut count = 1;
        // Same-gap insertions belong together. A gap strictly inside a
        // replacement is ambiguous; gaps at either boundary are independent.
        for other in &rest[1..] {
            let edit = &other.edit;
            if edit.start >= end && !(start == end && edit.start == start && edit.end == end) {
                break;
            }
            end = end.max(edit.end);
            count += 1;
        }
        literal(&mut parts, &section(&base, cursor, start, &[])?)?;
        let part = group(&base, start, end, &rest[..count])?;
        if part.choices.is_empty() {
            literal(&mut parts, &part.text)?;
        } else {
            parts.push(part);
        }
        rest = &rest[count..];
        cursor = end;
    }
    literal(&mut parts, &section(&base, cursor, base.len(), &[])?)?;
    // Each fragment must be independently selectable, even a deletion.
    // A removed last newline must not concatenate two unrelated paragraphs.
    let mut has_tail = false;
    for part in parts.iter().rev() {
        for text in std::iter::once(&part.text).chain(part.choices.iter().map(|c| &c.text)) {
            if has_tail && !text.is_empty() && !text.ends_with('\n') {
                return None;
            }
        }
        has_tail |= !part.text.is_empty() || part.choices.iter().any(|c| !c.text.is_empty());
    }
    if parts.is_empty()
        || (parts.iter().all(|p| p.choices.is_empty())
            && parts.iter().all(|p| p.text.trim().is_empty()))
    {
        return None;
    }
    Some(parts)
}
