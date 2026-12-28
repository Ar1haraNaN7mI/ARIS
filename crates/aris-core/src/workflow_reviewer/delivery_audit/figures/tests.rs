use super::*;

#[test]
fn names_only_the_metric_and_preserves_each_original_value_and_location() {
    let rows = inspect(&[
        ("正文", "# 业务\n- 签约率：12.0%。\n**签约率**：+12 %"),
        ("五月.md", "# 业务\r\n\r\n签约率为13%。\r\n其他内容"),
    ]);
    assert_eq!(
        rows,
        vec![json!({"label":"签约率","occurrences":[
            {"path":"正文","line":2,"value":"12.0%"},
            {"path":"正文","line":3,"value":"+12 %"},
            {"path":"五月.md","line":3,"value":"13%"}
        ]})]
    );
}

#[test]
fn compares_exact_decimals_without_rounding_or_changing_units() {
    let text = "净额：+1,200.00 元\n净额为1200元\n净额：900美元\n变动：-0.0%\n变动：0%\n\
                访问量：9007199254740993次\n访问量：9,007,199,254,740,992次\n\
                收益率：−1.5%\n收益率：+1.5%";
    let rows = inspect(&[("正文", text)]);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["label"], "访问量");
    assert_eq!(rows[1]["label"], "收益率");
}

#[test]
fn retains_periods_dimensions_parent_sections_and_fences() {
    let text = "2025年净额 20元\n2026年净额 22元\n华东成交率：8%\n华南成交率：9%\n\
                试用组：\n用户数 14\n付费组：\n用户数 16\n\
                2025年\n人均开支 8 元\n2026年\n人均开支 9 元\n\
                # 旧版\n## 摘要\n营收：10万元\n# 新版\n## 摘要\n营收：20万元\n\
                ~~~~md\n~~~\n# 新版\n## 摘要\n营收：30万元\n~~~~\n\
                ```\n营收：40万元\n```\n    营收：50万元\n> 营收：60万元\n\
                一月\n---\n支出 5 元\n二月\n---\n支出 6 元";
    assert!(inspect(&[("正文", text)]).is_empty());
}

#[test]
fn uses_only_same_column_and_matching_row_context_in_labeled_tables() {
    let text = "|地区|年份|预算|支出|\n|---|---:|:---|---|\n\
                |华东|2025|10 元|11 元|\n|华东|2026|10 元|11 元|\n\
                |华南|2026|10 元|12 元|\n|华东|2026|10 元|13 元|\n\
                \n|地区|年份|支出|支出|\n|---|---|---|---|\n\
                |华东|2026|10 元|20 元|\n|华东|2026|10 元|30 元|";
    assert_eq!(
        inspect(&[("费用.md", text)]),
        vec![json!({"label":"华东 / 支出","occurrences":[
            {"path":"费用.md","line":4,"value":"11 元"},
            {"path":"费用.md","line":6,"value":"13 元"}
        ]})]
    );
}

#[test]
fn rejects_identifiers_ranges_links_unscoped_tables_and_compound_claims() {
    for pattern in [
        "版本：N",
        "设备编号：N",
        "密码：N",
        "API_KEY=N",
        "方案 N",
        "第N项",
        "图 N",
        "https://example.org/指标/N元",
        "链接 [N%](https://example.org)",
        "`指标：N%`",
        "转化率 10-N%",
        "转化率 10%-N%",
        "预算不超过 N 元",
        "价格约 N 元",
        "收入：1,2N 元",
        "收入：10元，净额：N元",
        "订单|N",
        "1. 版本 N",
        "v1.N.0",
    ] {
        let text = format!(
            "{}\n{}",
            pattern.replace('N', "2"),
            pattern.replace('N', "3")
        );
        assert!(inspect(&[("正文", &text)]).is_empty(), "{pattern}");
    }
}

