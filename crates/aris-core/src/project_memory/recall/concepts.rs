//! Local, single-hop concept matches. A match is a retrieval hint, never
//! permission to merge notes or to treat their assertions as equivalent.
use crate::project_memory::Entry;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
};

#[cfg(test)]
mod tests;

// Whole expressions, not broad topic words. In particular, "acquisition",
// "control", "test", "model", "API" and "key" alone imply no concept.
const VOCABULARY: &[(&str, &str)] = &[
    ("refund", "退款|退钱|退费|refund|refunds|refunded|refunding"),
    ("billing", "计费|收费|账单|计价|billing|billed"),
    ("invoice", "发票|开票|invoice|invoices|invoicing"),
    ("pricing", "定价|售价|价格表|报价单|pricing|price list"),
    ("discount", "折扣|打折|优惠力度|discount|discounts"),
    ("coupon", "优惠券|折扣券|优惠码|coupon|coupons|promo code"),
    ("settlement", "结算|结账周期|settlement|settlements"),
    ("exchange-rate", "汇率|换算率|exchange rate|exchange rates|fx rate"),
    ("acquisition", "获客|拉新|获取客户|用户获取|customer acquisition|user acquisition"),
    ("acquisition-cost", "获客成本|客户获取成本|拉新成本|customer acquisition cost|customer acquisition costs"),
    ("conversion-rate", "转化率|转化比例|conversion rate|conversion rates"),
    ("retention", "用户留存|客户留存|留存率|user retention|customer retention|retention rate"),
    ("churn", "流失率|客户流失|用户流失|churn rate|customer churn|user churn"),
    ("target-audience", "目标受众|目标客群|目标用户|目标人群|target audience|target customers|target users"),
    ("competitive-analysis", "竞品|竞争对手|对标产品|competitor|competitors|competitive analysis"),
    ("brand-color", "品牌色|品牌颜色|主色|主题色|配色|brand color|brand colors|brand colour|brand colours|primary color|primary colour|color palette|colour palette|color scheme"),
    ("brand-voice", "品牌语气|品牌调性|品牌口吻|brand voice|tone of voice|brand tone"),
    ("brand-logo", "品牌标志|品牌标识|品牌图标|商标图案|logo|logos"),
    ("typography", "字体|字号|字型|font|fonts|typography|typeface"),
    ("copywriting", "推广文案|宣传文案|营销文案|广告语|copywriting|ad copy|marketing copy"),
    ("study-design", "实验设计|研究设计|试验设计|experimental design|study design"),
    ("control-group", "对照组|对照臂|control group|control groups|control arm"),
    ("treatment-group", "实验组|试验组|干预组|处理组|treatment group|experimental group|intervention group"),
    ("sample-size", "样本量|样本大小|样本数量|sample size|sample sizes"),
    ("confidence-interval", "置信区间|置信范围|confidence interval|confidence intervals"),
    ("effect-size", "效应量|效应大小|效应值|effect size|effect sizes"),
    ("ablation", "消融实验|消融研究|ablation study|ablation studies|ablation experiment"),
    ("baseline", "基线模型|基准模型|baseline model|baseline models"),
    ("citation", "参考文献|引用格式|引文格式|文献引用|citation|citations|bibliography"),
    ("literature-review", "文献综述|文献回顾|综述文章|literature review|literature survey"),
    ("peer-review", "同行评议|同行审阅|同行评审|交叉审阅|peer review|peer reviews"),
    ("code-coverage", "代码覆盖率|测试覆盖率|单测覆盖率|code coverage|test coverage"),
    ("unit-test", "单元测试|单测|unit test|unit tests|unit testing"),
    ("integration-test", "集成测试|联调测试|integration test|integration tests|integration testing"),
    ("regression-test", "回归测试|回归检查|回归用例|regression test|regression tests|regression testing"),
    ("code-review", "代码审查|代码审阅|代码评审|code review|code reviews"),
    ("continuous-integration", "持续集成|集成流水线|continuous integration|ci pipeline"),
    ("rollback", "回滚|回退版本|恢复旧版|rollback|roll back|rolled back"),
    ("deployment", "部署|上线流程|deploy|deployed|deployment|deployments"),
    ("release-notes", "更新日志|发布说明|版本说明|changelog|change log|release notes"),
    ("latency", "延迟|时延|响应时间|响应耗时|latency|response time|response times"),
    ("timeout", "超时|timeout|timeouts|time out|timed out"),
    ("retry", "重试|再次尝试|retry|retries|retrying"),
    ("rate-limit", "限流|速率限制|频率限制|请求频率上限|rate limit|rate limits|rate limiting|throttling"),
    ("cache-hit", "缓存命中|命中缓存|cache hit|cache hits|cache hit rate"),
    ("api-key", "接口密钥|接口秘钥|api 密钥|api密钥|api key|api keys|apikey"),
    ("gateway", "中转站|接口网关|模型网关|api网关|api 网关|api gateway|model gateway|api relay"),
    ("model-routing", "模型路由|选模策略|模型选择策略|model routing|model selection"),
    ("failover", "故障转移|故障切换|备用线路|自动切换线路|failover|fallback route"),
    ("context-window", "上下文窗口|上下文长度|上下文上限|context window|context length"),
    ("usage-budget", "用量预算|费用上限|支出上限|usage budget|spending limit|cost cap"),
    ("deadline", "截止日期|截止时间|最后期限|交付日期|交付时间|交稿时间|deadline|deadlines|due date"),
    ("deliverable", "交付物|交付文件|交付成果|deliverable|deliverables"),
    ("acceptance-criteria", "验收标准|验收条件|验收要求|通过标准|acceptance criteria|acceptance requirements"),
    ("handoff", "工作交接|任务交接|交接清单|handoff|handover"),
];

