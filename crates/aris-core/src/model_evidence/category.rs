/// Use the same coarse labels for prospective assignments and frozen briefs.
/// Prefer an explicit role to verbs in the rest of the assignment.
pub fn category(role: &str, prompt: &str) -> &'static str {
    classify(role)
        .or_else(|| classify(prompt))
        .unwrap_or("general")
}

/// A worker can change jobs without changing its permanent role or model.
/// A repeated brief (including an assignment_ref) is not a reassignment.
/// Treat the first actionable clause as the job, not a later test or caveat.
pub fn assignment_category(role: &str, prompt: &str, instruction: Option<&str>) -> &'static str {
    let original = || category(role, prompt);
    let Some(text) = instruction
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(prompt.trim()))
    else {
        return original();
    };
    let text = text.to_ascii_lowercase();
    let text = text.replace(" and then ", ",").replace("并补", ",补");
    text.split(['。', '，', ',', ';', '；', '\n'])
        .map(str::trim)
        .filter(|part| {
            ![
                "不要",
                "请勿",
                "无需",
                "不必",
                "禁止",
                "请不要",
                "do not ",
                "don't ",
                "no ",
                "avoid ",
            ]
            .iter()
            .any(|prefix| part.starts_with(prefix))
        })
        .find_map(classify)
        .unwrap_or_else(original)
}

// Chinese role fragments and whole English tokens. Apply the more specific
// signals first, e.g. a code reviewer or a video editor.
const RULES: &[(&str, &str, &str)] = &[
    (
        "review",
        "审查 审核 审阅 审稿 校对 评审 核查 核验 复核 验收 质检 审计 测试 核对 校验 独立验证",
        "review reviewer audit auditor critic verify verifier checker tester qa proofreader factcheck",
    ),
    (
        "media",
        "视频 剪辑 海报 插画 绘图 画图 视觉 生图 配音 图像 动画 设计师 美工 音频",
        "video poster illustrator animation animator designer image media audio illustration",
    ),
    (
        "writing",
        "撰写 写作 写手 文案 编辑 写稿 润色 主笔 执笔 作者 主编 统稿 初稿 成稿 编写报告 翻译",
        "writer copywriter writing editor draft author translate translator",
    ),
    (
        "research",
        "研究 科研 调研 检索 搜索 文献 搜集 采集 查证 查资料 资料员 调查 原始来源 寻找反例",
        "research researcher scientist search retrieval sources investigate investigator literature",
    ),
    (
        "analysis",
        "分析 统计 建模 测算 策略 对比 比较 洞察 评估",
        "analyst analysis analyze analyse statistics statistician compare evaluate strategist",
    ),
    (
        "coding",
        "代码 工程师 编程 程序员 开发 调试 重构 修复 前端 后端 全栈 运维 架构师",
        "coding code coder programmer developer engineer frontend backend devops debug implement refactor fix",
    ),
    ("writing", "写一 撰稿 写出", "write edit"),
];

fn classify(text: &str) -> Option<&'static str> {
    matches(text).next()
}

/// Keep all signals from a compound request. No title, original text or
/// model-generated role descriptions enter the cross-session grouping key.
pub(super) fn intents(goal: &str) -> Vec<String> {
    let mut kinds: Vec<_> = matches(goal).map(str::to_owned).collect();
    kinds.sort_unstable();
    kinds.dedup();
    if kinds.is_empty() {
        kinds.push("general".into());
    }
    kinds
}

pub(super) fn known(kind: &str) -> bool {
    canonical(kind).is_some()
}

pub(super) fn canonical(kind: &str) -> Option<&'static str> {
    if kind == "general" {
        return Some("general");
    }
    RULES.iter().find(|row| row.0 == kind).map(|row| row.0)
}

fn matches(text: &str) -> impl Iterator<Item = &'static str> {
    let text = text.to_ascii_lowercase();
    RULES
        .iter()
        .filter_map(move |&(category, chinese, english)| {
            let found = chinese
                .split_ascii_whitespace()
                .any(|part| text.contains(part))
                || text
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|token| {
                        !token.is_empty()
                            && english.split_ascii_whitespace().any(|part| token == part)
                    });
            found.then_some(category)
        })
}
