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
