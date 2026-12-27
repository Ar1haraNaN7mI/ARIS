//! Coarse, local evidence about the requested work. Neither prompt length,
//! actual token usage nor an agent's chosen team size determines the scope.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowScope {
    Focused,
    Extended,
    Condensed,
}

impl WorkflowScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Focused => "单项或短篇",
            Self::Extended => "多项、深度或长篇",
            Self::Condensed => "多项取材、精简交付",
        }
    }

    pub fn detect(goal: &str) -> Option<Self> {
        let mut evidence = Evidence::default();
        let text = normalize(goal);
        for clause in text.split(['。', '，', ',', ';', '；', '！', '!', '?', '？', '\n']) {
            let clause = clause.trim();
            if clause.is_empty() {
                continue;
            }
            // Avoid learning the work the user explicitly excluded. Preserve
            // common numeric bounds, e.g. "no more than 200 words".
            let clause = clause
                .replace("no more than", "at most")
                .replace("no fewer than", "at least")
                .replace("do not exceed", "at most")
                .replace("不要超过", "不超过");
            if any(
                &clause,
                "不用|无需|不需要|不要|不必|避免|不做|不写|禁止|without|avoid|skip|not|no|don't",
            ) {
                continue;
            }
            evidence.scan(&clause);
        }
        if evidence.long {
            Some(Self::Extended)
        } else if evidence.wide && evidence.short {
            Some(Self::Condensed)
        } else if evidence.wide {
            Some(Self::Extended)
        } else if evidence.short || evidence.single {
            Some(Self::Focused)
        } else {
            None
        }
    }
}

fn normalize(goal: &str) -> String {
    let mut result = String::new();
    let mut chars = goal.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ',' | '，'
                if result.ends_with(|p: char| p.is_ascii_digit())
                    && chars
                        .peek()
                        .is_some_and(|p| p.is_ascii_digit() || ('０'..='９').contains(p)) => {}
            '０'..='９' => result.push((b'0' + (c as u32 - '０' as u32) as u8) as char),
            '-' | '‑' | '–' | ' ' | '\t' => {
                if !result.ends_with(' ') {
                    result.push(' ');
                }
            }
            '.' if !chars.peek().is_some_and(char::is_ascii_digit) => result.push('。'),
            _ => result.push(c.to_ascii_lowercase()),
        }
    }
    result
}

fn word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

// Keep English phrases on word boundaries. Chinese classifiers and measure
// words can be adjacent to the task verb, its object or the item count.
fn any(text: &str, phrases: &str) -> bool {
    phrases.split('|').any(|p| {
        text.match_indices(p).any(|(i, _)| {
            !p.is_ascii() || (!text[..i].ends_with(word) && !text[i + p.len()..].starts_with(word))
        })
    })
}

fn ends(text: &str, phrases: &str) -> bool {
    phrases.split('|').any(|p| text.ends_with(p))
}

fn starts(text: &str, phrases: &str) -> bool {
    phrases.split('|').any(|p| text.starts_with(p))
}

#[derive(Default)]
struct Evidence {
    wide: bool,
    single: bool,
    short: bool,
    long: bool,
}

