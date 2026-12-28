use super::*;

fn pick(parts: &[Segment], choose: impl Fn(usize) -> bool) -> String {
    parts
        .iter()
        .map(|s| match s.part {
            Some(n) if choose(n) => s.previous.as_deref().unwrap(),
            _ => &s.current,
        })
        .collect()
}

fn verify(current: &str, previous: &str) -> Vec<Segment> {
    let parts = segments(current, previous);
    assert_eq!(parts, segments(current, previous));
    assert_eq!(pick(&parts, |_| false), current);
    assert_eq!(pick(&parts, |_| true), previous);
    let mut n = 0;
    let mut unchanged = false;
    for part in &parts {
        if let Some(old) = &part.previous {
            assert_ne!(old, &part.current);
            n += 1;
            assert_eq!(part.part, Some(n));
            unchanged = false;
        } else {
            assert!(part.part.is_none() && !unchanged && !part.current.is_empty());
            unchanged = true;
        }
    }
    parts
}

fn one(current: &str, previous: &str, n: usize, expected: &str) {
    let parts = verify(current, previous);
    assert_eq!(pick(&parts, |i| i == n), expected, "{parts:?}");
}

#[test]
fn clauses_fields_and_adjacent_rows_can_be_chosen_independently() {
    one(
        "地区：华南，渠道：线下。",
        "地区：华东，渠道：线上。",
        1,
        "地区：华东，渠道：线下。",
    );
    one("A=3 B=4 C=6", "A=1 B=2 C=5", 2, "A=3 B=2 C=6");
    one(
        "Ship Friday. Pay €12.",
        "Ship Monday. Pay €15.",
        2,
        "Ship Friday. Pay €15.",
    );
    one(
        "预算 20\r\n范围不变\r\n渠道乙",
        "预算 10\r\n范围不变\r\n渠道甲",
        1,
        "预算 10\r\n范围不变\r\n渠道乙",
    );
    one("A\nB\nC\n", "a\nb\nc\n", 2, "A\nb\nC\n");
    one("甲。乙！丙？", "一。二！三？", 2, "甲。二！丙？");
}

#[test]
fn insertion_deletion_and_unterminated_last_lines_own_their_separators() {
    one("前\r\n新增\n后", "前\r\n后", 1, "前\r\n后");
    one("前\n后", "前\n乙\n丙\r\n后", 2, "前\n丙\r\n后");
    one("前\n\n后\r\n", "前\n后\r\n", 1, "前\n后\r\n");
    one("甲\r\n乙\n丙", "甲", 1, "甲\n丙");
    one("甲", "甲\r\n乙\n丙", 1, "甲\r\n乙");
    let appended = verify("甲\r\n乙", "甲");
    assert_eq!(appended[1].current, "\r\n乙");
    assert_eq!(appended[1].previous.as_deref(), Some(""));
    one("甲\r\n乙\n", "甲\n乙", 1, "甲\n乙\n");
    one("甲\r\n乙\n", "甲\n乙", 2, "甲\r\n乙");
}

#[test]
fn adjacent_changes_and_extra_fields_keep_separators_for_every_subset() {
    for separator in ["\n", "\r\n", "；", "，", " "] {
        let current = ["预算：20", "渠道：乙", "时间：周一"].join(separator);
        let previous = ["预算：10", "渠道：甲"].join(separator);
        let forward = verify(&current, &previous);
        let reverse = verify(&previous, &current);
        for parts in [&forward, &reverse] {
            assert_eq!(
                parts.iter().filter_map(|s| s.part).collect::<Vec<_>>(),
                [1, 2, 3]
            );
        }
        for mask in 0..8 {
            let mut rows = vec![
                if mask & 1 != 0 {
                    "预算：10"
                } else {
                    "预算：20"
                },
                if mask & 2 != 0 {
                    "渠道：甲"
                } else {
                    "渠道：乙"
                },
            ];
            if mask & 4 == 0 {
                rows.push("时间：周一");
            }
            let expected = rows.join(separator);
            assert_eq!(pick(&forward, |n| mask & (1 << (n - 1)) != 0), expected);
            assert_eq!(pick(&reverse, |n| mask & (1 << (n - 1)) == 0), expected);
        }
    }
    one("A=2\nX=0\nB=4\n", "A=1\nB=3\n", 2, "A=2\nB=4\n");
    one("X=1\r\nA=2\nB=3", "A=1\nB=4", 1, "A=2\nB=3");
    let ambiguous = verify("字段：1\n字段：2\n金额：3", "字段：4\n金额：5");
    assert_eq!(ambiguous.len(), 1);
}

#[test]
fn combined_emoji_and_marks_are_never_cut_into_fragments() {
    let now = "👩🏽‍💻，👍🏻。🇨🇳 1️⃣ e\u{301}";
    let old = "👩🏽‍🎨，👍🏽。🇩🇪 2️⃣ a\u{301}";
    let parts = verify(now, old);
    for cluster in ["👩🏽‍💻", "👍🏻", "🇨🇳", "1️⃣", "e\u{301}"] {
        assert!(parts.iter().any(|s| s.current.contains(cluster)));
    }
    for cluster in ["👩🏽‍🎨", "👍🏽", "🇩🇪", "2️⃣", "a\u{301}"] {
        assert!(parts
            .iter()
            .any(|s| s.previous.as_deref().is_some_and(|p| p.contains(cluster))));
    }
    assert_eq!(pick(&parts, |n| n == 1), "👩🏽‍🎨，👍🏻。🇨🇳 1️⃣ e\u{301}");
}

#[test]
fn exact_round_trips_even_for_ambiguous_repeated_or_very_large_text() {
    let labels = ["", "\n", "甲", "乙\r\n", "甲\n", "a=3; b=2", "。\n"];
    let all: Vec<_> = labels
        .iter()
        .flat_map(|x| labels.iter().map(move |y| format!("{x}{y}")))
        .collect();
    for current in &all {
        for old in &all {
            verify(current, old);
        }
    }
    let repeated = "相同\n".repeat(600);
    verify(&format!("前\n{repeated}后"), &format!("首\n{repeated}尾"));
    verify(&"\n".repeat(MAX_UNITS + 2), "旧稿");
    let too_many = "新行\n".repeat(MAX_SEGMENTS + 1);
    assert_eq!(verify(&too_many, "").len(), 1);
    let long = "文字".repeat(400_000);
    one(
        &format!("A\n{long}\nB"),
        &format!("a\n{long}\nb"),
        2,
        &format!("A\n{long}\nb"),
    );
}
