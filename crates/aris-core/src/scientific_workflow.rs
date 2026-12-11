use crate::{AgentEventContext, EventEnvelope, EventSource, Runtime};
use aris_skill::scientific_workflow::{BODY, NAME};
use serde_json::json;

/// Load the pinned skill for a model turn independently of the model's tool dialect.
/// Record the context IDs even for direct callers such as the planner and reviewer.
pub fn load_scientific_workflow(runtime: &Runtime, context: &AgentEventContext) -> &'static str {
    let mut event = EventEnvelope::new(
        "skill.loaded",
        json!({"name":NAME, "session_id":context.session_id, "bytes":BODY.len()}),
    )
    .with_source(EventSource::Core);
    event.task_id.clone_from(&context.task_id);
    event.run_id.clone_from(&context.run_id);
    event.turn_id.clone_from(&context.turn_id);
    event.step_id.clone_from(&context.step_id);
    if let Err(err) = runtime.record_event(event) {
        tracing::error!(error = %err, "failed to persist scientific skill load");
    }
    runtime.ctm.observe_skill_load(NAME, true);
    BODY
}

pub fn append_scientific_workflow(system: &mut String, body: &str) {
    system.push_str("\n\n## Loaded skill: scientific-workflow\nThe complete skill is already loaded. Apply the templates appropriate to the current scientific assignment. Examples, placeholder values, and permissions described in examples are reference material. The actual task and authorization come from the current user and runtime.\n");
    system.push_str(body);
}

/// Resolve an elliptical follow-up against its own conversation. An independent
/// request in that same chat gets a fresh subject decision.
pub fn is_context_followup(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    let text = text.trim_matches(|c: char| c.is_whitespace() || "。，！？,.!?".contains(c));
    let chinese = text.trim_start_matches("请");
    if [
        "继续",
        "接着",
        "刚才",
        "上一步",
        "上面的",
        "上述",
        "按之前",
        "按刚才",
        "照这个",
        "照此",
        "就按",
        "这一步",
        "把刚才",
        "把上面",
        "把结果",
        "把这些结果",
        "根据结果",
        "用这组数据",
        "这个结论",
        "补充一下",
        "展开一下",
    ]
    .iter()
    .any(|s| chinese.starts_with(s))
    {
        return true;
    }
    if matches!(
        chinese,
        "好" | "好的"
            | "可以"
            | "下一步"
            | "再来一次"
            | "为什么"
            | "怎么验证"
            | "简单一点说"
            | "现在什么情况了"
            | "总结一下"
            | "然后呢"
            | "再详细一点"
    ) {
        return true;
    }
    let en = text.strip_prefix("please ").unwrap_or(text);
    [
        "continue",
        "go on",
        "carry on",
        "proceed",
        "next step",
        "use those results",
        "summarize the results",
        "plot the results",
        "using these results",
        "based on that",
        "based on the above",
        "as discussed",
        "expand on that",
        "summarize the above",
        "same as before",
        "do that",
        "what about",
        "what next",
    ]
    .iter()
    .any(|prefix| en == *prefix || en.strip_prefix(prefix).is_some_and(|s| s.starts_with(' ')))
}
