//! Offline signals only. Keep source, revision and merge policy in the reviewer.
use super::Entry;
use chrono::NaiveDate;
use std::collections::HashMap;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Signal {
    Equivalent(usize, usize),
    Conflict(usize, usize, String),
    Expired(usize, String),
}

pub(super) fn inspect(entries: &[Entry], today: NaiveDate) -> Vec<Signal> {
    let mut signals = Vec::new();
    let mut seen = HashMap::new();
    let mut fields = HashMap::new();
    for (i, entry) in entries.iter().enumerate() {
        if let Some(end) = expiry(entry).filter(|end| *end < today) {
            signals.push(Signal::Expired(i, format!("记录中的截止日期 {end} 已过。")));
        }
        // Preserve case, symbols and whitespace in the value, especially for
        // paths, identifiers and multiline code. Never group by value alone.
        let title = label(&entry.title);
        let fact = assignment(&title, &entry.content);
        let scalar = fact.is_some();
        let key = fact.unwrap_or((title, entry.content.as_str()));
        if let Some(&previous) = seen.get(&key) {
            signals.push(Signal::Equivalent(previous, i));
            continue;
        }
        if scalar {
            let previous = *fields.entry(key.0.clone()).or_insert(i);
            if previous != i {
                signals.push(Signal::Conflict(
                    previous,
                    i,
                    "同一字段记录了不同的值，请核对适用范围。".into(),
                ));
            }
        }
        seen.insert(key, i);
    }
    signals
}

fn label(text: &str) -> String {
    if text.contains(['/', '\\', '`', '$']) {
        return text.to_owned();
    }
    text.trim()
        .trim_end_matches([':', '：'])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// Compare only simple scalar facts. A sentence, a URL, a date-qualified
// exception or an expression needs the model's judgement.
fn assignment<'a>(title: &str, text: &'a str) -> Option<(String, &'a str)> {
    let text = text.trim().trim_end_matches('。');
    let (field, value) = if let Some((key, value)) = text.split_once(['=', ':', '：']) {
        let key = label(key);
        // A title can be part of the scope ("生产环境" vs "测试环境").
        // Discard only redundant headings and neutral labels.
        if !key.contains(title)
            && !matches!(
                title,
                "项目约定" | "项目设置" | "项目记忆" | "约定" | "设置"
            )
        {
            return None;
        }
        (key, value.trim())
    } else {
        (title.to_owned(), text)
    };
    if field.is_empty()
        || !field
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '-'))
        || value.is_empty()
        || !value
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '#' | '.' | '%'))
    {
        return None;
    }
    Some((field, value))
}

// A single, unambiguous deadline. A historical date, a new extension or a
// range with multiple dates is left for semantic review.
fn expiry(entry: &Entry) -> Option<NaiveDate> {
    if !entry
        .title
        .bytes()
        .chain(entry.content.bytes())
        .any(|b| b.is_ascii_digit())
    {
        return None;
    }
    let text = format!("{}：{}", entry.title, entry.content).to_ascii_lowercase();
    if [
        "延期",
        "延长",
        "延至",
        "续期",
        "续约",
        "作废",
        "原定",
        "原有效期",
        "示例",
        "未定",
        "如果",
        "假如",
        "不再",
        "取消",
        "待定",
        "长期有效",
        "永久",
        "?",
        "？",
        "extend",
        "renew",
        "previous",
        "original",
        "example",
        "cancel",
        "not ",
        "never ",
    ]
    .iter()
    .any(|word| text.contains(word))
    {
        return None;
    }
    let mut dates = text
        .match_indices(|c: char| c.is_ascii_digit())
        .filter(|(i, _)| !text[..*i].ends_with(|c: char| c.is_ascii_digit()))
        .filter_map(|(i, _)| date_prefix(&text[i..]).map(|(date, rest)| (&text[..i], date, rest)));
    let (before, date, after) = dates.next()?;
    if dates.next().is_some() {
        return None;
    }
    let prefix = before
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ':' | '：' | '=' | '为'));
    let marked = [
        "到期日",
        "到期时间",
        "到期",
        "有效期至",
        "有效至",
        "有效期",
        "截止日",
        "截止日期",
        "截止时间",
        "截止到",
        "截止至",
        "有效截至",
        "截止",
        "失效日",
        "valid until",
        "valid through",
        "expires",
        "expires on",
        "expiry",
        "expiry date",
        "expiration date",
        "deadline",
    ]
    .iter()
    .any(|marker| prefix.ends_with(marker));
    let suffix = after.trim_start();
    let ends = ["到期", "失效", "截止"]
        .iter()
        .any(|marker| suffix.starts_with(marker));
    (marked || ends).then_some(date)
}

