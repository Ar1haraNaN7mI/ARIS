use super::WorkflowScope::{self, *};

fn check(expected: Option<WorkflowScope>, goals: &[&str]) {
    for goal in goals {
        assert_eq!(WorkflowScope::detect(goal), expected, "{goal}");
    }
}

#[test]
fn comparable_workloads_use_requested_breadth_and_delivery_size() {
    check(
        Some(Focused),
        &[
            "只核对一项",
            "撰写 200 字简介",
            "写五百字总结",
            "请写一篇短文",
            "Check a single file",
            "Write a 300-word summary",
            "Research pricing and write a short text about the plans.",
        ],
    );
    check(
        Some(Extended),
        &[
            "比较两种写作方案，输出中文报告",
            "调研几家中转站，写一篇长报告",
            "选两篇论文交叉验证",
            "撰写一千五百字的稿件",
            "写 ３０００ 字报告",
            "批量处理文件",
            "RESEARCH three independent sources",
            "Produce a 1,000-word report",
        ],
    );
    check(
        Some(Condensed),
        &[
            "调研 5 家中转站，写 200 字文案",
            "取材于 4 个独立来源，用一句话回答",
            "深入调研，交付三百字摘要",
            "research five providers and write a 200-word brief",
            "cross-check the facts in multiple sources, write a short summary",
        ],
    );
}

#[test]
fn unspecified_work_does_not_inherit_a_scope_from_unrelated_numbers() {
    check(
        None,
        &[
            "调研同类中转站，写一版推广文案",
            "调研竞品，写一版文案",
            "research and write the report",
            "RESEARCH, then write a draft",
            "调研 GPT-5.6 模型和 2026 年的价格",
            "调研 GPT-5 模型，核对第 6 家供应商的数据",
            "检查 500 字节的文件，说明 UTF8 编码问题",
            "分析 200 WordPress logs",
            "写一篇 900 字的文章",
            "仅限 2026-11-12 到 2026-12-04 的订单",
            "请看附件".repeat(3000).as_str(),
        ],
    );
    let late = format!("{}，比较三个平台", "请看材料".repeat(3000));
    assert_eq!(WorkflowScope::detect(&late), Some(Extended));
}

#[test]
fn directions_of_limits_and_incoming_document_lengths_matter() {
    check(
        None,
        &[
            "阅读 4000 字材料",
            "阅读一篇 3000 字报告",
            "read a 2,000-word report",
            "长度不超过 3000 字",
            "至少 200 字",
            "无需多来源验证",
            "不要写长报告",
            "do not write a short draft",
        ],
    );
    check(
        Some(Focused),
        &[
            "把 3000 字文章压缩成 150 字",
            "请将一篇 4000 字长文压缩成 200 字",
            "原文长度为 3000 字，改写为 300 字",
            "不要深入调研，写 200 字就行",
            "Summarize a 2,000-word article in 150 words",
            "Write a 150-word overview of the 2,000-word article",
            "no more than 200 words",
        ],
    );
    check(
        Some(Extended),
        &[
            "不要写短文，请深入分析",
            "根据这份 300 字材料，写 2000 字报告",
            "Write at least 1,200 words",
        ],
    );
}

#[test]
fn only_the_fixed_labels_can_enter_a_planning_hint() {
    for scope in [Focused, Extended, Condensed] {
        let wire = serde_json::to_string(&scope).unwrap();
        assert_eq!(serde_json::from_str::<WorkflowScope>(&wire).unwrap(), scope);
    }
    assert!(serde_json::from_str::<WorkflowScope>(r#""arbitrary task text""#).is_err());
}