fn width(c: char) -> char {
    match c {
        '！'..='～' => (c as u32 - 0xfee0) as u8 as char,
        _ => c,
    }
}

fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars().map(width) {
        match ch {
            '_' | '-' | '‐' | '‑' | '–' | ' ' | '\t' | '\u{3000}' | '\u{a0}' => {
                if !out.is_empty() && !out.ends_with(' ') {
                    out.push(' ');
                }
            }
            c => out.push(c.to_ascii_lowercase()),
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{20000}'..='\u{2fa1f}')
}

fn word(c: char) -> bool {
    c.is_alphanumeric() && !han(c)
}

// Scan by starting character instead of searching the entire input once
// per spelling. Latin terms can sit beside Chinese prose, but not inside
// another identifier ("refund" in "unrefunded", "ABC" in "ABCD").
#[derive(Default)]
struct Vocabulary(BTreeMap<char, Vec<(String, String)>>);

impl Vocabulary {
    fn add(&mut self, phrase: String, id: &str) {
        if let Some(first) = phrase.chars().next() {
            self.0.entry(first).or_default().push((phrase, id.into()));
        }
    }

    fn collect(&self, text: &str, found: &mut BTreeSet<String>) {
        if self.0.is_empty() {
            return;
        }
        for (i, ch) in text.char_indices() {
            let Some(options) = self.0.get(&ch) else {
                continue;
            };
            if word(ch) && text[..i].chars().next_back().is_some_and(word) {
                continue;
            }
            for (phrase, id) in options {
                let Some(after) = text[i..].strip_prefix(phrase.as_str()) else {
                    continue;
                };
                if phrase.chars().next_back().is_some_and(word)
                    && after.chars().next().is_some_and(word)
                {
                    continue;
                }
                if !found.contains(id) {
                    found.insert(id.clone());
                }
            }
        }
    }
}

static COMMON: LazyLock<Vocabulary> = LazyLock::new(|| {
    let mut index = Vocabulary::default();
    for (id, phrases) in VOCABULARY {
        for phrase in phrases.split('|') {
            index.add(normalize(phrase), id);
        }
    }
    index
});

// Only a complete "name (ACR)" or "ACR (name)" title defines a pair.
// Avoid status tags, environment labels and easy collisions with prose.
fn pair(title: &str) -> Option<(String, String)> {
    const RESERVED: &[&str] = &[
        "API", "AI", "SDK", "URL", "HTTP", "HTTPS", "SQL", "MCP", "KEI", "ARIS", "DEV", "QA",
        "TEST", "PROD", "STAGING", "TODO", "WIP", "NEW", "OLD", "OK", "ON", "OFF", "OR", "AND",
        "TO", "AS", "IS", "IN", "IT", "BY",
    ];
    let title = title.trim();
    if !title.ends_with([')', '）']) {
        return None;
    }
    let title: String = title.chars().map(width).collect();
    let (left, right) = title.strip_suffix(')')?.split_once('(')?;
    let acronym = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            && s.chars().filter(char::is_ascii_uppercase).count() >= 2
    };
    let (short, long) = match (left.trim(), right.trim()) {
        (a, b) if acronym(a) && !acronym(b) => (a, b),
        (a, b) if !acronym(a) && acronym(b) => (b, a),
        _ => return None,
    };
    if RESERVED.contains(&short)
        || !long
            .chars()
            .all(|c| han(c) || c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'))
    {
        return None;
    }
    let long = normalize(long);
    if long.chars().any(han) {
        if long.chars().filter(|c| han(*c)).count() < 2 {
            return None;
        }
    } else {
        let initials = long.split_whitespace().filter_map(|w| w.chars().next());
        if !initials.eq(short.chars().map(|c| c.to_ascii_lowercase())) {
            return None;
        }
    }
    Some((short.to_ascii_lowercase(), long))
}

pub(super) struct Concepts(Vocabulary);

impl Concepts {
    // The caller supplies the filtered, current snapshot of this one project.
    // Never learn from a model-generated title, message or note body.
    pub(super) fn new<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> Self {
        let mut names: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (short, long) in entries
            .into_iter()
            .filter(|e| e.source == "user")
            .filter_map(|e| pair(&e.title))
        {
            names.entry(short).or_default().insert(long);
        }
        let mut local = Vocabulary::default();
        for (short, meanings) in names {
            let mut meanings = meanings.into_iter();
            let (Some(long), None) = (meanings.next(), meanings.next()) else {
                continue;
            };
            let id = format!("project:{short}");
            local.add(short, &id);
            local.add(long, &id);
        }
        Self(local)
    }

    pub(super) fn find(&self, text: &str) -> BTreeSet<String> {
        let text = normalize(text);
        let mut found = BTreeSet::new();
        COMMON.collect(&text, &mut found);
        self.0.collect(&text, &mut found);
        found
    }
}