#[test]
fn recheck_finds_shifted_references_and_compares_the_complete_revised_group() {
    let before = [
        ("a.md", "# 五月\n净额：1,200 元\n净额：1100 元"),
        ("b.md", "# 五月\n净额：+1,200.00元"),
    ];
    let finding = &inspect(&before)[0];
    let after = [
        ("b.md", "# 五月\n\n**净额**：1200.00 元"),
        ("a.md", "\n# 五月\n净额为1200元\n\n净额：+1,200.0 元"),
    ];
    let (consistent, message) = recheck(&before, &after, finding).unwrap();
    assert!(consistent && message.contains("3 处"));
    assert!(!recheck(&before, &before, finding).unwrap().0);
    let extra = [after[0], after[1], ("c.md", "# 五月\n净额：1199.99 元")];
    assert!(!recheck(&before, &extra, finding).unwrap().0);
}

#[test]
fn recheck_never_substitutes_deleted_files_other_scopes_or_copies_elsewhere() {
    let before = [
        ("a.md", "# 五月\n净额：1元\n净额：2元"),
        ("b.md", "# 五月\n净额：3元"),
    ];
    let finding = &inspect(&before)[0];
    let b = ("b.md", "# 五月\n净额：3元\n净额：3元");
    for a in [
        ("a.md", ""),
        ("a.md", "# 五月\n净额：3元"),
        ("moved.md", "# 五月\n净额：3元\n净额：3元"),
        ("a.md", "# 六月\n净额：3元\n净额：3元"),
        ("a.md", "# 五月\n净额：3元\n净额：3万元"),
        ("a.md", "# 五月\n净额：3元\n华东净额：3元"),
        ("a.md", "# 五月\n净额：3元\n试用组：\n净额：3元"),
        ("a.md", "# 五月\n净额：3元\n~~~\n净额：3元\n~~~"),
    ] {
        assert!(recheck(&before, &[a, b], finding).is_none(), "{a:?}");
    }
    assert!(recheck(&before, &[before[0]], finding).is_none());
    assert!(recheck(&before, &[before[0], b, b], finding).is_none());
}

#[test]
fn recheck_disambiguates_identical_labels_and_rejects_incomplete_or_fabricated_evidence() {
    let before = [(
        "正文",
        "# 甲\n签约率：7%\n签约率：8%\n# 乙\n签约率：8%\n签约率：9%",
    )];
    let after = [(
        "正文",
        "# 甲\n签约率：7%\n签约率：7%\n# 乙\n签约率：8%\n签约率：9%",
    )];
    let findings = inspect(&before);
    assert!(recheck(&before, &after, &findings[0]).unwrap().0);
    assert!(!recheck(&before, &after, &findings[1]).unwrap().0);
    for field in ["value", "line", "path"] {
        let mut changed = findings[0].clone();
        changed["occurrences"][0][field] = json!("other");
        assert!(recheck(&before, &after, &changed).is_none());
    }
    let mut partial = findings[0].clone();
    partial["occurrences"].as_array_mut().unwrap().pop();
    assert!(recheck(&before, &after, &partial).is_none());
    assert!(recheck(&after, &after, &findings[0]).is_none());
    assert!(recheck(&before, &after, &Value::Null).is_none());
}

#[test]
fn recheck_preserves_table_headers_and_other_dimensions_even_when_the_label_survives() {
    let before = [(
        "表.md",
        "|地区|年份|支出|\n|---|---|---|\n|华东|2026|11元|\n|华东|2026|13元|",
    )];
    let finding = &inspect(&before)[0];
    let consistent = before[0].1.replace("11元", "13元");
    assert!(
        recheck(&before, &[("表.md", &consistent)], finding)
            .unwrap()
            .0
    );
    for changed in [
        consistent.replace("年份", "编号"),
        consistent.replace("2026", "2025"),
    ] {
        assert!(recheck(&before, &[("表.md", &changed)], finding).is_none());
    }
}
