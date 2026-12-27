use super::{anchors, combine, lines};

fn check(base: &str, left: &str, right: &str, expected: Option<&str>) {
    assert_eq!(combine(base, left, right).as_deref(), expected);
    assert_eq!(combine(base, right, left).as_deref(), expected);
}

#[test]
fn unchanged_sides_and_identical_edits_are_exact_even_with_ambiguous_lines() {
    check("", "", " \t\r\n", Some(" \t\r\n"));
    check("a\na\n", "a\n", "a\n", Some("a\n"));
    check("a\na\n", "a\na\n", "", Some(""));
    check("base text", "left text", "right text", None);
    check("", "left", "right", None);
}

#[test]
fn several_changes_deletions_and_insertions_interleave_by_base_position() {
    check(
        "A\nB\nC\nD\nE\nF\nG\n",
        "first\nA\nB*\nC\nD\nF\nG\n",
        "A\nB\nC\nnew\nD\nE\nF*\nG\nlast\n",
        Some("first\nA\nB*\nC\nnew\nD\nF*\nG\nlast\n"),
    );
    check("a\nb\n", "a\ninsert\nb\n", "a\nB\n", Some("a\ninsert\nB\n"));
    check(
        "a\nb\nc\n",
        "a\nc\n",
        "a\ninsert\nb\nc\n",
        Some("a\ninsert\nc\n"),
    );
    check("a\nb\nc\n", "b\nc\n", "a\nb\n", Some("b\n"));
}

#[test]
fn shared_changes_are_not_applied_twice() {
    check("a\nb\nc\n", "A\nB\nc\n", "a\nB\nC\n", Some("A\nB\nC\n"));
    check("a\nb\nc\n", "b\n", "a\nb\n", Some("b\n"));
    check(
        "a\nb\nc\n",
        "A\nb\nx\nc\n",
        "a\nb\nx\nc\n",
        Some("A\nb\nx\nc\n"),
    );
}

#[test]
fn conflicts_never_overwrite_or_concatenate_the_two_versions() {
    check("a\nb\nc", "a\nleft\nc", "a\nright\nc", None);
    check("a\nb\nc", "a\nc", "a\nB\nc", None);
    check("a\nb", "a\nleft\nb", "a\nright\nb", None);
    check("a\nb\nc\nd", "a\nleft\nd", "a\nb\nright\nd", None);
    check("a\nb\nc\nd\n", "a\nd\n", "a\nb\ninsert\nc\nd\n", None);
    check("a\nb\n", "a\nb", "a\nb\nc\n", None);
}

#[test]
fn preserves_empty_lines_mixed_endings_and_no_final_newline() {
    check(
        "甲\r\n乙",
        "甲\r\n乙改",
        "甲\r\n乙\r\n丙",
        Some("甲\r\n乙改\r\n丙"),
    );
    check("a\r\nb\r\n", "A\r\nb\r\n", "a\r\nB\r\n", Some("A\r\nB\r\n"));
    check("a\r\nb", "a\nb\n", "a\r\nB", Some("a\nB\n"));
    check("a\nb\n", "a\nB\n", "a\nb", Some("a\nB"));
    check(
        "a\n\nb\r\n\nc\n",
        "A\n\nb\r\n\nc\n",
        "a\n\nb\r\n\nC\n",
        Some("A\n\nb\r\n\nC\n"),
    );
    check("a\nb\n", "a\n\nb\n", "a\nb\n\n", Some("a\n\nb\n\n"));
}

#[test]
fn rejects_ambiguous_occurrences_but_accepts_repeated_lines_with_unique_alignment() {
    check("a\nx\nx\nz\n", "a\nx\nz\n", "a\nX\nx\nz\n", None);
    check("a\nb\n", "b\na\n", "A\nb\n", None);
    check(
        "a\nx\nb\nx\nc\n",
        "A\nx\nb\nx\nc\n",
        "a\nx\nb\nx\nC\n",
        Some("A\nx\nb\nx\nC\n"),
    );
}

#[test]
fn scratch_limit_counts_candidates_not_user_characters() {
    let many = "\n".repeat(2_100_000);
    assert!(combine(&many, "a", "b").is_none());
    assert_eq!(
        combine(&many, &many, "unchanged").as_deref(),
        Some("unchanged")
    );
    let long = "资料".repeat(200_000);
    let base = format!("a\n{long}\nb");
    let left = format!("A\n{long}\nb");
    let right = format!("a\n{long}\nB");
    check(&base, &left, &right, Some(&format!("A\n{long}\nB")));
    let repeats = "x\n".repeat(2000);
    check(&repeats, &repeats, "full text", Some("full text"));
    check(
        &repeats,
        &format!("a\n{repeats}"),
        &format!("{repeats}b"),
        None,
    );
}

#[test]
fn sparse_alignment_agrees_with_exhaustive_matching_for_short_repeated_texts() {
    type Pairs = Vec<(usize, usize)>;
    fn visit(a: &[u8], b: &[u8], path: &mut Pairs, best: &mut Vec<Pairs>) {
        if best.is_empty() || path.len() > best[0].len() {
            best.clear();
            best.push(path.clone());
        } else if path.len() == best[0].len() {
            best.push(path.clone());
        }
        let (i, j) = path.last().map_or((0, 0), |(i, j)| (i + 1, j + 1));
        for x in i..a.len() {
            for y in j..b.len() {
                if a[x] == b[y] {
                    path.push((x, y));
                    visit(a, b, path, best);
                    path.pop();
                }
            }
        }
    }
    let samples: Vec<_> = (1..64).map(|n| format!("{n:b}")[1..].to_owned()).collect();
    for a in &samples {
        for b in &samples {
            let mut best = Vec::new();
            visit(a.as_bytes(), b.as_bytes(), &mut Vec::new(), &mut best);
            let source = |s: &str| s.chars().map(|c| format!("{c}\n")).collect::<String>();
            let expected = (best.len() == 1).then(|| best.pop().unwrap());
            assert_eq!(
                anchors(&lines(&source(a)), &lines(&source(b))),
                expected,
                "{a} -> {b}"
            );
        }
    }
}
