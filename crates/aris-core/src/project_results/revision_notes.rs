//! The manual comparison and the automatic delivery audit must use the same
//! evidence standards. The caller verifies the archived pair before indexing.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

const HEADING: &str = "## 修订说明 · ";
const INVALID_NOTES: &str = "修订对照缺少稿件或清单。";

fn is_heading(line: &str) -> bool {
    line.trim_end().strip_prefix(HEADING).is_some_and(|tag| {
        tag.len() == 12
            && tag
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    })
}

// A quotation can also appear in the explanation itself. Separate the
// appendix before doing any matching. Preserve the full text on the wire.
fn split<'a>(text: &'a str, expected: Option<&str>) -> (&'a str, Option<&'a str>, Option<usize>) {
    let mut candidates = text
        .split('\n')
        .enumerate()
        .filter(|(_, line)| is_heading(line));
    let Some((index, line)) = candidates.next() else {
        return (text, None, None);
    };
    // A leftover checklist must never serve as evidence for another batch.
    if expected.is_some_and(|wanted| wanted != line.trim_end() || candidates.next().is_some()) {
        return (text, None, None);
    }
    let offset = if index == 0 {
        0
    } else {
        text.match_indices('\n').nth(index - 1).unwrap().0 + 1
    };
    let tail = &text[offset..];
    let body = text[..offset].trim_end_matches(['\n', '\r']);
    (
        body,
        Some(tail.split_once('\n').map_or("", |p| p.1)),
        Some(index + 1),
    )
}

type Files<'a> = HashMap<&'a str, &'a str>;
fn documents<'a>(body: &'a str, doc: &'a Value) -> Result<Files<'a>> {
    let mut out = HashMap::new();
    out.insert("", body);
    for file in doc["files"].as_array().context(INVALID_NOTES)? {
        let path = file["path"].as_str().context(INVALID_NOTES)?;
        ensure!(
            !path.is_empty()
                && out
                    .insert(path, file["text"].as_str().context(INVALID_NOTES)?)
                    .is_none(),
            INVALID_NOTES
        );
    }
    Ok(out)
}

// Count overlapping matches as well. "aaa" contains two positions for "aa".
fn locate(body: &str, quote: &str) -> std::result::Result<usize, &'static str> {
    let start = body.find(quote).ok_or("missing")?;
    let next = start + quote.chars().next().ok_or("missing")?.len_utf8();
    if body[next..].contains(quote) {
        return Err("multiple");
    }
    let prefix = &body.as_bytes()[..start];
    Ok(1 + prefix
        .iter()
        .enumerate()
        .filter(|(i, c)| **c == b'\n' || (**c == b'\r' && prefix.get(i + 1) != Some(&b'\n')))
        .count())
}

fn entry(number: usize, statement: &str, before: &Files, after: &Files) -> Value {
    let mut row = json!({"number":number,"statement":statement,"state":"unknown"});
    let Some((status, rest)) = statement.split_once(" · ") else {
        return row;
    };
    if status == "待确认" {
        if !rest.trim().is_empty() {
            row["state"] = json!("pending");
        }
        return row;
    }
    if !matches!(status, "已修改" | "已删除" | "已符合") {
        return row;
    }
    let Some((target, tail)) = rest.split_once(" · 「") else {
        return row;
    };
    let Some((quote, reason)) = tail.split_once("」 · ") else {
        return row;
    };
    if quote.trim().is_empty() || reason.trim().is_empty() || quote.contains(['\r', '\n']) {
        return row;
    }
    let key = if target == "正文" {
        ""
    } else {
        let path = target
            .strip_prefix('`')
            .and_then(|s| s.strip_suffix('`'))
            .unwrap_or(target);
        if path.trim().is_empty() {
            return row;
        }
        row["path"] = json!(path);
        path
    };
    row["quote"] = json!(quote);
    row["status"] = json!(status);
    let (primary, other, side) = if status == "已删除" {
        (before, after, "before")
    } else {
        (after, before, "after")
    };
    let Some(text) = primary.get(key) else {
        row["state"] = json!("path");
        return row;
    };
    let line = match locate(text, quote) {
        Ok(n) => n,
        Err(reason) => {
            row["state"] = json!(reason);
            return row;
        }
    };
    let also = other
        .get(key)
        .is_some_and(|original| original.contains(quote));
    let state = match (status, also) {
        ("已符合", true) => "retained",
        ("已符合", false) => "missing",
        (_, true) => "unchanged",
        (_, false) => "located",
    };
    row["state"] = json!(state);
    if matches!(state, "located" | "retained") {
        row["line"] = json!(line);
        row["side"] = json!(side);
    }
    row
}

fn statements(body: &str, count: usize) -> Vec<Option<&str>> {
    let mut rows = vec![None; count];
    let mut seen = vec![false; count];
    for line in body.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let Some((num, statement)) = line.split_once(". ") else {
            continue;
        };
        let Some(i) = num
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|&n| n < count)
        else {
            continue;
        };
        rows[i] = (!seen[i] && num == (i + 1).to_string()).then_some(statement);
        seen[i] = true;
    }
    rows
}

pub(crate) fn revision_body(original: &str) -> (&str, Option<usize>) {
    let (old, previous, old_header) = split(original, None);
    // Old checklists may have different lengths. Avoid removing a heading in
    // ordinary prose unless the rest is a recognizable, numbered appendix.
    let mut numbered = false;
    for line in previous
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
    {
        if numbered && is_heading(line) {
            numbered = false;
            continue;
        }
        if !line.trim().split_once(". ").is_some_and(|(num, value)| {
            num.parse::<usize>().is_ok()
                && ["已删除 · ", "已修改 · ", "已符合 · ", "待确认 · "]
                    .iter()
                    .any(|p| value.starts_with(p))
        }) {
            return (original, None);
        }
        numbered |= line.trim_start().starts_with("1. ");
    }
    if !numbered {
        return (original, None);
    }
    (old, old_header)
}

pub fn revision_index(pair: &Value) -> Result<Value> {
    let plan = &pair["plan"];
    let count = plan["items"].as_array().context(INVALID_NOTES)?.len();
    let before = &pair["before"];
    let after = &pair["after"];
    let original = before["text"].as_str().context(INVALID_NOTES)?;
    let revised = after["text"].as_str().context(INVALID_NOTES)?;
    let (old, old_header) = revision_body(original);
    let (new, notes, header) = match plan["review_heading"].as_str() {
        Some(heading) => split(revised, Some(heading)),
        None => (revised, None, None),
    };
    let (a, b) = (documents(old, before)?, documents(new, after)?);
    let entries: Vec<_> = statements(notes.unwrap_or_default(), count)
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            s.map_or_else(
                || json!({"number":i+1,"state":"unknown"}),
                |statement| entry(i + 1, statement, &a, &b),
            )
        })
        .collect();
    Ok(json!({"before_header":old_header,"after_header":header,"entries":entries}))
}