impl Evidence {
    fn scan(&mut self, clause: &str) {
        self.wide |= any(clause, "多源调研|多源核验|多来源|多个来源|多个独立来源|多家|多篇|多项|多个目标|多个文件|多个渠道|多平台|多维度|跨平台|\
            批量|逐一核对|交叉验证|交叉核验|交叉审阅|交叉核对|交叉比对|深入调研|深入研究|深入分析|深度调研|深度研究|深度分析|全面调研|系统综述|多轮|多阶段|\
            multi source|cross check|cross validate|cross reference|deep research|in depth|deep dive|systematic review|batch process|in bulk");
        self.single |= any(
            clause,
            "单项|单个文件|单个问题|单一来源|只核对一|仅核对一|只检查一|只改一|\
            single item|single file|single issue|single source|one fact",
        );
        self.short |= any(clause, "一句话|一段话|短文|短篇|短稿|短版|短报告|精简版|简短|简要概括|一句总结|一页纸|\
            short article|short report|short summary|short copy|short post|short draft|short note|short text|short blurb|short form|one sentence|one paragraph|one page|one line|brief summary|briefly");
        self.long |= any(
            clause,
            "长报告|长篇|长文|长稿|深度报告|详尽报告|完整白皮书|\
            long form|long report|detailed report|comprehensive report|full length",
        ) && !any(clause, "缩写|压缩|精简|缩短|summarize|summarise|condense");
        // Only inspect the intervening text for input/output cues. Avoid
        // rescanning a growing prefix for every number in a long brief.
        let mut previous = 0;
        let mut previous_size = 0;
        let mut chars = clause.char_indices().peekable();
        while let Some((i, c)) = chars.next() {
            let numeric = c.is_ascii_digit() || chinese(c);
            if !numeric && !c.is_ascii_alphabetic() {
                continue;
            }
            while chars
                .next_if(|&(_, next)| {
                    if numeric {
                        next.is_ascii_digit() || chinese(next)
                    } else {
                        next.is_ascii_alphabetic()
                    }
                })
                .is_some()
            {}
            let end = chars.peek().map_or(clause.len(), |(end, _)| *end);
            let Some(n) = count(&clause[i..end]) else {
                continue;
            };
            let before = clause[previous..i].trim_end();
            previous = end;
            let after = clause[end..].trim_start();
            if after.is_empty() || clause[..i].ends_with(word) || ends(before, ".|第") {
                continue;
            }
            let object = after.strip_prefix('个').unwrap_or(after).trim_start();
            let english = object
                .strip_prefix("independent ")
                .or_else(|| object.strip_prefix("different "))
                .unwrap_or(object);
            let unit = english.split(|c| !word(c)).next().unwrap_or("");
            let target = starts(after, "家|种|篇|份|项|条|组|本")
                || (after.starts_with('款') && !(1900..=2100).contains(&n))
                || starts(object, "来源|目标|文件|渠道|平台|竞品|站点|产品|对象|问题|事实|独立来源|不同来源")
                || (after.starts_with('个') && object.starts_with("模型"))
                || "sources papers providers competitors services sites models files products platforms reports items targets"
                    .split_ascii_whitespace().any(|v| unit == v);
            if target {
                self.wide |= n > 1;
                self.single |= n == 1 && any(before, "只|仅|单独|核对|核查|核验");
            }
            let words = (object.starts_with('词') && !object.starts_with("词典"))
                || matches!(unit, "word" | "words");
            if words
                || matches!(unit, "character" | "characters")
                || (object.starts_with('字') && !starts(object, "字节|字符集|字典|字段"))
            {
                self.output_size(n, words, clause[previous_size..i].trim_end(), after);
                previous_size = end;
            }
        }
    }

    fn output_size(&mut self, n: usize, words: bool, before: &str, after: &str) {
        // Scope bands describe a requested output, not an input document
        // length or an enforced limit. Leave intermediate lengths unlabelled.
        let output = ends(
            before,
            "写|输出|生成|改为|缩为|压缩为|至|成|用|至多|不超过| in| to| into|at most",
        );
        if !output
            && (any(
                before,
                "读|输入|原文|素材|把|将|提供|压缩|缩短|精简|read|input|summarize|summarise|given|condense",
            ) || ends(before, " of a| of the| from a| from the")
                || starts(after, "字原文|字素材|字材料|字资料|word input|word source"))
        {
            return;
        }
        let (short, long) = if words { (300, 1000) } else { (500, 1500) };
        let lower = ends(before, "至少|不少于|at least") || after.starts_with("字以上");
        let upper = ends(before, "至多|不超过|最多|at most|under") || after.starts_with("字以内");
        self.short |= n <= short && !lower;
        self.long |= n >= long && !upper;
    }
}

fn chinese(c: char) -> bool {
    "零一二两三四五六七八九十百千万几".contains(c)
}

fn count(token: &str) -> Option<usize> {
    match token {
        "two" | "three" | "four" | "five" | "six" | "seven" | "eight" | "nine" | "ten"
        | "several" | "multiple" | "many" | "几" => return Some(2),
        _ => {}
    }
    let (mut n, mut digit) = (0usize, 0usize);
    for c in token.chars() {
        let unit = match c {
            '十' => 10,
            '百' => 100,
            '千' => 1000,
            '万' => 10000,
            _ => {
                let d = c
                    .to_digit(10)
                    .map(|n| n as usize)
                    .or_else(|| "零一二三四五六七八九".chars().position(|v| v == c))
                    .or_else(|| (c == '两').then_some(2))?;
                digit = digit.checked_mul(10)?.checked_add(d)?;
                continue;
            }
        };
        n = n.checked_add(digit.max(1).checked_mul(unit)?)?;
        digit = 0;
    }
    n.checked_add(digit).filter(|n| *n > 0)
}

#[cfg(test)]
mod tests;