fn date_prefix(text: &str) -> Option<(NaiveDate, &str)> {
    let (year, rest) = text.split_at_checked(4)?;
    if !year.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let format = match rest.chars().next()? {
        '年' => "%Y年%m月%d日",
        '-' => "%Y-%m-%d",
        '/' => "%Y/%m/%d",
        _ => return None,
    };
    let (date, tail) = NaiveDate::parse_and_remainder(text, format).ok()?;
    (!tail.starts_with(|c: char| c.is_ascii_digit())).then_some((date, tail))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(rows: &[(&str, &str)]) -> Vec<Signal> {
        let entries = rows
            .iter()
            .enumerate()
            .map(|(i, (title, content))| Entry {
                id: i.to_string(),
                title: title.to_string(),
                content: content.to_string(),
                source: "agent".into(),
                updated_at: chrono::DateTime::UNIX_EPOCH,
            })
            .collect::<Vec<_>>();
        inspect(&entries, NaiveDate::from_ymd_opt(2025, 3, 1).unwrap())
    }

    #[test]
    fn groups_by_statement_instead_of_value_and_preserves_scopes() {
        let result = check(&[
            ("主色", "品牌主色：天青色。"),
            ("品牌主色", "天青色"),
            ("品牌主色:", "杏色"),
            ("品牌主色：", "杏色"),
            ("图标颜色", "天青色"),
            ("正式环境", "PORT=3000"),
            ("测试环境", "PORT=3001"),
            ("上季度", "收入：600"),
            ("本季度", "收入：900"),
        ]);
        assert!(matches!(
            result.as_slice(),
            [
                Signal::Equivalent(0, 1),
                Signal::Conflict(0, 2, _),
                Signal::Equivalent(2, 3)
            ]
        ));
    }

    #[test]
    fn keeps_paths_code_numbers_and_negation_distinct() {
        let result = check(&[
            ("工作目录", "/tmp/file"),
            ("工作目录：", "/tmp/File"),
            ("handler", "if (a != b)"),
            ("handler:", "if (a == b)"),
            ("重试次数", "3"),
            ("重试次数：", "30"),
            ("提交", "允许"),
            ("提交：", "不允许"),
        ]);
        assert!(matches!(
            result.as_slice(),
            [Signal::Conflict(4, 5, _), Signal::Conflict(6, 7, _)]
        ));
    }

    #[test]
    fn expires_only_after_an_explicit_calendar_deadline() {
        let result = check(&[
            ("限时活动", "优惠券有效至 2025年2月28日。"),
            ("试用期", "Expires on 2024-02-29"),
            ("截止日期", "2025/2/19"),
            ("票据", "2025-02-28 到期"),
            ("版本号", "2024-01-02"),
            ("月报", "截至 2024-01-01，项目已服务 120 位用户"),
            ("今日", "deadline: 2025-03-01"),
            ("未来", "Valid until 2025-03-02"),
            ("无效日", "截止 2025-02-29"),
            ("培训材料", "示例：截止 2024-01-01"),
            ("变更", "有效期至 2024-12-31，已延期"),
            ("更新", "expires 2024-01-01, now valid until 2026-01-01"),
        ]);
        assert_eq!(result.len(), 4);
        for (index, signal) in result.iter().enumerate() {
            assert!(matches!(signal, Signal::Expired(i, _) if *i == index));
        }
    }
}
