//! A preview only. If the edits cannot be placed unambiguously the caller
//! keeps all three original documents for manual resolution.
use std::collections::HashMap;
pub(super) mod joint;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Line<'a> {
    text: &'a str,
    ending: &'a str,
}

fn lines(text: &str) -> Vec<Line<'_>> {
    text.split_inclusive('\n')
        .map(|raw| {
            let text = raw
                .strip_suffix("\r\n")
                .or_else(|| raw.strip_suffix('\n'))
                .unwrap_or(raw);
            Line {
                text,
                ending: &raw[text.len()..],
            }
        })
        .collect()
}

fn pick<'a>(old: &str, left: &'a str, right: &'a str) -> Option<&'a str> {
    if left == right || right == old {
        Some(left)
    } else if left == old {
        Some(right)
    } else {
        None
    }
}

// Sparse LCS: visit matching positions in reverse order within one base
// line, so a strictly increasing subsequence cannot reuse either line.
fn rank(tails: &mut Vec<usize>, position: usize) -> usize {
    let index = tails.partition_point(|&last| last < position);
    if index == tails.len() {
        tails.push(position);
    } else {
        tails[index] = position;
    }
    index
}

fn anchors(base: &[Line<'_>], side: &[Line<'_>]) -> Option<Vec<(usize, usize)>> {
    if base.iter().map(|l| l.text).eq(side.iter().map(|l| l.text)) {
        return Some((0..base.len()).map(|i| (i, i)).collect());
    }
    let mut positions = HashMap::<&str, Vec<usize>>::new();
    for (j, line) in side.iter().enumerate() {
        positions.entry(line.text).or_default().push(j);
    }
    // Repeated paragraphs can make the graph of equal line pairs quadratic.
    // Budget the scratch graph, never truncate any of the input strings.
    type Candidate = (usize, usize, usize);
    const SCRATCH: usize = 16 * 1024 * 1024;
    let count = base.iter().try_fold(0usize, |n, line| {
        n.checked_add(positions.get(line.text).map_or(0, Vec::len))
    })?;
    if count > SCRATCH / std::mem::size_of::<Candidate>() {
        return None;
    }
    let mut candidates = Vec::<Candidate>::new();
    candidates.try_reserve_exact(count).ok()?;
    let mut tails = Vec::new();
    for (i, line) in base.iter().enumerate() {
        if let Some(matches) = positions.get(line.text) {
            for &j in matches.iter().rev() {
                candidates.push((i, j, rank(&mut tails, j)));
            }
        }
    }
    let length = tails.len();
    tails.clear();
    let mut result = Vec::with_capacity(length);
    // A match belongs to an optimal alignment iff its best prefix and
    // suffix span the whole LCS. More such matches than slots means that
    // choosing a repeated line would silently choose one of several edits.
    for (i, j, before) in candidates.into_iter().rev() {
        let after = rank(&mut tails, side.len() - 1 - j);
        if before + 1 + after == length {
            if result.len() == length {
                return None;
            }
            result.push((i, j));
        }
    }
    result.reverse();
    Some(result)
}

struct Edit<'a> {
    start: usize,
    end: usize,
    replacement: &'a [Line<'a>],
}

fn edits<'a>(base: &[Line<'_>], side: &'a [Line<'a>], out: &mut Vec<Edit<'a>>) -> Option<()> {
    let (mut i, mut j) = (0, 0);
    for (a, b) in anchors(base, side)?
        .into_iter()
        .chain([(base.len(), side.len())])
    {
        // Split one-for-one replacements so adjacent shared edits apply
        // once. Keep deletions whole to detect an insert inside them.
        if a - i == b - j {
            for (k, n) in (i..a).zip(j..b) {
                out.push(Edit {
                    start: k,
                    end: k + 1,
                    replacement: &side[n..=n],
                });
            }
        } else {
            out.push(Edit {
                start: i,
                end: a,
                replacement: &side[j..b],
            });
        }
        if a < base.len() && base[a].ending != side[b].ending {
            out.push(Edit {
                start: a,
                end: a + 1,
                replacement: &side[b..=b],
            });
        }
        (i, j) = (a + 1, b + 1);
    }
    Some(())
}

fn append(output: &mut String, lines: &[Line<'_>]) -> Option<()> {
    for line in lines {
        // An edit removed the separator another edit needs. Do not splice
        // unrelated paragraphs together or invent an end-of-line style.
        if !output.is_empty() && !output.ends_with('\n') {
            return None;
        }
        output
            .try_reserve(line.text.len() + line.ending.len())
            .ok()?;
        output.push_str(line.text);
        output.push_str(line.ending);
    }
    Some(())
}

pub(super) fn combine(base: &str, current: &str, proposed: &str) -> Option<String> {
    if let Some(text) = pick(base, current, proposed) {
        return Some(text.to_owned());
    }
    // Bound line indexes before allocating them. With many empty rows
    // their metadata can consume far more space than the documents.
    const INDEX_BYTES: usize = 32 * 1024 * 1024;
    if [base, current, proposed]
        .into_iter()
        .flat_map(|s| s.split_inclusive('\n'))
        .nth(INDEX_BYTES / std::mem::size_of::<Line<'_>>())
        .is_some()
    {
        return None;
    }
    let (base, current, proposed) = (lines(base), lines(current), lines(proposed));
    let mut changes = Vec::new();
    edits(&base, &current, &mut changes)?;
    edits(&base, &proposed, &mut changes)?;
    // A gap insertion sorts before the change to the following line.
    changes.sort_unstable_by_key(|e| (e.start, e.end));
    let mut changes = changes.into_iter().peekable();
    let mut cursor = 0;
    let mut output = String::new();
    while let Some(edit) = changes.next() {
        if edit.start < cursor {
            return None;
        }
        append(&mut output, &base[cursor..edit.start])?;
        cursor = edit.end;
        if let Some(other) = changes.next_if(|e| (e.start, e.end) == (edit.start, edit.end)) {
            if edit.replacement != other.replacement {
                let ([old], [left], [right]) = (
                    &base[edit.start..edit.end],
                    edit.replacement,
                    other.replacement,
                ) else {
                    return None;
                };
                let merged = Line {
                    text: pick(old.text, left.text, right.text)?,
                    ending: pick(old.ending, left.ending, right.ending)?,
                };
                append(&mut output, &[merged])?;
                continue;
            }
        }
        append(&mut output, edit.replacement)?;
    }
    append(&mut output, &base[cursor..])?;
    Some(output)
}

#[cfg(test)]
#[path = "merge/tests.rs"]
mod tests;
