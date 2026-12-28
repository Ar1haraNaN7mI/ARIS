//! Compare explicit scalar claims only. Matching is deliberately lexical:
//! other dimensions, units, headings and table cells stay in the key.
use indexmap::IndexMap;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

struct Reading<'a> {
    display: &'a str,
    number: String,
    unit: String,
}

// Exact decimal comparison also works beyond the precision of f64.
fn decimal(raw: &str, negative: bool) -> Option<String> {
    let (whole, fraction) = match raw.split_once('.') {
        Some((whole, fraction))
            if !fraction.is_empty() && fraction.bytes().all(|b| b.is_ascii_digit()) =>
        {
            (whole, fraction.trim_end_matches('0'))
        }
        Some(_) => return None,
        None => (raw, ""),
    };
    let mut groups = whole.split(',');
    let first = groups.next()?;
    if first.is_empty() || (whole.contains(',') && first.len() > 3) || groups.any(|g| g.len() != 3)
    {
        return None;
    }
    let digits = whole.replace(',', "");
    let integer = digits.trim_start_matches('0');
    let sign = if negative && (!integer.is_empty() || !fraction.is_empty()) {
        "-"
    } else {
        ""
    };
    Some(format!("{sign}{integer}.{fraction}"))
}

fn reading(text: &str) -> Option<(&str, Reading<'_>)> {
    let text = text
        .strip_suffix(['。', '.'])
        .unwrap_or(text)
        .trim_end_matches("**")
        .trim_end();
    let end = text.rfind(|ch: char| ch.is_ascii_digit())? + 1;
    let suffix = text[end..].trim();
    // A free-form suffix could be a date, model identifier, range, citation
    // or a second assertion. Only accept a unit we can preserve exactly.
    const UNITS: &[&str] = &[
        "",
        "%",
        "％",
        "‰",
        "个百分点",
        "人",
        "万人",
        "位",
        "个",
        "户",
        "家",
        "名",
        "笔",
        "单",
        "次",
        "万次",
        "件",
        "份",
        "条",
        "台",
        "项",
        "倍",
        "元",
        "万元",
        "亿元",
        "美元",
        "万美元",
        "万",
        "亿",
        "天",
        "小时",
        "分钟",
        "秒",
        "毫秒",
        "ms",
        "s",
        "USD",
        "CNY",
        "RMB",
        "kg",
        "GB",
        "MB",
        "tokens",
        "users",
        "orders",
    ];
    if !UNITS.contains(&suffix) {
        return None;
    }
    let mut prefix =
        text[..end].trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, ',' | '.'));
    let digits = &text[prefix.len()..end];
    let sign = prefix
        .chars()
        .next_back()
        .filter(|c| matches!(c, '+' | '-' | '−'));
    if let Some(c) = sign {
        prefix = &prefix[..prefix.len() - c.len_utf8()];
    }
    let currency = prefix
        .trim_end()
        .chars()
        .next_back()
        .filter(|c| matches!(c, '$' | '¥' | '￥' | '€' | '£'));
    if let Some(c) = currency {
        prefix = prefix.trim_end();
        prefix = &prefix[..prefix.len() - c.len_utf8()];
    }
    let number = decimal(digits, matches!(sign, Some('-' | '−')))?;
    let display = &text[prefix.len()..];
    let unit = format!(
        "{}{}",
        currency.map(|c| c.to_string()).unwrap_or_default(),
        suffix
    );
    Some((
        prefix.trim_end_matches("**").trim_end(),
        Reading {
            display,
            number,
            unit,
        },
    ))
}

fn metric(label: &str) -> bool {
    label.chars().any(char::is_alphabetic)
        && label
            .chars()
            .all(|c| c.is_alphanumeric() || " -_/()（）%％".contains(c))
        && !label.ends_with([
            '-', '/', '第', '约', '至', '到', '近', '超', '于', '%', '％',
        ])
        && ![
            "年度",
            "年份",
            "日期",
            "月份",
            "季度",
            "编号",
            "序号",
            "版本",
            "型号",
            "页码",
            "代码",
            "至少",
            "至多",
            "超过",
            "不足",
            "不满",
            "不少于",
            "不超过",
            "范围",
            "之间",
        ]
        .iter()
        .any(|&s| label.ends_with(s))
        && ![
            "年", "月", "日", "周", "时间", "图", "表", "year", "date", "id", "version", "page",
            "no",
        ]
        .iter()
        .any(|s| label.eq_ignore_ascii_case(s))
        && !crate::project_memory::sensitive(&format!("{label}:"))
}

