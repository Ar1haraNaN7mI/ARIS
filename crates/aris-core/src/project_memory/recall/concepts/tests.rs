use super::*;

fn note(title: &str) -> Entry {
    Entry {
        id: title.into(),
        title: title.into(),
        content: "正文中的缩写（ZZZ）".into(),
        source: "user".into(),
        updated_at: chrono::Utc::now(),
    }
}

#[test]
fn matching_phrases_share_a_language_independent_id() {
    let concepts = Concepts::new(&[]);
    for (id, phrases) in [
        ("refund", ["退钱", "退款", "refunds"]),
        ("acquisition", ["拉新", "获客", "customer‑acquisition"]),
        ("brand-color", ["品牌色", "配色", "BRAND_color"]),
        ("latency", ["延迟", "响应时间", "latency"]),
        ("billing", ["收费", "计费", "Billing"]),
        (
            "code-coverage",
            ["测试覆盖率", "代码覆盖率", "code  coverage"],
        ),
        ("control-group", ["对照组", "对照臂", "control group"]),
        ("api-key", ["接口密钥", "API密钥", "API key"]),
        (
            "acceptance-criteria",
            ["验收条件", "验收标准", "acceptance criteria"],
        ),
    ] {
        for phrase in phrases {
            assert_eq!(
                concepts.find(phrase),
                BTreeSet::from([id.to_owned()]),
                "{phrase}"
            );
        }
    }
}

#[test]
fn latin_phrases_respect_word_and_line_boundaries_but_allow_adjacent_han() {
    let concepts = Concepts::new(&[]);
    assert!(concepts
        .find("unrefunded prebilling refund42 API\nkey")
        .is_empty());
    assert!(concepts
        .find("acquisition control test model API keyhole")
        .is_empty());
    assert!(concepts.find("整理论文、项目资料、研究报告").is_empty());
    assert_eq!(
        concepts.find("请核对ＲＥＦＵＮＤ退款和ＣＯＤＥ＿ＣＯＶＥＲＡＧＥ"),
        BTreeSet::from(["refund".into(), "code-coverage".into()])
    );
}

#[test]
fn project_pairs_are_bidirectional_scoped_and_deduplicated() {
    let notes = [
        note("客户终身价值（LTV）"),
        note("客户终身价值 (LTV)"),
        note("ＡＢＣ（自有词）"),
        note("Monthly Recurring Revenue (MRR)"),
    ];
    let local = Concepts::new(notes.iter());
    let other = Concepts::new(&[]);
    for (name, query, id) in [
        ("客户终身价值", "比较ltv与成本", "project:ltv"),
        ("自有词", "ABC", "project:abc"),
        ("monthly-recurring_revenue", "MRR", "project:mrr"),
    ] {
        assert!(local.find(name).contains(id));
        assert_eq!(local.find(query), local.find(name));
        assert!(other.find(name).is_empty());
        assert!(other.find(query).is_empty());
    }
    assert!(local.find("XLTV2 ABCD ZZZ").is_empty());
}

#[test]
fn ignore_conflicts_generated_titles_and_incidental_parentheses() {
    let notes = [
        note("客户终身价值（LTV）"),
        note("抵押比率 (LTV)"),
        note("待办清单 (WIP)"),
        note("这是一句话(ABC)内容"),
        note("客户（x）"),
        note("XYZ (QRS)"),
        note("Pay Now (FRR)"),
        Entry {
            source: "agent".into(),
            ..note("另一个词（OTHER）")
        },
    ];
    let local = Concepts::new(&notes);
    assert!(local.find("LTV WIP ABC x XYZ QRS FRR OTHER ZZZ").is_empty());
    assert!(local.find("客户终身价值 抵押比率 另一个词").is_empty());
}
