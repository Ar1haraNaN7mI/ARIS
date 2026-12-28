//! Align complete rows first, then clauses and words inside paired rows.
//! A separator belongs to one side of a cut, never to two independent edits.
use super::Segment;
use std::collections::HashMap;

#[cfg(test)]
#[path = "diff/tests.rs"]
mod tests;

// Bound temporary indexes and the number of small allocations, never the
// document. On overflow the enclosing block remains recoverable as a whole.
const MAX_UNITS: usize = 64 * 1024;
const MAX_MATCHES: usize = 256 * 1024;
const MAX_SEGMENTS: usize = 32 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Lines,
    Clauses,
    Words,
}

fn clause(c: char) -> bool {
    matches!(
        c,
        '，' | '。' | '！' | '？' | '；' | '、' | ';' | '!' | '?' | '|'
    )
}

fn continuation(c: char) -> bool {
    matches!(c, '\u{200d}' | '\u{0300}'..='\u{036f}' | '\u{20d0}'..='\u{20ff}' |
        '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}' | '\u{e0020}'..='\u{e007f}')
}

fn units(text: &str, level: Level) -> Option<Vec<&str>> {
    if level == Level::Lines {
        let rows: Vec<_> = text.split_inclusive('\n').take(MAX_UNITS + 1).collect();
        return (rows.len() <= MAX_UNITS).then_some(rows);
    }
    let mut parts = Vec::new();
    let mut start = 0;
    let mut cut = false;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let boundary = match level {
            Level::Clauses => {
                clause(c)
                    || c == ',' && !chars.peek().is_some_and(|(_, next)| next.is_ascii_digit())
                    || c == '.' && chars.peek().is_some_and(|(_, next)| next.is_whitespace())
            }
            Level::Words => c.is_whitespace(),
            Level::Lines => unreachable!(),
        };
        if boundary {
            cut = true;
        } else if cut && !c.is_whitespace() {
            // Never separate punctuation from its variation selector or joiner.
            if !continuation(c) {
                if parts.len() >= MAX_UNITS {
                    return None;
                }
                parts.push(&text[start..i]);
                start = i;
            }
            cut = false;
        }
    }
    if start < text.len() {
        parts.push(&text[start..]);
    }
    Some(parts)
}

fn rank(tails: &mut Vec<usize>, position: usize) -> usize {
    let index = tails.partition_point(|&last| last < position);
    if index == tails.len() {
        tails.push(position);
    } else {
        tails[index] = position;
    }
    index
}

// Sparse LCS, as in the proposal merger. Visit occurrences in document
// order, never in hash-table order. Two optimal placements would make a
// selection ambiguous, so keep the affected gap together in that case.
fn anchors(a: &[&str], b: &[&str]) -> Option<Vec<(usize, usize)>> {
    let mut positions = HashMap::<&str, Vec<usize>>::new();
    for (j, &unit) in b.iter().enumerate() {
        positions.entry(unit).or_default().push(j);
    }
    let mut tails = Vec::new();
    let mut pairs = Vec::new();
    for (i, &unit) in a.iter().enumerate() {
        if let Some(matches) = positions.get(unit) {
            if matches.len() > MAX_MATCHES - pairs.len() {
                return None;
            }
            for &j in matches.iter().rev() {
                pairs.push((i, j, rank(&mut tails, j)));
            }
        }
    }
    let count = tails.len();
    tails.clear();
    let mut result = Vec::with_capacity(count);
    for (i, j, before) in pairs.into_iter().rev() {
        let after = rank(&mut tails, b.len() - 1 - j);
        if before + after + 1 == count {
            if result.len() == count {
                return None;
            }
            result.push((i, j));
        }
    }
    result.reverse();
    Some(result)
}

fn ending(line: &str) -> (&str, &str) {
    let body = line
        .strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line);
    (body, &line[body.len()..])
}

fn label(word: &str) -> Option<&str> {
    word.split_once(['=', ':', '：'])
        .map(|(key, _)| key.trim())
        .filter(|key| !key.is_empty())
}

fn separated(text: &str, level: Level) -> (&str, &str) {
    let body = match level {
        Level::Lines => return ending(text),
        Level::Clauses => text
            .trim_end_matches(|c: char| c.is_whitespace() || clause(c) || matches!(c, '.' | ',')),
        Level::Words => text.trim_end_matches(char::is_whitespace),
    };
    (body, &text[body.len()..])
}

// All entries of the smaller document must map to a unique, ordered field
// in the larger one. A repeated name cannot justify guessing which is new.
fn field_positions(long: &[&str], short: &[&str], level: Level) -> Option<Vec<usize>> {
    if let [last] = short {
        if label(last).is_none() && separated(long[0], level).0 == *last {
            return Some(vec![0]);
        }
    }
    let mut names = HashMap::new();
    for (i, item) in long.iter().enumerate() {
        if let Some(key) = label(item) {
            if names.insert(key, i).is_some() {
                return None;
            }
        }
    }
    let mut positions = Vec::with_capacity(short.len());
    for item in short {
        let i = names.remove(label(item)?)?;
        if positions.last().is_some_and(|&last| i <= last) {
            return None;
        }
        positions.push(i);
    }
    Some(positions)
}

#[derive(Default)]
struct Output {
    entries: Vec<Segment>,
    changes: usize,
}