fn claim(line: &str) -> Option<(&str, Reading<'_>)> {
    let line = ["- ", "* ", "+ "]
        .iter()
        .find_map(|&m| line.strip_prefix(m))
        .unwrap_or(line);
    let (prefix, value) = reading(line.trim_start_matches("**"))?;
    let name = prefix.strip_suffix([':', '：', '=', '为', '是']);
    if name.is_none()
        && ((value.unit.is_empty() && !prefix.ends_with(['数', '量']))
            || prefix.ends_with(|c: char| c.is_ascii_digit()))
    {
        return None;
    }
    let label = name
        .unwrap_or(prefix)
        .trim_end()
        .trim_end_matches("**")
        .trim_end();
    metric(label).then_some((label, value))
}

fn cells(line: &str) -> Vec<&str> {
    let line = line.strip_prefix('|').unwrap_or(line);
    line.strip_suffix('|')
        .unwrap_or(line)
        .split('|')
        .map(str::trim)
        .collect()
}

fn header<'a>(line: &'a str, next: &str) -> Option<Vec<&'a str>> {
    let labels = cells(line);
    let rules = cells(next);
    let mut names = HashSet::new();
    if labels.len() < 2
        || labels.len() != rules.len()
        || !rules.iter().all(|rule| {
            let dashes = rule.trim_matches(':');
            dashes.len() >= 3 && dashes.bytes().all(|b| b == b'-')
        })
        || labels
            .iter()
            .any(|label| label.is_empty() || !names.insert(*label))
    {
        return None;
    }
    Some(labels)
}

// The public label alone cannot identify a measurement. Retain the full
// lexical scope internally, including the table column and other cells.
#[derive(PartialEq, Eq, Hash)]
struct Metric<'a> {
    label: String,
    sections: Vec<&'a str>,
    caption: Option<&'a str>,
    table: Option<Vec<&'a str>>,
    context: Vec<&'a str>,
    unit: String,
}

#[derive(Serialize)]
struct Place<'a> {
    path: &'a str,
    line: usize,
    value: &'a str,
}

struct Group<'a> {
    first: String,
    differs: bool,
    places: Vec<Place<'a>>,
}

