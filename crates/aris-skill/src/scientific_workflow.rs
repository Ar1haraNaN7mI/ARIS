//! The required research skill is part of the binary as well as the distribution.
use crate::catalog::{SkillRecord, SkillSource};
use regex::Regex;
use std::{path::Path, sync::LazyLock};

pub const NAME: &str = "scientific-workflow";
pub const BODY: &str = include_str!(
    "../../../outer/bundled-skills/scientific-workflow/references/科研工作流提示词模板.md"
);
const MANIFEST: &str = include_str!("../../../outer/bundled-skills/scientific-workflow/SKILL.md");

pub(crate) fn record(bundled_root: &Path) -> SkillRecord {
    let path = bundled_root.join(NAME).join("SKILL.md");
    let mut record = crate::parse::parse_text(&path, SkillSource::Bundled, true, MANIFEST)
        .expect("valid embedded scientific workflow manifest");
    record.body = BODY.to_owned();
    record
}

/// Detect scientific commissions and peer messages. Generic research, reports,
/// code reviews and commercial investigations also exist outside this workflow.
pub fn matches(text: &str) -> bool {
    static ENGLISH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?ix)(?-u:\b)(?:
            scientific[-\s]workflow | scientific | scientists? | academia | academics? | scholarly |
            research\s+(?:papers?|proposals?|hypothes[ei]s|questions?|protocols?|methods?|grants?) |
            (?:empirical|clinical|experimental|observational)\s+(?:study|studies|trials?|research|design|protocol) |
            (?:design|run|replicate|reproduce)\s+(?:(?:a|an|the)\s+)?(?:controlled\s+)?experiments? |
            (?:literature|systematic|scoping|peer)[-\s]reviews? | meta[-\s]analys(?:is|es) |
            ablations? | hypothesis\s+test(?:s|ing)? | statistical\s+(?:power|significance) |
            randomi[sz]ed\s+(?:controlled\s+)?trials? | power\s+analys(?:is|es) |
            experimental\s+(?:results?|data|controls?) | p[-\s]values? | confidence\s+intervals? |
            manuscripts? | dissertations? | thes(?:is|es) | arxiv | pubmed | preprints?
        )(?-u:\b)").expect("valid research intent pattern")
    });
    const CHINESE: &[&str] = &[
        "科研",
        "科学家",
        "科学研究",
        "科学问题",
        "基础研究",
        "研究设计",
        "学术",
        "论文",
        "文献",
        "综述研究",
        "研究假设",
        "研究问题",
        "研究方法",
        "研究课题",
        "课题申报",
        "开题报告",
        "同行评审",
        "期刊投稿",
        "学位答辩",
        "消融",
        "实验设计",
        "设计实验",
        "实验方案",
        "做实验",
        "实验记录",
        "实验复现",
        "实验结果",
        "实验数据",
        "对照实验",
        "对照组",
        "实验组",
        "复现实验",
        "科学实验",
        "实验假设",
        "基线实验",
        "复现研究",
        "置信区间",
        "统计功效",
        "显著性检验",
        "假设检验",
        "随机对照",
        "队列研究",
        "回顾性研究",
        "因果推断",
        "荟萃分析",
        "研究生课题",
        "研究生导师",
    ];
    CHINESE.iter().any(|term| text.contains(term)) || ENGLISH.is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn includes_the_exact_supplied_document() {
        assert_eq!(
            hex::encode(Sha256::digest(BODY.as_bytes())),
            "31dfab23887feed5261a6c1e8474df213223a1ebe4df62fc5214439de0cdcec0"
        );
    }

    #[test]
    fn routes_scientific_intent_without_routing_generic_business_research() {
        for message in [
            "请评估消融设置",
            "对齐本轮研究假设",
            "Review the RCT in this manuscript",
            "A literature review",
            "run a controlled experiment",
            "use scientific-workflow",
            "Estimate the sample size for a randomized controlled trial",
            "帮我在PubMed上检索",
        ] {
            assert!(matches(message), "{message}");
        }
        for message in [
            "调研三家中转站的价格",
            "Research the market and write sales copy",
            "给客户写一份报告",
            "帮我给旅行公众号投稿",
            "Review the pull request",
            "Fix experimental flags in the CLI",
        ] {
            assert!(!matches(message), "{message}");
        }
    }
}
