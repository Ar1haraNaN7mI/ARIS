//! Dual-format skill discovery: OpenAI SKILL.md + DeepSeek/aris skills.

mod catalog;
mod meta;
mod parse;
pub mod router;
pub mod scientific_workflow;
mod tools;

pub use catalog::{
    SkillCatalog, SkillLoadEvent, SkillLoadStatus, SkillRecord, SkillResources, SkillSource,
    SkillSummary,
};
pub use meta::{auto_tag_and_examples, SkillMeta};
pub use parse::{parse_installable_skill, parse_skill_file};
pub use router::{prompt_topk_section, rank_skills, RankedSkill};
pub use tools::{register_skill_tools, register_skill_tools_with_weights, LearnWeightProvider};
pub mod activation;