fn scan<'a>(documents: &[(&'a str, &'a str)]) -> IndexMap<Metric<'a>, Group<'a>> {
    let mut groups = IndexMap::new();
    for &(path, text) in documents {
        let mut lines = text.lines().enumerate().peekable();
        let mut sections = Vec::new();
        let mut caption = None;
        let mut fence: Option<&str> = None;
        let mut table = None;
        while let Some((index, raw)) = lines.next() {
            let line = raw.trim();
            if let Some(open) = fence {
                if line.starts_with(open) && line.bytes().all(|b| b == open.as_bytes()[0]) {
                    fence = None;
                }
                continue;
            }
            if !line.contains('|') {
                table = None;
            }
            if line.starts_with("```") || line.starts_with("~~~") {
                fence = Some(
                    &line[..line
                        .bytes()
                        .take_while(|b| *b == line.as_bytes()[0])
                        .count()],
                );
                continue;
            }
            if line.is_empty()
                || raw.starts_with("    ")
                || raw.starts_with('\t')
                || line.starts_with('>')
            {
                continue;
            }
            let level = line.bytes().take_while(|b| *b == b'#').count();
            if (1..=6).contains(&level) && line[level..].starts_with(char::is_whitespace) {
                sections.resize(level - 1, "");
                sections.push(line);
                caption = None;
                continue;
            }
            if let Some((_, next)) = lines.peek() {
                let bar = next.trim();
                if !bar.is_empty()
                    && (bar.bytes().all(|b| b == b'=') || bar.bytes().all(|b| b == b'-'))
                {
                    sections.resize(usize::from(bar.starts_with('-')), "");
                    sections.push(line);
                    caption = None;
                    lines.next();
                    continue;
                }
                if line.contains('|') {
                    if let Some(labels) = header(line, bar) {
                        table = Some(labels);
                        lines.next();
                        continue;
                    }
                }
            }
            if line.ends_with([':', '：']) && !line.contains('|') {
                caption = Some(line);
                continue;
            }
            if line.contains(['`', '[', '<', '\\']) || line.contains("://") || line.contains("www.")
            {
                continue;
            }
            let mut entries = Vec::new();
            if let Some(columns) = &table {
                let row = cells(line);
                if row.len() != columns.len() || row.contains(&"") || !metric(row[0]) {
                    continue;
                }
                for (i, &cell) in row.iter().enumerate().skip(1) {
                    let Some(("", value)) = reading(cell) else {
                        continue;
                    };
                    if !metric(columns[i]) {
                        continue;
                    }
                    let mut context = row.clone();
                    context[i] = "";
                    entries.push((format!("{} / {}", row[0], columns[i]), value, context));
                }
            } else if let Some((label, value)) = claim(line) {
                entries.push((label.to_owned(), value, Vec::new()));
            } else if !line.contains('|') {
                // A bare period or dimension on the preceding line can
                // distinguish two otherwise identical runs of measurements.
                caption = Some(line);
            }
            for (label, value, context) in entries {
                let key = Metric {
                    label,
                    sections: sections.clone(),
                    caption,
                    table: table.clone(),
                    context,
                    unit: value.unit,
                };
                let group = groups.entry(key).or_insert_with(|| Group {
                    first: value.number.clone(),
                    differs: false,
                    places: Vec::new(),
                });
                group.differs |= group.first != value.number;
                group.places.push(Place {
                    path,
                    line: index + 1,
                    value: value.display,
                });
            }
        }
    }
    groups
}

pub(super) fn inspect(documents: &[(&str, &str)]) -> Vec<Value> {
    scan(documents)
        .into_iter()
        .filter_map(|(metric, group)| {
            group
                .differs
                .then(|| json!({"label":metric.label,"occurrences":group.places}))
        })
        .collect()
}

/// Reproduce the original finding before comparing the corresponding group.
/// A missing finding in the new audit alone could just mean deleted evidence.
pub(in crate::workflow_reviewer) fn rechecks(
    before: &[(&str, &str)],
    after: &[(&str, &str)],
) -> HashMap<Value, Option<(bool, String)>> {
    let mut checks = HashMap::new();
    for docs in [before, after] {
        let mut paths = HashSet::new();
        if docs
            .iter()
            .any(|&(path, _)| path.trim().is_empty() || !paths.insert(path))
        {
            return checks;
        }
    }
    // A batch may include many metrics from the same pair of documents.
    // Parse each version once, matching evidence by the complete old group.
    let revised = scan(after);
    for (metric, original) in scan(before).into_iter().filter(|(_, group)| group.differs) {
        let key = json!({"label":metric.label,"occurrences":original.places});
        checks
            .entry(key)
            .and_modify(|value| *value = None)
            .or_insert_with(|| compare(&original, revised.get(&metric)?));
    }
    checks
}

#[cfg(test)]
fn recheck(
    before: &[(&str, &str)],
    after: &[(&str, &str)],
    finding: &Value,
) -> Option<(bool, String)> {
    rechecks(before, after).remove(finding).flatten()
}

fn compare(original: &Group<'_>, current: &Group<'_>) -> Option<(bool, String)> {
    // Lines may move within a file. Require a distinct matching occurrence
    // per original reference, never substitute an extra copy in another file.
    let mut counts = HashMap::<_, usize>::new();
    for place in &current.places {
        *counts.entry(place.path).or_default() += 1;
    }
    for place in &original.places {
        let remaining = counts.get_mut(place.path)?;
        *remaining = remaining.checked_sub(1)?;
    }
    let n = current.places.len();
    if current.differs {
        Some((false, format!("修订稿中 {n} 处同口径数值仍不一致。")))
    } else {
        let value = current.places.first()?.value;
        Some((
            true,
            format!(
                "原稿 {} 处引用均可定位，修订稿中 {n} 处同口径数值均为 {value}。",
                original.places.len()
            ),
        ))
    }
}

#[cfg(test)]
mod tests;