impl Output {
    fn push(&mut self, current: &str, previous: &str) -> Option<()> {
        if current == previous {
            if current.is_empty() {
                return Some(());
            }
            if let Some(last) = self.entries.last_mut().filter(|s| s.part.is_none()) {
                last.current.push_str(current);
                return Some(());
            }
        }
        if self.entries.len() == MAX_SEGMENTS {
            return None;
        }
        let part = (current != previous).then(|| {
            self.changes += 1;
            self.changes
        });
        self.entries.push(Segment {
            current: current.into(),
            previous: part.map(|_| previous.into()),
            part,
        });
        Some(())
    }

    fn compare(&mut self, current: &str, previous: &str, level: Level) -> Option<()> {
        if current == previous
            || (level != Level::Lines && (current.is_empty() || previous.is_empty()))
        {
            return self.push(current, previous);
        }
        let (Some(a), Some(b)) = (units(current, level), units(previous, level)) else {
            return self.push(current, previous);
        };
        if let ([left], [right]) = (&a[..], &b[..]) {
            return self.pair(left, right, level);
        }
        let head = a.iter().zip(&b).take_while(|(l, r)| l == r).count();
        let tail = a[head..]
            .iter()
            .rev()
            .zip(b[head..].iter().rev())
            .take_while(|(l, r)| l == r)
            .count();
        let prefix = a[..head].iter().map(|s| s.len()).sum::<usize>();
        let suffix = a[a.len() - tail..].iter().map(|s| s.len()).sum::<usize>();
        let (a, b) = (&a[head..a.len() - tail], &b[head..b.len() - tail]);
        self.push(&current[..prefix], &current[..prefix])?;
        if let Some(pairs) = anchors(a, b) {
            let (mut i, mut j) = (0, 0);
            for (x, y) in pairs.into_iter().chain([(a.len(), b.len())]) {
                self.gap(&a[i..x], &b[j..y], level)?;
                if x < a.len() {
                    self.push(a[x], a[x])?;
                }
                (i, j) = (x + 1, y + 1);
            }
        } else {
            self.push(
                &current[prefix..current.len() - suffix],
                &previous[prefix..previous.len() - suffix],
            )?;
        }
        let suffix = &current[current.len() - suffix..];
        self.push(suffix, suffix)
    }

    fn pair(&mut self, now: &str, old: &str, level: Level) -> Option<()> {
        match level {
            Level::Lines => {
                let (left, current_end) = ending(now);
                let (right, previous_end) = ending(old);
                self.compare(left, right, Level::Clauses)?;
                self.push(current_end, previous_end)
            }
            Level::Clauses => self.compare(now, old, Level::Words),
            Level::Words => self.push(now, old),
        }
    }

    fn gap(&mut self, a: &[&str], b: &[&str], level: Level) -> Option<()> {
        // Consecutive prose words typically form a single replacement. Keep
        // them together unless they are separate named fields.
        if a.len() == b.len()
            && (a.len() <= 1
                || level != Level::Words
                || a.iter()
                    .zip(b)
                    .all(|(x, y)| label(x).is_some() && label(x) == label(y)))
        {
            for (&x, &y) in a.iter().zip(b) {
                self.pair(x, y, level)?;
            }
            return Some(());
        }
        if level != Level::Words && (a.is_empty() || b.is_empty()) {
            for unit in a {
                self.push(unit, "")?;
            }
            for unit in b {
                self.push("", unit)?;
            }
            return Some(());
        }
        if !a.is_empty() && !b.is_empty() && a.len() != b.len() {
            let (long, short) = if a.len() > b.len() { (a, b) } else { (b, a) };
            if let Some(positions) = field_positions(long, short, level) {
                return self.fields(long, short, &positions, level, a.len() > b.len());
            }
        }
        self.push(&a.concat(), &b.concat())
    }

    fn fields(
        &mut self,
        long: &[&str],
        short: &[&str],
        positions: &[usize],
        level: Level,
        added: bool,
    ) -> Option<()> {
        let mut start = 0;
        let mut leading = "";
        for (i, &at) in positions.iter().enumerate() {
            for row in &long[start..at] {
                if added {
                    self.push(row, "")?
                } else {
                    self.push("", row)?
                }
            }
            let mut left = long[at];
            let right = short[i];
            start = at + 1;
            // A separator added after an unterminated field belongs to
            // the next field. Reverting the value alone must not join rows.
            if i + 1 == short.len() && start < long.len() && separated(right, level).1.is_empty() {
                (left, leading) = separated(left, level);
            }
            let (now, old) = if added { (left, right) } else { (right, left) };
            self.pair(now, old, level)?;
        }
        for (i, &extra) in long[start..].iter().enumerate() {
            let (body, next) = if leading.is_empty() || start + i + 1 == long.len() {
                (extra, "")
            } else {
                separated(extra, level)
            };
            let row = [leading, body].concat();
            if added {
                self.push(&row, "")?;
            } else {
                self.push("", &row)?;
            }
            leading = next;
        }
        Some(())
    }
}

pub(super) fn segments(current: &str, previous: &str) -> Vec<Segment> {
    let mut out = Output::default();
    if out.compare(current, previous, Level::Lines).is_none() {
        out = Output::default();
        out.push(current, previous).unwrap();
    }
    out.entries
}
