//! Settings and conversation management for the authenticated control plane.
//! Read responses deliberately whitelist runtime metadata, never credentials.

use crate::app_server::{resolve_session, RpcFailure, SessionTurnGuard};
use anyhow::{Context, Result};
use aris_core::{
    EventStore, McpTransport, Runtime, Session, SessionEvent, SettingsPatch, TaskState,
};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;

type RpcResult = std::result::Result<Value, RpcFailure>;

pub(crate) fn dispatch(runtime: &Arc<Runtime>, method: &str, params: &Value) -> Option<RpcResult> {
    Some(match method {
        "settings/get" => snapshot(runtime).map_err(internal),
        "settings/update" => update_settings(runtime, params),
        "projectMemory/list" => project_memory_snapshot(runtime),
        "projectMemory/setRecallPolicy" => set_recall_policy(runtime, params),
        "projectMemory/previewRecall" => preview_recall(runtime, params),
        "projectMemory/attention" => memory_attention(runtime, params),
        "projectMemory/inbox" => aris_core::synthesis::impact::review_inbox(runtime)
            .map_err(internal)
            .and_then(|report| serde_json::to_value(report).map_err(internal)),
        "projectMemory/updates" => aris_core::synthesis::impact::memory_updates(runtime)
            .map_err(internal)
            .and_then(|report| serde_json::to_value(report).map_err(internal)),
        "projectMemory/sync" => aris_core::memory_sync::snapshot(runtime)
            .map_err(internal)
            .and_then(|report| serde_json::to_value(report).map_err(internal)),
        "projectMemory/reviewCheck" => serde_json::from_value(params.clone())
            .map_err(|_| RpcFailure::invalid_params("请提供记忆版本、保存和复核时间及建议编号"))
            .and_then(|request| aris_core::memory_sync::resolve_check(runtime, request).map_err(internal))
            .and_then(|resolved| serde_json::to_value(resolved).map_err(internal)),
        "projectMemory/reviewBatches" => serde_json::from_value(params.clone())
            .map_err(|_| RpcFailure::invalid_params("请提供记忆版本、保存和复核时间及交付建议编号"))
            .and_then(|pointer| aris_core::synthesis::impact::queue::review_batches(runtime, &pointer).map_err(internal))
            .and_then(|history| serde_json::to_value(history).map_err(internal)),
        "projectMemory/reviewDelivery" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Selection {
                pointer: aris_core::memory_sync::CheckRequest,
                batch_id: String,
            }
            serde_json::from_value::<Selection>(params.clone())
                .map_err(|_| RpcFailure::invalid_params("请提供原交付建议和批次编号"))
                .and_then(|selection| aris_core::synthesis::impact::queue::review_delivery(runtime, &selection.pointer, &selection.batch_id).map_err(internal))
                .and_then(|delivery| serde_json::to_value(delivery).map_err(internal))
        }
        "projectMemory/reviewPlan" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Selection {
                accepted: Vec<aris_core::memory_sync::AcceptedReview>,
            }
            serde_json::from_value::<Selection>(params.clone())
                .map_err(|_| RpcFailure::invalid_params("请选择已采纳的复核建议"))
                .and_then(|selection| aris_core::memory_sync::review_plan(runtime, &selection.accepted).map_err(internal))
                .and_then(|plan| serde_json::to_value(plan).map_err(internal))
        }
        "projectMemory/decideReview" => serde_json::from_value(params.clone())
            .map_err(|_| RpcFailure::invalid_params("请提供原建议、处理序号和处理状态"))
            .and_then(|request| aris_core::memory_sync::decide_review(runtime, request,
                aris_core::memory_sync::DecisionVia::Panel).map_err(internal))
            .map(|decision| json!({"workspace":runtime.workspace_root,"decision":decision})),
        "projectMemory/setSync" => serde_json::from_value(params.clone())
            .map_err(|_| RpcFailure::invalid_params("请提供当前设置版本、复核模型、预算和记忆列表"))
            .and_then(|selection| aris_core::memory_sync::configure(runtime, selection).map_err(internal))
            .and_then(|report| serde_json::to_value(report).map_err(internal)),
        "projectMemory/proposals" | "projectMemory/propose" | "projectMemory/mergeProposal" | "projectMemory/discardProposal"
        | "projectMemory/previewProposals" | "projectMemory/mergeProposals" => memory_proposals(runtime,method,params),
        "projectMemory/branches" | "projectMemory/branchProgress" | "projectMemory/branchSchedule" | "projectMemory/previewBranch" | "projectMemory/mergeBranch" =>
            memory_branches(runtime, method, params),
        "projectMemory/history" => project_memory_history(runtime,params),
        "projectMemory/setVersionLabels" => set_version_labels(runtime, params),
        "projectMemory/milestones" | "projectMemory/createMilestone" | "projectMemory/previewMilestone"
        | "projectMemory/restoreMilestone" | "projectMemory/removeMilestone"
        | "projectMemory/previewSuggestion" | "projectMemory/acceptSuggestion"
        | "projectMemory/dismissSuggestion" => memory_milestones(runtime, method, params),
        "projectMemory/delivery" => memory_delivery(runtime, params),
        "projectMemory/deliveries" => required_string(params,"id").and_then(|id|{
            let report = aris_core::synthesis::impact::memory_impact(runtime,id).map_err(internal)?;
            serde_json::to_value(report).map_err(internal)
        }),
        "projectMemory/impact" => required_string(params, "id").and_then(|id| {
            let report = runtime.project_memory.impact(
                id, &runtime.sessions, &runtime.workspace_outer,
            ).map_err(internal)?;
            serde_json::to_value(report).map_err(internal)
        }),
        "projectMemory/resolveReferences" => memory_references(runtime,params),
        "projectMemory/rollback" => restore_project_memory(runtime,params),
        "projectMemory/purge" => purge_project_memory(runtime,params),
        "projectMemory/dismiss" => required_string(params,"id").and_then(|id| {
            runtime.project_memory.dismiss(id).map_err(internal)?;
            project_memory_snapshot(runtime)
        }),
        "projectMemory/save" => save_project_memory(runtime, params),
        "projectMemory/saveCollaboration" => save_collaboration_memory(runtime, params),
        "projectMemory/delete" => delete_project_memory(runtime, params),
        "memory/list" => {
            let state = runtime.learn.list();
            Ok(
                json!({"total":state.episodes.len(),"feedback_total":state.feedback.len(),
                "delivery_ratings":aris_core::model_evidence::feedback::history(runtime).ok().map(|rows| rows.len()),
                "memories":state.episodes,"feedback":state.feedback,"experiment_total":state.experiments.len(),
                "experiments":state.experiments,"proposals":state.proposals}),
            )
        }
        "memory/experiments/recall" => required_string(params, "problem")
            .map(|problem| json!({"experiments":runtime.learn.recall_experiments(problem)})),
        "memory/experiments/evaluate" => {
            serde_json::from_value::<aris_core::sim::ExternalEvaluation>(params.clone())
                .map_err(|e| RpcFailure::invalid_params(e.to_string()))
                .and_then(|entry| {
                    entry
                        .into_experiment()
                        .map_err(|e| RpcFailure::invalid_params(e.to_string()))
                })
                .and_then(|entry| {
                    let id = entry.id.clone();
                    let problem = entry.problem.clone();
                    runtime
                        .learn
                        .record_experiment(entry)
                        .map(|recorded| json!({"id":id,"problem":problem,"recorded":recorded}))
                        .map_err(internal)
                })
        }
        "memory/experiments/grade" => crate::sim_optimizer::grade(runtime, params)
            .map_err(|e| RpcFailure::invalid_params(e.to_string())),
        "memory/delete" => delete_memory(runtime, params),
        "memory/clear" => {
            aris_core::workflow_reviewer::clear_memory(runtime)
                .map_err(internal).map(|before| {
                clear_memory_prompt(runtime);
                json!({"deleted_episodes":before.episodes.len(),"deleted_feedback":before.feedback.len(),"deleted_experiments":before.experiments.len()})
            })
        }
        "sessions/archive" | "sessions/unarchive" | "sessions/delete" | "sessions/rename" => {
            mutate_session(runtime, method, params)
        }
        "sessions/archive_all" | "sessions/delete_all" => mutate_all(runtime, method, params),
        "sessions/export" => export_sessions(runtime, params),
        _ => return None,
    })
}

fn internal(error: impl std::fmt::Display) -> RpcFailure {
    RpcFailure::internal(error.to_string())
}

fn project_memory_snapshot(runtime: &Runtime) -> RpcResult {
    let (entries, review, policy) = match runtime.project_memory.policy_snapshot() {
        Ok((entries, review, policy)) => (entries, review, Some(policy)),
        Err(_) => {
            // Preserve the original notes for editing. Never synthesize an
            // empty revision or make a damaged policy look like defaults.
            let (entries, review) = runtime.project_memory.review_snapshot().map_err(internal)?;
            (entries, review, None)
        }
    };
    let counts = runtime.project_memory.proposal_counts().map_err(internal)?;
    let (inject, generate) = runtime.memory_access();
    let mut snapshot = json!({"workspace":runtime.workspace_root,"entries":entries,"review":review,
        "inject":inject,"generate":generate,"proposal_counts":counts});
    if let Some(policy) = policy {
        snapshot["recall_policy"] = serde_json::to_value(policy).map_err(internal)?;
    } else {
        snapshot["recall_policy_unavailable"] = json!(true);
    }
    Ok(snapshot)
}

fn set_recall_policy(runtime: &Runtime, params: &Value) -> RpcResult {
    use aris_core::project_memory::RecallChange;

    let invalid = || RpcFailure::invalid_params("请提供当前项目、策略版本和完整的使用方式或淡出天数");
    let Value::Object(mut fields) = params.clone() else {
        return Err(invalid());
    };
    let Some(Value::String(workspace)) = fields.remove("workspace") else {
        return Err(invalid());
    };
    if runtime.workspace_root.to_str() != Some(workspace.as_str()) {
        return Err(RpcFailure::invalid_params("项目已切换，请刷新当前工作区。"));
    }
    let Some(Value::String(revision)) = fields.remove("revision") else {
        return Err(invalid());
    };
    if revision.trim().is_empty()
        || revision.trim() != revision
        || fields.get("mode").is_some_and(|value| !value.is_string())
    {
        return Err(invalid());
    }
    let change: RecallChange =
        serde_json::from_value(Value::Object(fields)).map_err(|_| invalid())?;
    if let RecallChange::Mode { id, .. } = &change {
        if id.trim().is_empty() || id.trim() != id {
            return Err(invalid());
        }
    }
    runtime
        .project_memory
        .set_recall_policy(&revision, change)
        .map_err(|error| RpcFailure::invalid_params(error.to_string()))?;
    match project_memory_snapshot(runtime) {
        Ok(view) if view.get("recall_policy").is_some() => Ok(view),
        _ => Err(RpcFailure::internal(
            "设置已保存，读取最新状态失败。请刷新项目记忆查看。",
        )),
    }
}

fn preview_recall(runtime: &Runtime, params: &Value) -> RpcResult {
    use crate::project_command::recall::Target;

    let Value::Object(mut fields) = params.clone() else {
        return Err(RpcFailure::invalid_params("请提供项目和准备发送的消息"));
    };
    let Some(Value::String(workspace)) = fields.remove("workspace") else {
        return Err(RpcFailure::invalid_params("请指定当前项目"));
    };
    if runtime.workspace_root.to_str() != Some(workspace.as_str()) {
        return Err(RpcFailure::invalid_params("项目已切换，请刷新当前工作区。"));
    }
    let Some(Value::String(query)) = fields.remove("query") else {
        return Err(RpcFailure::invalid_params("请输入准备发送的消息"));
    };
    if fields.values().any(Value::is_null) {
        return Err(RpcFailure::invalid_params("请使用完整的团队、智能体或会话 ID"));
    }
    let target: Target = serde_json::from_value(Value::Object(fields))
        .map_err(|_| RpcFailure::invalid_params("请核对团队、智能体和会话 ID"))?;
    // The desktop already has the active session. A stale lane must never
    // silently preview a replacement session, even when reading is disabled.
    if target.agent_id.is_some() && target.session_id.is_none() {
        return Err(RpcFailure::invalid_params("请指定智能体当前的会话 ID"));
    }
    let view = target
        .preview(runtime, &query)
        .map_err(|error| RpcFailure::invalid_params(error.to_string()))?;
    serde_json::to_value(view).map_err(internal)
}

fn memory_attention(runtime: &Runtime, params: &Value) -> RpcResult {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        workspace: String,
        #[serde(default)]
        include_updates: bool,
    }
    let request: Request = serde_json::from_value(params.clone())
        .map_err(|_| RpcFailure::invalid_params("请指定当前工作区和是否核对会话更新"))?;
    if runtime.workspace_root.to_str() != Some(request.workspace.as_str()) {
        return Err(RpcFailure::invalid_params("项目已切换，请刷新当前工作区。"));
    }
    let view = aris_core::memory_sync::attention(runtime, request.include_updates)
        .map_err(|_| RpcFailure::internal("项目记忆索引暂时无法读取，请稍后刷新。".to_string()))?;
    let mut result = serde_json::to_value(view).map_err(internal)?;
    // The sidebar always probes before expanding memory changes. Include
    // only pending coordinates on that first request, even without notes.
    // A damaged thread store must not obscure the memory counters.
    if !request.include_updates {
        result["result_inbox"] =
            aris_core::tunnel::result_threads::inbox(runtime).unwrap_or_else(|_| {
                json!({"workspace":request.workspace, "enabled":true,
                "incomplete":true, "items":[]})
            });
    }
    Ok(result)
}

fn branch_workspace<'a>(
    runtime: &Runtime,
    params: &'a Value,
) -> std::result::Result<&'a str, RpcFailure> {
    let workspace = required_string(params, "workspace")?;
    if runtime.workspace_root.to_str() != Some(workspace) {
        return Err(RpcFailure::invalid_params("项目已切换，请刷新当前工作区。"));
    }
    Ok(workspace)
}

fn memory_branches(runtime: &Runtime, method: &str, params: &Value) -> RpcResult {
    use aris_core::project_memory::Actor;
    let invalid = || RpcFailure::invalid_params("请核对项目、方案分支和合并确认信息。");
    let fields = params.as_object().ok_or_else(invalid)?;
    let workspace = branch_workspace(runtime, params)?;
    let store = &runtime.project_memory;
    match method {
        "projectMemory/branches" if fields.len() == 1 => {
            let branches = store.branches().map_err(internal)?;
            let mut response = json!({"workspace":workspace,"branches":branches});
            let (tasks, incomplete) = aris_core::project_memory::branch_tasks::list(runtime)
                .unwrap_or_else(|_| (vec![],true));
            if !tasks.is_empty() { response["tasks"] = json!(tasks); }
            if incomplete { response["tasks_incomplete"] = json!(true); }
            Ok(response)
        }
        "projectMemory/branchProgress" | "projectMemory/branchSchedule" if fields.len() == 4 ||
            (method == "projectMemory/branchSchedule" && fields.len() == 5 && fields.contains_key("profile_id")) => {
            use aris_core::project_memory::branch_tasks::{inspect, Target};
            let team_id = required_string(params,"team_id")?;
            let name = required_string(params,"branch")?;
            let rows = params["notes"].as_array().ok_or_else(invalid)?;
            if !rows.iter().all(Value::is_object) { return Err(invalid()); }
            let notes: Vec<Target> = serde_json::from_value(params["notes"].clone()).map_err(|_| invalid())?;
            if method == "projectMemory/branchSchedule" {
                let controller = fields.contains_key("profile_id").then(|| required_string(params,"profile_id")).transpose()?;
                return crate::team_planner::branch_schedule::preview(runtime,team_id,name,&notes,controller)
                    .map_err(|e| RpcFailure::invalid_params(e.to_string()));
            }
            let (_,progress) = inspect(runtime,team_id,Some((name,&notes)))
                .map_err(|_| RpcFailure::invalid_params("无法核对本项目的起草任务与记忆范围，请刷新会话。"))?;
            serde_json::to_value(progress).map_err(internal)
        }
        "projectMemory/previewBranch" if fields.len() == 2 => {
            let name = required_string(params, "name")?;
            let preview = store.preview_branch(name).map_err(internal)?;
            Ok(json!({"workspace":workspace,"preview":preview}))
        }
        "projectMemory/mergeBranch" if fields.len() == 5 && params["confirm"] == true => {
            let name = required_string(params, "name")?;
            let guard = required_string(params, "guard")?;
            let entries = crate::project_command::branches::resolutions(&params["entries"])
                .map_err(|e| RpcFailure::invalid_params(e.to_string()))?;
            let commit = store
                .merge_branch(name, guard, entries, Actor::user("panel"))
                .map_err(internal)?;
            let mut result = project_memory_snapshot(runtime)
                .map_err(|_| RpcFailure::internal("分支已合并，请刷新项目记忆查看最新内容。"))?;
            result["branch"] = json!(commit);
            Ok(result)
        }
        _ => Err(invalid()),
    }
}

fn memory_proposals(runtime: &Runtime, method: &str, params: &Value) -> RpcResult {
    use aris_core::project_memory::Actor;
    let store = &runtime.project_memory;
    let actor = Actor::user("panel");
    let id = required_string(params, "id")?;
    let view = match method {
        "projectMemory/proposals" if params.get("proposal_id").is_some() => {
            store.proposal_by_id(id, required_string(params, "proposal_id")?)
        }
        "projectMemory/proposals" => store.proposals(id),
        "projectMemory/previewProposals" => {
            let selection = serde_json::from_value(params.clone())
                .map_err(|_| RpcFailure::invalid_params("请选择记忆、方案编号和稿次"))?;
            let preview = store.preview_proposals(&selection).map_err(internal)?;
            let mut result = serde_json::to_value(preview).map_err(internal)?;
            result["workspace"] = json!(runtime.workspace_root);
            return Ok(result);
        }
        "projectMemory/mergeProposals" if params["confirm"] == true => {
            let mut input = params.clone();
            let fields = input.as_object_mut().unwrap();
            fields.remove("confirm");
            let title = required_string(params, "title")?.to_owned();
            let content = required_string(params, "content")?.to_owned();
            fields.remove("title");
            fields.remove("content");
            let selection = serde_json::from_value(input)
                .map_err(|_| RpcFailure::invalid_params("请选择记忆、方案编号和稿次"))?;
            let entry = store
                .merge_proposals(selection, title, content, actor)
                .map_err(internal)?;
            let mut result = project_memory_snapshot(runtime)?;
            result["entry"] = json!(entry);
            return Ok(result);
        }
        "projectMemory/propose" => {
            let mut raw = params.clone();
            // New panels bind every edit to a project, even when the existing
            // branch is unchanged. Legacy requests omit both fields.
            if params.get("workspace").is_some() || params.get("branch").is_some() {
                branch_workspace(runtime, params)?;
                let fields = raw
                    .as_object_mut()
                    .ok_or_else(|| RpcFailure::invalid_params("请提供完整方案。"))?;
                fields.remove("workspace");
                fields.remove("branch");
            }
            let branch = if let Some(value) = params.get("branch") {
                let name = value
                    .as_str()
                    .filter(|s| s.is_empty() || !s.trim().is_empty())
                    .ok_or_else(|| {
                        RpcFailure::invalid_params("请选择分支名称，移出分支时传空字符串。")
                    })?;
                Some(name)
            } else {
                None
            };
            let input = serde_json::from_value(raw)
                .map_err(|_| RpcFailure::invalid_params("请提供记忆版本、方案名、标题和正文"))?;
            store.propose_in_branch(input, actor, branch)
        }
        "projectMemory/discardProposal" if params["confirm"] == true => {
            let version = params["version"]
                .as_u64()
                .filter(|v| *v > 0)
                .ok_or_else(|| RpcFailure::invalid_params("请选择要放弃的方案版本"))?;
            store.discard_proposal(id, required_string(params, "proposal_id")?, version, actor)
        }
        "projectMemory/mergeProposal" if params["confirm"] == true => {
            let mut input = params.clone();
            input.as_object_mut().unwrap().remove("confirm");
            let input = serde_json::from_value(input).map_err(|_| {
                RpcFailure::invalid_params("请提供记忆和方案版本、合并后的标题和正文")
            })?;
            let entry = store.merge_proposal(input, actor).map_err(internal)?;
            let mut snapshot = project_memory_snapshot(runtime)?;
            snapshot["entry"] = json!(entry);
            return Ok(snapshot);
        }
        _ => return Err(RpcFailure::invalid_params("请先确认合并或放弃方案")),
    }
    .map_err(internal)?;
    let mut result = serde_json::to_value(view).map_err(internal)?;
    result["workspace"] = json!(runtime.workspace_root);
    Ok(result)
}

fn memory_references(runtime: &Runtime, params: &Value) -> RpcResult {
    let keys: Vec<aris_core::project_memory::ReferenceKey> =
        serde_json::from_value(params["references"].clone())
            .map_err(|_| RpcFailure::invalid_params("请提供记忆 ID 和原始更新时间"))?;
    let references = runtime
        .project_memory
        .resolve_references(&keys)
        .map_err(internal)?;
    Ok(json!({"workspace":runtime.workspace_root,"references":references}))
}

fn memory_delivery(runtime: &Runtime, params: &Value) -> RpcResult {
    let version = params["version"]
        .as_u64()
        .filter(|&v| v > 0)
        .ok_or_else(|| RpcFailure::invalid_params("请指定原始记忆版本"))?;
    aris_core::synthesis::memory_delivery(
        runtime,
        required_string(params, "id")?,
        version,
        required_string(params, "team_id")?,
        required_string(params, "agent_id")?,
        required_string(params, "session_id")?,
        required_string(params, "turn_id")?,
    )
    .map_err(internal)
}

fn project_memory_history(runtime: &Runtime, params: &Value) -> RpcResult {
    if params.get("workspace").is_some() {
        branch_workspace(runtime, params)?;
    }
    let id = if params.get("id").is_some() {
        Some(required_string(params, "id")?)
    } else {
        None
    };
    let include_metadata = params.get("references_only").is_none();
    let (versions, unavailable) = if id.is_none() && include_metadata {
        runtime.project_memory.timeline().map_err(internal)?
    } else {
        (runtime.project_memory.history(id).map_err(internal)?, 0)
    };
    // Chat references never need private workflow notes. Keep version
    // browsing and rollback available even if the optional ledger is damaged.
    let mut result = json!({"workspace":runtime.workspace_root,"versions":versions});
    if unavailable > 0 {
        result["unavailable_entries"] = json!(unavailable);
    }
    if include_metadata {
        if let Ok(policy) = crate::project_command::history_policy::for_versions(
            &runtime.project_memory, &versions,
        ) {
            result["recall_policy"] = json!(policy);
        }
        result["labels_supported"] = json!(true);
        match runtime.project_memory.version_labels(&versions) {
            Ok(index) => {
                if !index.labels.is_empty() {
                    result["version_labels"] = json!(index.labels);
                }
                if !index.labels_unavailable.is_empty() {
                    result["labels_unavailable"] = json!(index.labels_unavailable);
                }
            }
            Err(_) => {
                // Keep the committed timeline readable. An unavailable index
                // must not look like an empty label set to a concurrent editor.
                let ids: std::collections::BTreeSet<_> =
                    versions.iter().map(|v| &v.entry.id).collect();
                if !ids.is_empty() {
                    result["labels_unavailable"] = json!(ids);
                }
            }
        }
        match aris_core::memory_sync::decisions_for_versions(runtime, &versions) {
            Ok(logs) if !logs.is_empty() => result["decisions"] = json!(logs),
            Ok(_) => {}
            Err(_) => result["decisions_unavailable"] = json!(true),
        }
    }
    Ok(result)
}

// A user annotation on one exact revision. Agent permissions and automatic
// memory generation do not govern this authenticated panel operation.
fn set_version_labels(runtime: &Runtime, params: &Value) -> RpcResult {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        workspace: String,
        id: String,
        version: u64,
        updated_at: String,
        expected: Vec<String>,
        labels: Vec<String>,
    }
    let invalid =
        || RpcFailure::invalid_params("请提供项目、记忆编号、版本、保存时间、原标签和新标签。");
    let request: Request = serde_json::from_value(params.clone()).map_err(|_| invalid())?;
    if !params.is_object()
        || request.id.trim().is_empty()
        || request.version == 0
        || request.updated_at.trim().is_empty()
    {
        return Err(invalid());
    }
    if runtime.workspace_root.to_str() != Some(request.workspace.as_str()) {
        return Err(RpcFailure::invalid_params("项目已切换，请刷新当前工作区。"));
    }
    let version_label = runtime
        .project_memory
        .set_version_labels(
            &request.id,
            request.version,
            &request.updated_at,
            &request.expected,
            &request.labels,
        )
        .map_err(internal)?;
    Ok(json!({"workspace":runtime.workspace_root,"version_label":version_label}))
}

// Milestones are private panel metadata. Only a preview resolves the selected
// versions. In particular, a restore accepts no client-supplied text or actor.
fn memory_milestones(runtime: &Runtime, method: &str, params: &Value) -> RpcResult {
    use aris_core::project_memory::{Actor, MilestonePick};

    let invalid = || RpcFailure::invalid_params("请核对当前项目、记忆快照和所选版本。");
    let fields = params.as_object().ok_or_else(invalid)?;
    let workspace = required_string(params, "workspace")?;
    if runtime.workspace_root.to_str() != Some(workspace) {
        return Err(RpcFailure::invalid_params("项目已切换，请刷新当前工作区。"));
    }
    let store = &runtime.project_memory;
    match method {
        "projectMemory/milestones" if fields.len() == 1 => {
            let milestones = store.milestones().map_err(internal)?;
            let mut result = json!({"workspace":workspace,"milestones":milestones});
            // Keep saved snapshots accessible if the reviewer's list is damaged.
            match store.milestone_suggestions() {
                Ok(rows) if !rows.is_empty() => result["suggestions"] = json!(rows),
                Ok(_) => {}
                Err(_) => result["suggestions_unavailable"] = json!(true),
            }
            Ok(result)
        }
        "projectMemory/previewSuggestion" if fields.len() == 2 => {
            let id = required_string(params, "id")?;
            let preview = store.preview_suggestion(id).map_err(internal)?;
            Ok(json!({"workspace":workspace,"preview":preview}))
        }
        "projectMemory/acceptSuggestion" if fields.len() == 4 => {
            let id = required_string(params, "id")?;
            let guard = required_string(params, "guard")?;
            let name = required_string(params, "name")?;
            let milestone = store.accept_suggestion(id, guard, name).map_err(internal)?;
            Ok(json!({"workspace":workspace,"milestone":milestone}))
        }
        "projectMemory/dismissSuggestion" if fields.len() == 2 => {
            let id = required_string(params, "id")?;
            store.dismiss_suggestion(id).map_err(internal)?;
            Ok(json!({"workspace":workspace,"id":id}))
        }
        "projectMemory/createMilestone" if fields.len() == 3 => {
            let name = required_string(params, "name")?;
            let selected = params["entries"]
                .as_array()
                .filter(|items| !items.is_empty())
                .ok_or_else(invalid)?;
            let mut entries = Vec::with_capacity(selected.len());
            for item in selected {
                if !item.as_object().is_some_and(|pick| pick.len() == 2) {
                    return Err(invalid());
                }
                entries.push(MilestonePick {
                    id: required_string(item, "id")?.to_owned(),
                    updated_at: required_string(item, "updated_at")?
                        .parse()
                        .map_err(|_| invalid())?,
                });
            }
            let milestone = store.create_milestone(name, &entries).map_err(internal)?;
            Ok(json!({"workspace":workspace,"milestone":milestone}))
        }
        "projectMemory/previewMilestone" if fields.len() == 2 => {
            let id = required_string(params, "id")?;
            let preview = store.preview_milestone(id).map_err(internal)?;
            Ok(json!({"workspace":workspace,"preview":preview}))
        }
        "projectMemory/restoreMilestone" if fields.len() == 3 => {
            let id = required_string(params, "id")?;
            let guard = required_string(params, "guard")?;
            let restored = store
                .restore_milestone(id, guard, Actor::user("panel"))
                .map_err(internal)?;
            let mut snapshot = project_memory_snapshot(runtime)
                .map_err(|_| RpcFailure::internal("快照已恢复，请刷新项目记忆查看最新内容。"))?;
            snapshot["restored"] = json!(restored);
            Ok(snapshot)
        }
        "projectMemory/removeMilestone" if fields.len() == 2 => {
            let id = required_string(params, "id")?;
            store.remove_milestone(id).map_err(internal)?;
            Ok(json!({"workspace":workspace,"id":id}))
        }
        _ => Err(invalid()),
    }
}

fn restore_project_memory(runtime: &Runtime, params: &Value) -> RpcResult {
    if params.get("workspace").is_some() {
        branch_workspace(runtime, params)?;
    }
    let id = required_string(params, "id")?;
    let updated_at = required_string(params, "updated_at")?;
    let version = params["version"]
        .as_u64()
        .filter(|v| *v > 0)
        .ok_or_else(|| RpcFailure::invalid_params("请选择完整的历史版本号"))?;
    let entry = runtime
        .project_memory
        .rollback(
            id,
            version,
            updated_at,
            aris_core::project_memory::Actor::user("panel"),
        )
        .map_err(internal)?;
    let mut snapshot = project_memory_snapshot(runtime).map_err(|_| {
        RpcFailure::internal("已完成回滚，最新列表暂时无法读取。请刷新项目记忆。")
    })?;
    snapshot["entry"] = json!(entry);
    Ok(snapshot)
}

fn purge_project_memory(runtime: &Runtime, params: &Value) -> RpcResult {
    let id = required_string(params, "id")?;
    let updated_at = required_string(params, "updated_at")?;
    if params["confirm"] != true {
        return Err(RpcFailure::invalid_params(
            "永久清除已删除记忆的全部版本需要确认",
        ));
    }
    runtime
        .project_memory
        .purge(id, updated_at)
        .map_err(internal)?;
    project_memory_snapshot(runtime)
}

fn save_collaboration_memory(runtime: &Runtime, params: &Value) -> RpcResult {
    let entry = runtime
        .save_collaboration_memory(
            required_string(params, "team_id")?,
            required_string(params, "tunnel_id")?,
            required_string(params, "message_id")?,
            required_string(params, "title")?,
        )
        .map_err(internal)?;
    Ok(json!({"entry":entry}))
}

fn save_project_memory(runtime: &Runtime, params: &Value) -> RpcResult {
    let title = required_string(params, "title")?;
    let content = required_string(params, "content")?;
    let version = aris_core::project_memory::version(params).map_err(internal)?;
    let entry = runtime
        .project_memory
        .save(title, content, version)
        .map_err(internal)?;
    Ok(json!({"entry":entry}))
}

fn delete_project_memory(runtime: &Runtime, params: &Value) -> RpcResult {
    let id = required_string(params, "id")?;
    let updated = required_string(params, "updated_at")?;
    runtime
        .project_memory
        .delete(id, updated)
        .map_err(internal)?;
    Ok(json!({"ok":true}))
}

fn required_string<'a>(params: &'a Value, key: &str) -> std::result::Result<&'a str, RpcFailure> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| RpcFailure::invalid_params(format!("{key} must be a nonempty string")))
}

fn update_settings(runtime: &Runtime, params: &Value) -> RpcResult {
    let patch = params
        .get("patch")
        .filter(|value| value.is_object())
        .ok_or_else(|| RpcFailure::invalid_params("patch must be an object"))?;
    let patch: SettingsPatch = serde_json::from_value(patch.clone())
        .map_err(|error| RpcFailure::invalid_params(error.to_string()))?;
    runtime.update_settings(patch).map_err(internal)?;
    snapshot(runtime).map_err(internal)
}

fn delete_memory(runtime: &Runtime, params: &Value) -> RpcResult {
    let id = required_string(params, "id")?;
    let kind = match params.get("kind") {
        None => "episode",
        Some(Value::String(value))
            if matches!(value.as_str(), "episode" | "feedback" | "experiment") =>
        {
            value
        }
        _ => {
            return Err(RpcFailure::invalid_params(
                "kind must be episode, feedback or experiment",
            ))
        }
    };
    let deleted = if kind == "episode" {
        runtime.learn.delete_episode(id)
    } else if kind == "experiment" {
        runtime.learn.delete_experiment(id)
    } else {
        runtime.learn.delete_feedback(id)
    }
    .map_err(internal)?;
    if deleted {
        clear_memory_prompt(runtime);
    }
    Ok(json!({"deleted":deleted,"id":id,"kind":kind}))
}

fn clear_memory_prompt(runtime: &Runtime) {
    let mut prompt = runtime.prompt.write();
    prompt.set_section("learn", "");
    prompt.set_section("continuous_thought", "");
}

/// No API key, endpoint URL, MCP command, environment or request header is
/// included. These can embed secrets even when the outer config is harmless.
pub(crate) fn snapshot(runtime: &Runtime) -> Result<Value> {
    let settings = runtime.settings.read().clone();
    let mut public_settings = serde_json::to_value(&settings)?;
    // Connection details have a dedicated sanitized endpoint. Keep the broad
    // settings response credential-free even if another caller set a raw URL.
    public_settings.as_object_mut().unwrap().remove("base_url");
    let llm = runtime.llm.config();
    let mut session_count = 0_u64;
    let mut archived_count = 0_u64;
    let mut user_message_count = 0_u64;
    let mut assistant_message_count = 0_u64;
    let mut tool_call_count = 0_u64;
    let mut session_bytes = 0_u64;
    for id in runtime.sessions.try_list_ids()? {
        if !runtime.session_id_in_project(&id) {
            continue;
        }
        let session = runtime.sessions.get_or_load(&id)?;
        let session = session.read();
        session_count += 1;
        archived_count += u64::from(session.archived);
        for event in &session.events {
            match event {
                SessionEvent::UserMessage { .. } => user_message_count += 1,
                SessionEvent::AssistantMessage { .. } => assistant_message_count += 1,
                SessionEvent::ToolCall { .. } => tool_call_count += 1,
                _ => {}
            }
        }
        session_bytes += file_bytes(
            &runtime
                .outer_home
                .join("sessions")
                .join(format!("{id}.json")),
        )?;
    }
    let memory_home = runtime.project_memory.home();
    let memory_bytes = file_bytes(&memory_home.join("learn/state.json"))?
        + file_bytes(&memory_home.join("meta/learn-weights.json"))?
        + file_bytes(&memory_home.join("organization.json"))?
        + file_bytes(&memory_home.join("recall-policy.json"))?
        + runtime.project_memory.history_bytes()?
        + file_bytes(&memory_home.join("notes.json"))?;
    let event_bytes = file_bytes(&runtime.outer_home.join("events/events.jsonl"))?;
    let mut plugins = runtime
        .plugins
        .read()
        .as_ref()
        .map(|registry| registry.list())
        .unwrap_or_default()
        .into_iter()
        .map(|plugin| {
            json!({
                "id":plugin["id"],"name":plugin["name"],"version":plugin["version"],
                "description":plugin["description"],"enabled":true,
                "tool_count":plugin["tools"].as_array().map_or(0, Vec::len)
            })
        })
        .collect::<Vec<_>>();
    plugins.sort_by(|left, right| left["id"].as_str().cmp(&right["id"].as_str()));
    let servers = runtime.mcp.read().servers.iter().map(|server| json!({
        "name":server.name,"enabled":server.enabled,"status":"configured",
        "transport":match server.transport { McpTransport::Stdio { .. } => "stdio", McpTransport::Http { .. } => "http" }
    })).collect::<Vec<_>>();
    Ok(json!({
        "effective":{"model":llm.model,"thinking":llm.thinking,"backend":llm.backend.label(),
            "permissions":*runtime.permissions.read(),"sandbox":settings.sandbox,"approval":settings.approval,
            "memory_available":runtime.config.learn.enabled,
            "memory_inject":runtime.config.learn.enabled && settings.memory_inject,
            "memory_generate":runtime.config.learn.enabled && settings.memory_generate},
        "settings":public_settings,
        "account":{"kind":"local","credential_configured":runtime.llm.has_api_key(),"model_ready":runtime.llm.is_ready()},
        "storage":{"session_count":session_count,"archived_count":archived_count,
            "session_bytes":session_bytes,"memory_bytes":memory_bytes,"event_bytes":event_bytes,
            "total_bytes":session_bytes+memory_bytes+event_bytes},
        "usage":{"session_count":session_count,"user_message_count":user_message_count,
            "assistant_message_count":assistant_message_count,"message_count":user_message_count+assistant_message_count,
            "tool_call_count":tool_call_count,"event_count":runtime.events.latest_sequence(),"token_usage_available":false},
        "capabilities":{"plugin_toggle":runtime.plugins.read().is_some(),"mcp_connect":false,"cloud_account":false},
        "plugins":plugins,"mcp":{"servers":servers,"connection_supported":false}
    }))
}

fn file_bytes(path: &Path) -> Result<u64> {
    match std::fs::metadata(path) {
        Ok(metadata) => Ok(metadata.len()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => {
            Err(error).with_context(|| format!("read storage metadata {}", path.display()))
        }
    }
}

pub(crate) fn mutation_guard(
    runtime: &Arc<Runtime>,
    id: &str,
) -> std::result::Result<SessionTurnGuard, RpcFailure> {
    let guard = SessionTurnGuard::acquire(runtime, id)?;
    // Include every task, not just the newest task belonging to a session.
    // Failed runs with retries remaining are still scheduler-owned work.
    for task in runtime
        .tasks
        .tasks()
        .into_iter()
        .filter(|task| task.session_id.as_deref() == Some(id))
    {
        let pending_retry = task.state == TaskState::Failed
            && runtime
                .tasks
                .latest_run_for_task(&task.id)
                .is_some_and(|run| run.attempt < task.retry_policy.max_attempts);
        if matches!(
            task.state,
            TaskState::Queued
                | TaskState::Running
                | TaskState::WaitingApproval
                | TaskState::WaitingEvent
        ) || pending_retry
            || runtime.is_task_reserved(&task.id)
            || runtime.active_agents.lock().contains_key(&task.id)
        {
            return Err(RpcFailure { code:-32003,
                message:"session has active or scheduled work; pause or cancel it before managing this conversation".into(),
                data:Some(json!({"session_id":id,"task_id":task.id})) });
        }
    }
    // A concurrent delete could have finished before we acquired the lease.
    runtime.sessions.get_or_load(id).map_err(internal)?;
    Ok(guard)
}

fn mutate_session(runtime: &Arc<Runtime>, method: &str, params: &Value) -> RpcResult {
    let session = resolve_session(runtime, required_string(params, "id")?)?;
    let id = session.read().id.clone();
    let _guard = mutation_guard(runtime, &id)?;
    if method == "sessions/rename" {
        let name = required_string(params, "name")?.trim();
        if name.chars().any(char::is_control) {
            return Err(RpcFailure::invalid_params(
                "name must contain printable characters",
            ));
        }
        runtime.sessions.rename(&id, name).map_err(internal)?;
        Ok(json!({"id":id,"name":name}))
    } else if method == "sessions/delete" {
        runtime.sessions.delete(&id).map_err(internal)?;
        Ok(json!({"id":id,"deleted":true}))
    } else {
        let archived = method == "sessions/archive";
        runtime
            .sessions
            .set_archived(&id, archived)
            .map_err(internal)?;
        Ok(json!({"id":id,"archived":archived}))
    }
}

fn selected_session_ids(
    runtime: &Runtime,
    params: &Value,
) -> std::result::Result<Vec<String>, RpcFailure> {
    let ids = runtime.sessions.try_list_ids().map_err(internal)?;
    match params.get("scope").and_then(Value::as_str) {
        None if params.get("scope").is_none() => Ok(ids),
        Some("global") => Ok(ids),
        Some("project") => {
            let mut selected = Vec::new();
            for id in ids {
                let session = runtime.sessions.get_or_load(&id).map_err(internal)?;
                if runtime.session_in_project(&session.read())
                    && !runtime.tasks.is_team_session(&id)
                    && !runtime.teams.owns_session(&id).map_err(internal)?
                {
                    selected.push(id);
                }
            }
            Ok(selected)
        }
        _ => Err(RpcFailure::invalid_params(
            "scope must be project or global",
        )),
    }
}

fn mutate_all(runtime: &Arc<Runtime>, method: &str, params: &Value) -> RpcResult {
    let ids = selected_session_ids(runtime, params)?;
    // Reserve and validate the whole selection before the first disk mutation.
    let _guards = ids
        .iter()
        .map(|id| mutation_guard(runtime, id))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut completed = Vec::new();
    for id in &ids {
        let result = if method == "sessions/delete_all" {
            runtime.sessions.delete(id)
        } else {
            runtime.sessions.set_archived(id, true)
        };
        if let Err(error) = result {
            return Err(RpcFailure {
                code: -32603,
                message: error.to_string(),
                data: Some(json!({"completed_ids":completed,"failed_id":id})),
            });
        }
        completed.push(id.clone());
    }
    Ok(json!({"count":completed.len(),"ids":completed}))
}

fn export_sessions(runtime: &Runtime, params: &Value) -> RpcResult {
    let ids = match params.get("id") {
        None | Some(Value::Null) => selected_session_ids(runtime, params)?,
        Some(Value::String(id)) if !id.trim().is_empty() => {
            vec![resolve_session(runtime, id)?.read().id.clone()]
        }
        _ => return Err(RpcFailure::invalid_params("id must be a nonempty string")),
    };
    let format = match params.get("format") {
        None => "json",
        Some(Value::String(value)) if value == "json" || value == "markdown" => value,
        _ => {
            return Err(RpcFailure::invalid_params(
                "format must be json or markdown",
            ))
        }
    };
    let mut sessions = Vec::with_capacity(ids.len());
    for id in ids {
        let mut session = runtime
            .sessions
            .get_or_load(&id)
            .map_err(internal)?
            .read()
            .clone();
        session.events.retain(|event| {
            !matches!(
                event,
                SessionEvent::AssistantChunk { .. } | SessionEvent::ReasoningChunk { .. }
            )
        });
        sessions.push(session);
    }
    let now = chrono::Utc::now();
    let (mime, extension, content) = if format == "json" {
        (
            "application/json",
            "json",
            serde_json::to_string_pretty(&json!({
                "schema_version":1,"exported_at":now,"sessions":sessions
            }))
            .map_err(internal)?,
        )
    } else {
        ("text/markdown", "md", markdown_export(&sessions))
    };
    Ok(
        json!({"filename":format!("aris-conversations-{}.{}",now.format("%Y%m%d-%H%M%S"),extension),
        "mime":mime,"content":content,"session_count":sessions.len()}),
    )
}

fn markdown_export(sessions: &[Session]) -> String {
    let mut output = String::from("# ARIS conversations\n\n");
    for session in sessions {
        output.push_str(&format!(
            "## {}\n\nSession: {}\nArchived: {}\n\n",
            session.display_name(),
            session.id,
            session.archived
        ));
        for event in &session.events {
            match event {
                SessionEvent::UserMessage { text, .. } => {
                    output.push_str(&format!("### User\n\n{text}\n\n"))
                }
                SessionEvent::AssistantMessage {
                    text, reasoning, ..
                } => {
                    if let Some(reasoning) = reasoning {
                        output.push_str(&format!("### Assistant reasoning\n\n{reasoning}\n\n"));
                    }
                    output.push_str(&format!("### Assistant\n\n{text}\n\n"));
                }
                SessionEvent::ToolCall {
                    name, arguments, ..
                } => output.push_str(&format!("### Tool call: {name}\n\n{arguments}\n\n")),
                SessionEvent::ToolResult {
                    name, ok, content, ..
                } => output.push_str(&format!("### Tool result: {name} ({ok})\n\n{content}\n\n")),
                SessionEvent::SystemNote { text, .. } => {
                    output.push_str(&format!("### System note\n\n{text}\n\n"))
                }
                _ => {}
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use aris_core::{AppConfig, GoalSpec, SessionStore, TaskRecord};
    use aris_llm::DeepSeekClient;
    use aris_tools::ToolRegistry;
    use std::path::PathBuf;

    mod branches;
    mod branch_progress;
    mod history_policy;
    mod milestones;
    mod policy;
    mod recall;
    mod version_labels;

    struct Fixture {
        root: PathBuf,
        runtime: Option<Arc<Runtime>>,
    }
    impl Fixture {
        fn new() -> Self {
            Self::with_learning(true)
        }
        fn with_learning(enabled: bool) -> Self {
            let root = std::env::temp_dir()
                .join(format!("aris-harness-settings-{}", uuid::Uuid::new_v4()));
            let mut config = AppConfig::builtin_default();
            config.paths.outer_home = root.join("outer").display().to_string();
            config.agent.scheduler_enabled = false;
            config.ctm.enabled = false;
            config.learn.enabled = enabled;
            let llm = DeepSeekClient::new(config.to_llm_config("private-test-key".into())).unwrap();
            let runtime =
                Runtime::bootstrap(config, root.clone(), llm, Arc::new(ToolRegistry::new()))
                    .unwrap();
            Self {
                root,
                runtime: Some(runtime),
            }
        }
        fn runtime(&self) -> &Arc<Runtime> {
            self.runtime.as_ref().unwrap()
        }
        fn call(&self, method: &str, params: Value) -> RpcResult {
            dispatch(self.runtime(), method, &params).unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.runtime.take();
            let temp = std::env::temp_dir().canonicalize().unwrap();
            let root = self.root.canonicalize().unwrap();
            assert_eq!(root.parent(), Some(temp.as_path()));
            assert!(root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("aris-harness-settings-"));
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[tokio::test]
    async fn inbox_reminder_rpc_rejects_guessed_or_foreign_targets_without_creating_a_store() {
        let f = Fixture::new();
        let rt = f.runtime();
        let folder = rt.project_memory.home().join("result-threads");
        let base = json!({"workspace":rt.workspace_root,
            "tunnel_id":"eb39903a-2b68-435e-a204-bd8c944d2e1a",
            "message_id":"998fb522-0918-40b8-ac5a-04cb6bd22279",
            "action":"prioritize", "expected_revision":""});
        for patch in [
            json!({"workspace":rt.outer_home}),
            json!({}),
            json!({"dispatch":true}),
            json!({"action":"snooze"}),
            json!({"remind_at":null}),
            json!({"expected_revision":null}),
            json!({"action":"accept"}),
        ] {
            let mut params = base.clone();
            params
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            let err = crate::team_service::dispatch(rt.clone(), "teams/organizeInbox", &params)
                .await
                .unwrap()
                .unwrap_err();
            if patch.get("workspace").is_some() {
                assert!(err.to_string().contains("当前项目已切换"));
            }
            assert!(!folder.exists());
        }
    }

    #[tokio::test]
    async fn inbox_rpc_rejects_cross_project_and_partial_thread_lookups() {
        let f = Fixture::new();
        let rt = f.runtime();
        let scope = json!({"workspace":rt.workspace_root});
        let inbox = crate::team_service::dispatch(rt.clone(), "teams/resultInbox", &scope)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            inbox,
            f.call("projectMemory/attention", scope).unwrap()["result_inbox"]
        );
        for invalid in [
            json!({}),
            json!({"workspace":rt.outer_home}),
            json!({"workspace":rt.workspace_root, "dispatch":true}),
        ] {
            assert!(
                crate::team_service::dispatch(rt.clone(), "teams/resultInbox", &invalid)
                    .await
                    .unwrap()
                    .is_err()
            );
        }
        let base =
            json!({"workspace":rt.workspace_root, "team_id":"t", "agent_id":"a", "session_id":"s"});
        for patch in [
            json!({"tunnel_id":"one"}),
            json!({"message_id":"two"}),
            json!({"message_id":null,"tunnel_id":null}),
            json!({"message_id":" ","tunnel_id":"one"}),
        ] {
            let mut params = base.clone();
            params
                .as_object_mut()
                .unwrap()
                .extend(patch.as_object().unwrap().clone());
            let err = crate::team_service::dispatch(rt.clone(), "teams/resultThreads", &params)
                .await
                .unwrap()
                .unwrap_err();
            assert!(err.to_string().contains("同时指定协商通道"));
        }
    }

    #[tokio::test]
    async fn attention_requires_the_exact_workspace_and_exposes_only_local_counts() {
        let f = Fixture::new();
        let method = "projectMemory/attention";
        let rt = f.runtime();
        let scope = json!({"workspace":rt.workspace_root});
        for invalid in [
            json!({}),
            json!({"workspace":rt.outer_home}),
            json!({"workspace":rt.workspace_root,"include_updates":null}),
            json!({"workspace":rt.workspace_root,"include_updates":"false"}),
            json!({"workspace":rt.workspace_root,"allow_dispatch":true}),
        ] {
            assert!(f.call(method, invalid).is_err());
        }
        let note = rt
            .project_memory
            .save("私有标题", "私有正文", None)
            .unwrap();
        let before = f.call(method, scope.clone()).unwrap();
        assert_eq!(before["result_inbox"]["workspace"], scope["workspace"]);
        assert_eq!(before["result_inbox"]["items"], json!([]));
        assert_eq!(before["result_inbox"]["incomplete"], false);
        f.call(
            "projectMemory/propose",
            json!({
                "id":note.id, "updated_at":note.updated_at, "title":note.title,
                "name":"私有名称", "content":"私有建议"
            }),
        )
        .unwrap();
        let full = f
            .call(
                method,
                json!({"workspace":rt.workspace_root,"include_updates":true}),
            )
            .unwrap();
        assert_eq!(full["workspace"], scope["workspace"]);
        assert_eq!(full["proposals"], 1);
        assert_eq!(full["conversations"], json!([]));
        assert!(full.get("result_inbox").is_none());
        assert_ne!(before["revision"], full["revision"]);
        assert!(!full.to_string().contains("私有"));
        let path = rt.project_memory.home().join("memory-rechecks.json");
        std::fs::write(&path, "私有损坏记录").unwrap();
        let summary = f.call(method, scope.clone()).unwrap();
        assert_eq!(summary["incomplete"], true);
        assert_eq!(summary["proposals"], 1);
        assert_eq!(summary["revision"], full["revision"]);
        assert!(summary.get("conversations").is_none());
        assert!(!summary["warnings"].as_array().unwrap().is_empty());
        assert!(!summary.to_string().contains("私有"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "私有损坏记录");
        std::fs::remove_file(path).unwrap();
        rt.project_memory
            .delete(&note.id, &note.updated_at.to_rfc3339())
            .unwrap();
        let removed = f.call(method, scope).unwrap();
        assert_eq!(removed["proposals"], 0);
        assert_eq!(removed["has_history"], true);
    }

    #[tokio::test]
    async fn memory_sync_is_local_scoped_and_rejects_stale_or_injected_parameters() {
        let f = Fixture::new();
        let state = f.call("projectMemory/sync", json!({})).unwrap();
        assert_eq!(state["notes"], json!([]));
        assert_eq!(state["scheduler_enabled"], false);
        let entry = f
            .call(
                "projectMemory/save",
                json!({"title":"月报","content":"按签收日"}),
            )
            .unwrap()["entry"]
            .clone();
        let mut input = json!({"revision":state["revision"],"paused":false,"profile_id":null,
            "model":null,"budget_usd":null,"note_ids":[]});
        assert!(f.call("projectMemory/setSync", input.clone()).is_err());
        let current = f.call("projectMemory/sync", json!({})).unwrap();
        assert_eq!(current["notes"][0]["id"], entry["id"]);
        assert_eq!(current["notes"][0]["status"], "notify");
        let check = json!({"id":entry["id"],"version":1,"updated_at":entry["updated_at"],
            "reviewed_at":entry["updated_at"],"check_id":"A1"});
        assert!(f.call("projectMemory/reviewCheck", check.clone()).is_err());
        let mut injected = check;
        injected["agent_id"] = json!("unverified");
        assert!(f.call("projectMemory/reviewCheck", injected).is_err());
        assert!(!current.to_string().contains("按签收日"));
        assert!(!current.to_string().contains("private-test-key"));
        input["revision"] = current["revision"].clone();
        let mut forged = input.clone();
        forged["spent_usd"] = json!(0);
        assert!(f.call("projectMemory/setSync", forged).is_err());
        let next = f.call("projectMemory/setSync", input.clone()).unwrap();
        assert_ne!(current["revision"], next["revision"]);
        assert!(f.call("projectMemory/setSync", input).is_err());
        assert_eq!(next["spent_usd"], 0.0);
    }

    #[tokio::test]
    async fn user_decisions_are_not_visible_to_reference_views_or_editable_via_forged_sources() {
        let f = Fixture::new();
        let memory = &f.runtime().project_memory;
        let a = memory.save("月报", "按下单日", None).unwrap();
        let b = memory
            .save(
                "月报",
                "按发货日",
                Some((&a.id, &a.updated_at.to_rfc3339())),
            )
            .unwrap();
        let home = memory.home();
        let at = chrono::Utc::now();
        let path = home.join("memory-rechecks.json");
        let receipt = json!({
            "schema":1,"project":home.file_name().unwrap().to_str().unwrap(),"generation":1,
            "paused":true,"profile_id":"test","model":"review","budget_usd":1.0,
            "day":at.date_naive(),"spent_usd":0.1,
            "watched":{(&a.id):{"after":1,"record":{
                "version":2,"status":"complete","bindings":{"A1":"a".repeat(64)},
                "result":{"version":2,"at":at,"model":"review","returned_model":"alias",
                    "report":"核对月报","estimated_usd":0.1,"reserved":false,
                    "checks":[{"id":"A1","kind":"answer","conversation":"核算","role":"助手",
                        "relation":"cited","versions":[1],"files":[],
                        "reason":"月报沿用旧数据","action":"核实统计日期"}]}
            }}}
        });
        std::fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
        let action = json!({
            "pointer":{"id":a.id,"version":2,"updated_at":b.updated_at,"reviewed_at":at,"check_id":"A1"},
            "expected_sequence":0,"status":"deferred","note":"内部处理备注"
        });
        let method = "projectMemory/decideReview";
        for key in ["via", "at", "check", "model", "workspace", "events"] {
            let mut forged = action.clone();
            forged[key] = json!("cli");
            assert!(f.call(method, forged).is_err());
        }
        let mut forged = action.clone();
        forged["pointer"]["session_id"] = json!("other");
        assert!(f.call(method, forged).is_err());
        let result = f.call(method, action.clone()).unwrap();
        assert_eq!(result["decision"]["events"][0]["via"], "panel");
        assert_eq!(result["decision"]["events"][0]["sequence"], 1);
        assert_eq!(result["decision"]["check"]["role"], "助手");
        assert!(f.call(method, action.clone()).is_err());
        let info = f.call("projectMemory/sync", json!({})).unwrap();
        assert_eq!(
            info["notes"][0]["result"]["decisions"][0],
            result["decision"]
        );
        assert_eq!(info["spent_usd"], 0.1);
        let history = |params| f.call("projectMemory/history", params).unwrap();
        let timeline = history(json!({}));
        assert_eq!(timeline["decisions"][0], result["decision"]);
        assert_eq!(timeline["versions"].as_array().unwrap().len(), 2);
        let plain = history(json!({"id":a.id,"references_only":true}));
        assert_eq!(plain["versions"], timeline["versions"]);
        assert!(plain.get("decisions").is_none());
        assert!(!plain.to_string().contains("内部处理备注"));
        let mut accept = action.clone();
        accept["status"] = json!("accepted");
        accept["expected_sequence"] = json!(1);
        f.call(method, accept).unwrap();
        let selected = json!({"pointer":action["pointer"],"expected_sequence":2});
        let request = json!({"accepted":[selected]});
        let plan = f.call("projectMemory/reviewPlan", request.clone()).unwrap();
        assert_eq!(plan["items"][0]["request"], selected);
        assert!(plan["items"][0]["unavailable"].is_string());
        assert_eq!(plan["teams"], json!([]));
        assert!(!plan.to_string().contains("内部处理备注"));
        for invalid in [
            json!({}),
            json!({"accepted":[]}),
            json!({"accepted":[selected,selected]}),
            json!({"accepted":[selected],"workspace":"/other"}),
            json!({"accepted":[{"pointer":action["pointer"],"expected_sequence":2,"note":"private"}]}),
        ] {
            assert!(f.call("projectMemory/reviewPlan", invalid).is_err());
        }
        assert!(!f
            .call("projectMemory/list", json!({}))
            .unwrap()
            .to_string()
            .contains("内部处理备注"));
        // A damaged sibling log must not hide the verified decisions on a.
        let healthy = history(json!({}));
        assert!(healthy.get("unavailable_entries").is_none());
        let sibling = memory.save("其他记忆", "另一项目规则", None).unwrap();
        use sha2::{Digest, Sha256};
        let key = Sha256::digest(sibling.id.as_bytes());
        let log = home.join("versions").join(format!("{key:x}.jsonl"));
        std::fs::write(&log, b"short").unwrap();
        let partial = history(json!({}));
        assert_eq!(partial["unavailable_entries"], 1);
        assert_eq!(partial["versions"], healthy["versions"]);
        assert_eq!(partial["decisions"], healthy["decisions"]);
        assert_eq!(partial["decisions"].as_array().unwrap().len(), 1);
        assert_eq!(history(json!({"id":a.id})), healthy);
        for params in [json!({"id":sibling.id}), json!({"references_only":true})] {
            assert!(f.call("projectMemory/history", params).is_err());
        }
        assert_eq!(std::fs::read(log).unwrap(), b"short");
        std::fs::write(&path, b"{broken").unwrap();
        let degraded = history(json!({"id":a.id}));
        assert_eq!(degraded["decisions_unavailable"], true);
        assert_eq!(degraded["versions"], timeline["versions"]);
        assert_eq!(std::fs::read(&path).unwrap(), b"{broken");
    }

    #[tokio::test]
    async fn batch_reads_use_only_the_exact_accepted_review_and_never_accept_paths_or_drafts() {
        let f = Fixture::new();
        let memory = &f.runtime().project_memory;
        let a = memory.save("月报", "按下单日", None).unwrap();
        let b = memory
            .save(
                "月报",
                "按发货日",
                Some((&a.id, &a.updated_at.to_rfc3339())),
            )
            .unwrap();
        let home = memory.home();
        let at = chrono::Utc::now();
        let path = home.join("memory-rechecks.json");
        let receipt = json!({
            "schema":1,"project":home.file_name().unwrap().to_str().unwrap(),"generation":1,
            "paused":true,"profile_id":"test","model":"review","budget_usd":1.0,
            "day":at.date_naive(),"spent_usd":0.1,
            "watched":{(&a.id):{"after":1,"record":{
                "version":2,"status":"complete","bindings":{"D1":"a".repeat(64)},
                "result":{"version":2,"at":at,"model":"review",
                    "report":"核对月报","estimated_usd":0.1,"reserved":false,
                    "checks":[{"id":"D1","kind":"delivery","conversation":"核算","role":"主编",
                        "agent_id":"editor","relation":"direct","versions":[1],"files":["report.md"],
                        "reason":"月报沿用旧数据","action":"核实统计日期"}]}
            }}}
        });
        std::fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
        let pointer = json!({"id":a.id,"version":2,"updated_at":b.updated_at,"reviewed_at":at,"check_id":"D1"});
        f.call(
            "projectMemory/decideReview",
            json!({"pointer":pointer,"expected_sequence":0,
            "status":"accepted","note":"内部备注"}),
        )
        .unwrap();
        let ledger = std::fs::read(&path).unwrap();
        let batches = "projectMemory/reviewBatches";
        let delivery = "projectMemory/reviewDelivery";
        let batch = uuid::Uuid::new_v4().to_string();
        let listing = f.call(batches, pointer.clone()).unwrap();
        assert_eq!(listing["pointer"], pointer);
        assert_eq!(listing["workspace"], json!(f.runtime().workspace_root));
        assert_eq!(listing["batches"], json!([]));
        assert!(!listing.to_string().contains("内部备注"));
        let rt = f.runtime().clone();
        let usage = "teams/reviewUsage";
        let query = json!({"workspace":rt.workspace_root, "id":a.id,
            "version":2, "updated_at":b.updated_at, "with_billing":false});
        let result = crate::app_server::dispatch_http(rt.clone(), usage, query.clone()).await;
        let summary = &result["result"];
        assert_eq!(summary["accepted"], json!(["D1"]), "{result}");
        assert_eq!(summary["batches"], json!([]));
        assert!(summary["totals"].is_null());
        assert_eq!(summary["with_billing"], false);
        assert!(!summary.to_string().contains("内部备注"));
        let mut stale = query.clone();
        stale["updated_at"] = json!(b.updated_at - chrono::Duration::seconds(1));
        let mut changed = query;
        changed["with_billing"] = json!(true);
        changed["snapshot"] = summary["snapshot"].clone();
        let billed = crate::app_server::dispatch_http(rt.clone(), usage, changed.clone()).await;
        assert_eq!(billed["result"]["with_billing"], true, "{billed}");
        assert_eq!(billed["result"]["snapshot"], summary["snapshot"]);
        changed["snapshot"] = json!("0".repeat(64));
        for invalid in [stale, changed] {
            let response = crate::app_server::dispatch_http(rt.clone(), usage, invalid).await;
            assert_eq!(response["error"]["code"], -32602, "{response}");
        }
        let mut forged = pointer.clone();
        forged["agent_id"] = json!("editor");
        let request = json!({"pointer":pointer, "batch_id":batch});
        assert!(f.call(delivery, request.clone()).is_err());
        for (method, input) in [
            (batches, forged.clone()),
            (batches, request.clone()),
            (delivery, pointer.clone()),
            (delivery, json!({"pointer":forged,"batch_id":batch})),
            (
                delivery,
                json!({"pointer":pointer,"batch_id":batch,"path":"report.md"}),
            ),
            (
                delivery,
                json!({"pointer":pointer,"batch_id":batch,"before":{"text":"替换"}}),
            ),
        ] {
            assert_eq!(f.call(method, input).unwrap_err().code, -32602);
        }
        assert_eq!(std::fs::read(&path).unwrap(), ledger);
    }

    #[tokio::test]
    async fn settings_save_returns_live_persisted_values_without_connection_secrets() {
        let fixture = Fixture::new();
        let runtime = fixture.runtime();
        runtime
            .llm
            .set_base_url("https://private-user:private-password@example.invalid");
        runtime.mcp.write().add_http(
            "configured-example",
            "https://example.invalid?token=private-token",
        );
        let value = fixture.call("settings/update", json!({"patch":{
            "model":"test-model","thinking":false,"custom_instructions":"用中文回答。\n保留事实。",
            "personality":"concise","characteristics":{"warmth":"more"},"memory_inject":false,
            "sandbox":"read-only","approval":"untrusted"
        }})).unwrap();
        assert_eq!(value["effective"]["model"], "test-model");
        assert_eq!(value["effective"]["thinking"], false);
        assert_eq!(value["effective"]["permissions"], "read-only");
        assert_eq!(value["mcp"]["servers"][0]["status"], "configured");
        assert_eq!(value["capabilities"]["plugin_toggle"], false);
        assert!(!value.to_string().contains("private-"));
        let persisted = aris_core::load_settings(&runtime.outer_home);
        assert_eq!(persisted.custom_instructions, "用中文回答。\n保留事实。");
        assert!(!persisted.memory_inject);
        assert!(fixture
            .call("settings/update", json!({"patch":{"api_key":"forbidden"}}))
            .is_err());
        assert!(fixture
            .call(
                "settings/update",
                json!({"patch":{"personality":"unknown"}})
            )
            .is_err());
    }

    #[tokio::test]
    async fn general_settings_never_serialize_connection_urls() {
        let fixture = Fixture::new();
        fixture.runtime().settings.write().base_url =
            Some("https://private-user:private-password@example.invalid?key=private-token".into());
        let value = fixture.call("settings/get", json!({})).unwrap();
        assert!(value["settings"].get("base_url").is_none());
        assert!(!value.to_string().contains("private-"));
    }

    #[tokio::test]
    async fn settings_save_failure_does_not_claim_success() {
        let fixture = Fixture::new();
        std::fs::create_dir(fixture.runtime().outer_home.join("settings.toml")).unwrap();
        assert!(fixture
            .call(
                "settings/update",
                json!({"patch":{"custom_instructions":"unsaved"}})
            )
            .is_err());
        assert_eq!(fixture.runtime().settings.read().custom_instructions, "");
    }

    #[tokio::test]
    async fn globally_disabled_memory_is_reported_as_unavailable_despite_saved_preferences() {
        let fixture = Fixture::with_learning(false);
        let value = fixture
            .call(
                "settings/update",
                json!({"patch":{"memory_inject":true,"memory_generate":true}}),
            )
            .unwrap();
        assert_eq!(value["settings"]["memory_inject"], true);
        assert_eq!(value["effective"]["memory_available"], false);
        assert_eq!(value["effective"]["memory_inject"], false);
        assert_eq!(value["effective"]["memory_generate"], false);
        fixture
            .runtime()
            .learn
            .record_tool_outcome("disabled", "read_file", true, "unused");
        assert_eq!(fixture.call("memory/list", json!({})).unwrap()["total"], 0);
    }

    #[tokio::test]
    async fn an_unreadable_session_directory_is_not_reported_as_an_empty_store() {
        let fixture = Fixture::new();
        let directory = fixture.runtime().outer_home.join("sessions");
        std::fs::remove_dir(&directory).unwrap();
        std::fs::write(&directory, "not a directory").unwrap();
        for method in [
            "settings/get",
            "sessions/archive_all",
            "sessions/delete_all",
            "sessions/export",
        ] {
            assert!(fixture.call(method, json!({})).is_err(), "{method}");
        }
    }

    #[tokio::test]
    async fn result_comparison_never_accepts_an_injected_document_or_foreign_session() {
        let fixture = Fixture::new();
        let rt = fixture.runtime();
        let id = uuid::Uuid::new_v4().to_string();
        for params in [
            json!({"session_id":id, "turn_id":"turn", "result_id":"old", "before":{"text":"forged"}}),
            json!({"session_id":id, "turn_id":"turn", "result_id":"old", "workspace":"/other"}),
            json!({"session_id":id, "turn_id":"turn", "result_id":"old"}),
            json!({"session_id":id, "result_id":"old"}),
        ] {
            let response =
                crate::team_service::dispatch(rt.clone(), "teams/compareResult", &params)
                    .await
                    .unwrap();
            assert!(response.is_err());
        }
        assert!(rt.teams.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn inbox_dispatch_accepts_only_explicit_local_team_revisions_before_any_work() {
        let f = Fixture::new();
        let rt = f.runtime();
        let id = uuid::Uuid::new_v4().to_string();
        let item = json!({"team_id":id,"revision":"1".repeat(64)});
        for (method, params) in [
            (
                "teams/estimateInbox",
                json!({"with_billing":false,"revisions":[item],"accepted":null}),
            ),
            (
                "teams/startInboxQueue",
                json!({"revisions":[item],"concurrency":1,"accepted":[]}),
            ),
            ("teams/estimateInbox", json!({"revisions":[]})),
            (
                "teams/estimateInbox",
                json!({"with_billing":false,"revisions":[]}),
            ),
            (
                "teams/estimateInbox",
                json!({"with_billing":true,"revisions":[item,item]}),
            ),
            (
                "teams/estimateInbox",
                json!({"with_billing":false,"revisions":[item],"memory_id":"foreign"}),
            ),
            (
                "teams/startInboxQueue",
                json!({"revisions":[item],"concurrency":1,"memories":[]}),
            ),
            (
                "teams/startInboxQueue",
                json!({"revisions":[item],"concurrency":1,"budget_usd":0}),
            ),
            (
                "teams/startInboxQueue",
                json!({"revisions":[item,item],"concurrency":2}),
            ),
            (
                "teams/startInboxQueue",
                json!({"revisions":[item],"concurrency":1}),
            ),
        ] {
            assert!(
                crate::team_service::dispatch(rt.clone(), method, &params)
                    .await
                    .unwrap()
                    .is_err(),
                "{method}: {params}"
            );
        }
        let state = crate::team_service::dispatch(rt.clone(), "teams/refreshQueue", &json!({}))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(state, json!({"queue":null}));
        assert!(rt.teams.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn estimates_bind_to_the_host_note_and_explicit_billing_confirmation() {
        let f = Fixture::new();
        let rt = f.runtime();
        let saved = rt
            .project_memory
            .save("项目用词", "年度合并报告", None)
            .unwrap();
        let params = json!({"memory_id":saved.id,"latest_updated_at":saved.updated_at,
            "with_billing":false,"workspace":rt.outer_home,"request_ids":["outside"]});
        let method = "teams/estimateRefresh";
        let report = crate::team_service::dispatch(rt.clone(), method, &params)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(report["workspace"], json!(rt.workspace_root));
        assert_eq!(report["pricing"], "not_needed");
        assert_eq!(report["teams"], json!([]));
        assert!(!report.to_string().contains("outside"));
        assert!(!report.to_string().contains("年度合并报告"));
        for (key, value) in [
            ("with_billing", json!(true)),
            ("with_billing", json!("true")),
            ("latest_updated_at", json!("old")),
            ("memory_id", json!("missing")),
            ("id", json!("different")),
        ] {
            let mut invalid = params.clone();
            invalid[key] = value;
            assert!(
                crate::team_service::dispatch(rt.clone(), method, &invalid)
                    .await
                    .unwrap()
                    .is_err(),
                "{key}"
            );
        }
        let mut confirmed = params;
        confirmed["with_billing"] = json!(true);
        confirmed["revisions"] = json!([]);
        let report = crate::team_service::dispatch(rt.clone(), method, &confirmed)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(report["with_billing"], true);
        assert_eq!(report["totals"]["billed_usd"], Value::Null);
    }

    #[tokio::test]
    async fn delivery_impact_uses_the_host_project_and_the_same_timestamps_as_history() {
        let f = Fixture::new();
        let rt = f.runtime();
        let saved = rt
            .project_memory
            .save("项目用词", "年度合并报告", None)
            .unwrap();
        let params = json!({"id":saved.id,"workspace":rt.outer_home,"team_id":"outside"});
        let ui = f.call("projectMemory/deliveries", params.clone()).unwrap();
        let cli = crate::team_service::dispatch(rt.clone(), "teams/memoryImpact", &params)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ui, cli);
        assert_eq!(ui["id"], saved.id);
        assert_eq!(ui["workspace"], json!(rt.workspace_root));
        assert_eq!(ui["latest_updated_at"], json!(saved.updated_at));
        assert_eq!(ui["teams"], json!([]));
        assert!(!ui.to_string().contains("年度合并报告"));
        assert!(f
            .call("projectMemory/deliveries", json!({"id":"missing"}))
            .is_err());
        assert!(f.call("projectMemory/deliveries", json!({})).is_err());
    }

    #[tokio::test]
    async fn impact_rpc_uses_host_scope_even_when_a_caller_supplies_a_foreign_path() {
        let f = Fixture::new();
        let runtime = f.runtime();
        let saved = runtime
            .project_memory
            .save("项目用词", "按月统计", None)
            .unwrap();
        let trace =
            aris_core::project_memory::MemoryTrace::from_context(&json!({"entries":[saved]}));
        for (id, folder) in [
            ("inside", &runtime.workspace_root),
            ("outside", &runtime.outer_home),
        ] {
            let mut chat = Session::with_id(id.into());
            chat.cwd = Some(folder.to_string_lossy().into_owned());
            chat.rename("同名会话");
            let text = "内部文字。【记忆：项目用词】";
            chat.append(SessionEvent::AssistantMessage {
                id: "assistant".into(),
                text: text.into(),
                at: chrono::Utc::now(),
                reasoning: None,
                provider_items: None,
                replay_route: None,
            });
            trace.append_to(&mut chat, "turn", "assistant", text);
            runtime.sessions.insert(chat);
        }
        let query = json!({"id":saved.id,"workspace":runtime.outer_home,"session_id":"outside"});
        let result = f.call("projectMemory/impact", query).unwrap();
        assert_eq!(result["workspace"], json!(runtime.workspace_root));
        assert_eq!(result["id"], saved.id);
        assert_eq!(result["latest_updated_at"], json!(saved.updated_at));
        assert_eq!(result["rows"].as_array().unwrap().len(), 1);
        let row = &result["rows"][0];
        assert_eq!(row["id"], "inside");
        assert_eq!(row["kind"], "chat");
        assert_eq!(row["assistant_id"], "assistant");
        assert_eq!(row["version"], 1);
        assert_eq!(row["cited"], true);
        assert!(!result.to_string().contains("内部文字"));
        assert!(f.call("projectMemory/impact", json!({})).is_err());
        assert!(f
            .call("projectMemory/impact", json!({"id":"absent"}))
            .is_err());
        assert!(f
            .call(
                "projectMemory/delivery",
                json!({"id":saved.id, "version":0})
            )
            .is_err());
    }

    #[tokio::test]

    async fn memory_references_resolve_exact_revisions_and_hide_removed_or_foreign_notes() {
        let f = Fixture::new();
        let store = &f.runtime().project_memory;
        let original = store.save("发布", "周一", None).unwrap();
        let latest = store
            .save(
                "发布日期",
                "周五",
                Some((&original.id, &original.updated_at.to_rfc3339())),
            )
            .unwrap();
        let keys = json!({"references":[
            {"id":original.id, "updated_at":original.updated_at, "title":"伪造来源"},
            {"id":latest.id, "updated_at":latest.updated_at},
            {"id":latest.id, "updated_at":"2001-01-01T00:00:00Z"},
            {"id":"another-note", "updated_at":original.updated_at}
        ]});
        let resolve = |fixture: &Fixture| {
            fixture
                .call("projectMemory/resolveReferences", keys.clone())
                .unwrap()
        };
        let resolved = resolve(&f);
        assert_eq!(resolved["workspace"], json!(f.runtime().workspace_root));
        let rows = &resolved["references"];
        assert_eq!(rows[0]["version"], 1);
        assert_eq!(rows[0]["content"], "周一");
        assert_eq!(rows[0]["title"], "发布");
        assert_eq!(rows[0]["current"], false);
        assert_eq!(rows[1]["version"], 2);
        assert_eq!(rows[1]["current"], true);
        assert_eq!(rows[2]["unavailable"], true);
        assert_eq!(rows[3]["unavailable"], true);
        assert!(resolve(&Fixture::new())["references"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["unavailable"] == true && r.get("content").is_none()));
        assert!(f
            .call(
                "projectMemory/resolveReferences",
                json!({"references":[{"id":latest.id}]})
            )
            .is_err());
        store
            .delete(&latest.id, &latest.updated_at.to_rfc3339())
            .unwrap();
        let deleted = resolve(&f);
        assert_eq!(deleted["references"][0]["deleted"], true);
        assert!(!deleted.to_string().contains("周一") && !deleted.to_string().contains("发布"));
        let deletion = store.history(Some(&latest.id)).unwrap().remove(0);
        store
            .purge(&latest.id, &deletion.entry.updated_at.to_rfc3339())
            .unwrap();
        assert_eq!(resolve(&f)["references"][0]["unavailable"], true);
    }

    #[tokio::test]
    async fn inbox_contains_only_pending_metadata_and_opens_one_selected_proposal() {
        let f = Fixture::new();
        let call = || f.call("projectMemory/inbox", json!({})).unwrap();
        assert_eq!(call()["notes"], json!([]));
        let note = f
            .call(
                "projectMemory/save",
                json!({"title":"网站主题","content":"private live body"}),
            )
            .unwrap()["entry"]
            .clone();
        f.call(
            "projectMemory/save",
            json!({"title":"无关记忆","content":"private detail"}),
        )
        .unwrap();
        let id = &note["id"];
        let mut ids = vec![];
        for name in ["网页", "客户端"] {
            let draft = f
                .call(
                    "projectMemory/propose",
                    json!({
                        "id":id,"updated_at":note["updated_at"],"name":name,"title":"主题",
                        "content":format!("private draft {name}")
                    }),
                )
                .unwrap();
            let row = draft["proposals"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["name"] == name)
                .unwrap();
            ids.push(row["id"].clone());
        }
        let snapshot = call();
        assert_eq!(snapshot["incomplete"], false);
        assert!(!snapshot.to_string().contains("private"));
        assert_eq!(snapshot["notes"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["notes"][0]["id"], *id);
        assert_eq!(snapshot["proposals"].as_array().unwrap().len(), 2);
        let open = |proposal_id: &Value| {
            f.call(
                "projectMemory/proposals",
                json!({"id":id,"proposal_id":proposal_id}),
            )
        };
        let selected = open(&ids[0]).unwrap();
        assert_eq!(selected["proposals"].as_array().unwrap().len(), 1);
        assert_eq!(selected["proposals"][0]["id"], ids[0]);
        assert!(open(&Value::Null).is_err());
        f.call(
            "projectMemory/discardProposal",
            json!({"id":id,"proposal_id":ids[0],"confirm":true,"version":1}),
        )
        .unwrap();
        assert!(open(&ids[0]).is_err());
        let remaining = call();
        assert_eq!(remaining["proposals"].as_array().unwrap().len(), 1);
        assert_eq!(remaining["proposals"][0]["id"], ids[1]);
    }

    #[tokio::test]
    async fn joint_merge_pins_every_submission_and_publishes_once_only_after_confirmation() {
        let f = Fixture::new();
        let note = f
            .call(
                "projectMemory/save",
                json!({"title":"月报","content":"签约日\n美元"}),
            )
            .unwrap()["entry"]
            .clone();
        let id = note["id"].as_str().unwrap();
        let submit = |name: &str, body: &str| {
            let view = f
                .call(
                    "projectMemory/propose",
                    json!({"id":id,"updated_at":note["updated_at"],
                "name":name,"title":"月报","content":body}),
                )
                .unwrap();
            let p = view["proposals"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["name"] == name)
                .unwrap();
            json!({"proposal_id":p["id"],"version":1})
        };
        let date = submit("日期", "到账日\n美元");
        let currency = submit("币种", "签约日\n人民币");
        let other = submit("其他", "下月");
        let selection = json!({"id":id,"updated_at":note["updated_at"],"picks":[date,currency]});
        let preview = f
            .call("projectMemory/previewProposals", selection.clone())
            .unwrap();
        assert_eq!(preview["proposals"].as_array().unwrap().len(), 2);
        assert!(!preview.to_string().contains("下月"));
        assert_eq!(preview["content"][0]["text"], "到账日\n人民币");
        let mut save = selection.clone();
        save["title"] = json!("月报");
        save["content"] = preview["content"][0]["text"].clone();
        let merge = |input| f.call("projectMemory/mergeProposals", input);
        assert!(merge(save.clone()).is_err());
        save["confirm"] = json!(true);
        let mut bad = save.clone();
        bad["picks"][1]["version"] = json!(2);
        assert!(merge(bad).is_err());
        let mut forged = save.clone();
        forged["actor"] = json!({"kind":"agent"});
        assert!(merge(forged).is_err());
        let read =
            || f.call("projectMemory/history", json!({"id":id})).unwrap()["versions"].clone();
        assert_eq!(read().as_array().unwrap().len(), 1);
        let result = merge(save.clone()).unwrap();
        assert_eq!(result["entry"]["content"], save["content"]);
        assert_eq!(result["proposal_counts"][id], 1);
        assert!(merge(save).is_err());
        let versions = read();
        assert_eq!(versions.as_array().unwrap().len(), 2);
        assert_eq!(versions[0]["proposals"][0]["id"], date["proposal_id"]);
        assert_eq!(versions[0]["proposals"][1]["id"], currency["proposal_id"]);
        let view = f.call("projectMemory/proposals", json!({"id":id})).unwrap();
        assert_eq!(view["proposals"][0]["id"], other["proposal_id"]);
    }

    #[tokio::test]
    async fn project_memory_proposals_require_a_current_review_and_explicit_user_choice() {
        let f = Fixture::new();
        let note = f
            .call(
                "projectMemory/save",
                json!({"title":"配色","content":"天青色"}),
            )
            .unwrap()["entry"]
            .clone();
        let id = note["id"].as_str().unwrap();
        let submit = json!({"id":id,"updated_at":note["updated_at"],"name":"移动端","title":"主题配色","content":"暗青色"});
        let mut forged = submit.clone();
        forged["actor"] = json!({"kind":"agent"});
        assert!(f.call("projectMemory/propose", forged).is_err());
        let proposal = f.call("projectMemory/propose", submit).unwrap();
        let row = &proposal["proposals"][0];
        assert_eq!(row["versions"][0]["actor"]["via"], "panel");
        assert_eq!(proposal["current"], note);
        assert_eq!(proposal["current_version"], 1);
        let list = f.call("projectMemory/list", json!({})).unwrap();
        assert_eq!(list["proposal_counts"][id], 1);
        assert!(!list.to_string().contains("暗青色"));
        assert_eq!(
            f.call("projectMemory/proposals", json!({"id":id})).unwrap(),
            proposal
        );
        let mut input = json!({"id":id,"proposal_id":row["id"],"version":1,"title":"主题配色","content":"暗青色","updated_at":note["updated_at"]});
        assert!(f
            .call("projectMemory/mergeProposal", input.clone())
            .is_err());
        assert!(f
            .call("projectMemory/discardProposal", input.clone())
            .is_err());
        input["confirm"] = json!(true);
        let merged = f
            .call("projectMemory/mergeProposal", input.clone())
            .unwrap();
        assert_eq!(merged["entry"]["source"], "user");
        assert_eq!(merged["entry"]["id"], id);
        assert_eq!(merged["entries"][0]["content"], "暗青色");
        assert_eq!(merged["proposal_counts"], json!({}));
        assert!(f.call("projectMemory/mergeProposal", input).is_err());
        let log = f.call("projectMemory/history", json!({"id":id})).unwrap();
        assert_eq!(log["versions"][0]["proposal"]["name"], "移动端");
        assert_eq!(log["versions"][0]["version"], 2);
        let rejected = f
            .call(
                "projectMemory/propose",
                json!({"id":id,"updated_at":merged["entry"]["updated_at"],
            "name":"草案","title":"配色","content":"青绿"}),
            )
            .unwrap();
        let discarded=f.call("projectMemory/discardProposal",json!({"id":id,"proposal_id":rejected["proposals"][0]["id"],"version":1,"confirm":true})).unwrap();
        assert_eq!(discarded["proposals"], json!([]));
        assert_eq!(discarded["current_version"], 2);
    }

    #[tokio::test]
    async fn project_memory_routes_restore_only_against_latest_and_purge_only_when_confirmed() {
        let f = Fixture::new();
        let first = f
            .call(
                "projectMemory/save",
                json!({"title":"访问方式","content":"通过官网","actor":{"via":"team"}}),
            )
            .unwrap()["entry"]
            .clone();
        let id = &first["id"];
        let edit=f.call("projectMemory/save",json!({"id":id,"updated_at":first["updated_at"],"title":"访问方式","content":"通过 CLI"})).unwrap()["entry"].clone();
        let timeline = f.call("projectMemory/history", json!({})).unwrap();
        assert_eq!(timeline["versions"][0]["action"], "edited");
        assert_eq!(timeline["versions"][1]["actor"]["via"], "panel");
        assert!(f
            .call("projectMemory/history", json!({"id":"bogus"}))
            .is_err());
        assert!(f
            .call(
                "projectMemory/rollback",
                json!({"id":id,"version":1,"updated_at":first["updated_at"]})
            )
            .is_err());
        let restored = f
            .call(
                "projectMemory/rollback",
                json!({"id":id,"version":1,"updated_at":edit["updated_at"]}),
            )
            .unwrap();
        assert_eq!(restored["entries"][0], restored["entry"]);
        assert_eq!(restored["entry"]["content"], first["content"]);
        f.call("projectMemory/delete", restored["entry"].clone())
            .unwrap();
        let latest =
            f.call("projectMemory/history", json!({"id":id})).unwrap()["versions"][0].clone();
        assert_eq!(latest["version"], 4);
        assert_eq!(latest["action"], "deleted");
        assert!(f
            .call("projectMemory/purge", latest["entry"].clone())
            .is_err());
        let result = f
            .call(
                "projectMemory/purge",
                json!({"id":id,"updated_at":latest["entry"]["updated_at"],"confirm":true}),
            )
            .unwrap();
        assert_eq!(result["entries"], json!([]));
        assert_eq!(
            f.call("projectMemory/history", json!({})).unwrap()["versions"],
            json!([])
        );
    }

    #[tokio::test]
    async fn project_notes_keep_user_edits_separate_from_automatic_learning() {
        let f = Fixture::new();
        let saved = f
            .call(
                "projectMemory/save",
                json!({"title":"定位","content":"面向开发者"}),
            )
            .unwrap();
        let entry = &saved["entry"];
        let version = json!({"id":entry["id"],"updated_at":entry["updated_at"]});
        f.call("memory/clear", json!({})).unwrap();
        let notes = f.call("projectMemory/list", json!({})).unwrap();
        assert_eq!(notes["workspace"], json!(f.runtime().workspace_root));
        assert_eq!(notes["entries"][0], *entry);
        assert_eq!(notes["review"]["issues"], json!([]));
        // A note ID is not a review issue and cannot be dismissed directly.
        assert!(f
            .call("projectMemory/dismiss", json!({"id":entry["id"]}))
            .is_err());
        assert!(f
            .call(
                "projectMemory/save",
                json!({"id":entry["id"],"title":"定位","content":"已改"})
            )
            .is_err());
        let next = f.call("projectMemory/save",json!({"id":entry["id"],"updated_at":entry["updated_at"],"title":"定位","content":"开发者和小团队"})).unwrap();
        assert!(f.call("projectMemory/delete", version).is_err());
        f.call("projectMemory/delete", next["entry"].clone())
            .unwrap();
        assert!(f.runtime().project_memory.list().unwrap().is_empty());
    }

    #[tokio::test]
    async fn memory_management_remains_available_with_recall_off_and_persists_deletions() {
        let fixture = Fixture::new();
        let runtime = fixture.runtime();
        runtime
            .learn
            .record_tool_outcome("remember fixture", "read_file", true, "observed");
        runtime
            .learn
            .record_task_outcome("task", "run", "remember fixture", 1, true, "verified");
        runtime.learn.try_persist().unwrap();
        fixture
            .call("settings/update", json!({"patch":{"memory_inject":false}}))
            .unwrap();
        let list = fixture.call("memory/list", json!({})).unwrap();
        assert_eq!(list["total"], 1);
        assert_eq!(list["feedback_total"], 1);
        assert_eq!(list["memories"][0]["note"], "observed");
        assert_eq!(
            fixture
                .call("memory/delete", json!({"id":list["memories"][0]["id"]}))
                .unwrap()["deleted"],
            true
        );
        assert!(aris_core::LearnStore::open(runtime.project_memory.home())
            .list()
            .episodes
            .is_empty());
        let clear = fixture.call("memory/clear", json!({})).unwrap();
        assert_eq!(clear["deleted_feedback"], 1);
        let reopened = aris_core::LearnStore::open(runtime.project_memory.home()).list();
        assert!(
            reopened.feedback.is_empty()
                && reopened.weights.is_empty()
                && reopened.sync_pairs.is_empty()
        );
        assert!(fixture
            .call("memory/delete", json!({"id":"missing","kind":"invalid"}))
            .is_err());
    }

    #[tokio::test]
    async fn project_bulk_operations_leave_other_projects_and_legacy_transcripts_alone() {
        let fixture = Fixture::new();
        let runtime = fixture.runtime();
        let here = runtime.sessions.create().read().id.clone();
        let foreign = tempfile::tempdir().unwrap();
        let other = runtime.sessions.insert(Session {
            cwd: Some(foreign.path().to_string_lossy().into_owned()),
            ..Session::new()
        });
        let legacy = runtime.sessions.insert(Session::new());
        let scope = json!({"scope":"project"});
        let export = fixture.call("sessions/export", scope.clone()).unwrap();
        assert_eq!(export["session_count"], 1);
        assert!(export.to_string().contains(&here));
        assert!(!export.to_string().contains(&other.read().id));
        let archived = fixture.call("sessions/archive_all", scope.clone()).unwrap();
        assert_eq!(archived["ids"], json!([here]));
        let deleted = fixture.call("sessions/delete_all", scope).unwrap();
        assert_eq!(deleted["ids"], json!([here]));
        assert!(!other.read().archived);
        assert!(runtime.sessions.get_or_load(&legacy.read().id).is_ok());
        assert_eq!(
            fixture.call("sessions/export", json!({})).unwrap()["session_count"],
            2
        );
    }

    #[tokio::test]
    async fn conversation_management_and_exports_use_full_durable_content() {
        let fixture = Fixture::new();
        let runtime = fixture.runtime();
        let session = runtime.sessions.create();
        let id = session.read().id.clone();
        let at = chrono::Utc::now();
        session.write().append(SessionEvent::UserMessage {
            id: "user".into(),
            text: "完整提问".into(),
            at,
        });
        session.write().append(SessionEvent::AssistantMessage {
            provider_items: None,
            replay_route: None,
            id: "assistant".into(),
            text: "完整回复".into(),
            reasoning: Some("reasoning".into()),
            at,
        });
        session.write().append(SessionEvent::AssistantChunk {
            id: "chunk".into(),
            text: "transient duplicate".into(),
            at,
        });
        session.write().append(SessionEvent::ToolCall {
            id: "call".into(),
            call_id: "call-1".into(),
            name: "read_file".into(),
            arguments: json!({"path":"example"}),
            at,
        });
        let full_result = "long tool result ".repeat(70);
        session.write().append(SessionEvent::ToolResult {
            id: "result".into(),
            call_id: "call-1".into(),
            name: "read_file".into(),
            ok: true,
            content: full_result.clone(),
            at,
        });
        runtime.sessions.persist_now_result(&session).unwrap();
        let name = "中文对话".repeat(100);
        fixture
            .call("sessions/rename", json!({"id":id,"name":name}))
            .unwrap();
        fixture.call("sessions/archive", json!({"id":id})).unwrap();
        let reopened = SessionStore::with_dir(runtime.outer_home.join("sessions"));
        assert!(reopened.get_or_load(&id).unwrap().read().archived);
        assert_eq!(
            reopened.get_or_load(&id).unwrap().read().name.as_deref(),
            Some(name.as_str())
        );
        let stats = fixture.call("settings/get", json!({})).unwrap();
        assert_eq!(stats["storage"]["archived_count"], 1);
        assert_eq!(stats["usage"]["message_count"], 2);
        assert_eq!(stats["usage"]["tool_call_count"], 1);
        assert!(stats["storage"]["session_bytes"].as_u64().unwrap() > 0);
        for format in ["json", "markdown"] {
            let exported = fixture
                .call("sessions/export", json!({"id":id,"format":format}))
                .unwrap();
            let text = exported["content"].as_str().unwrap();
            assert!(text.contains(&full_result));
            assert!(!text.contains("transient duplicate"));
            assert_eq!(exported["session_count"], 1);
        }
        fixture
            .call("sessions/unarchive", json!({"id":id}))
            .unwrap();
        assert!(!session.read().archived);
        fixture.call("sessions/delete", json!({"id":id})).unwrap();
        assert!(runtime.sessions.get_or_load(&id).is_err());
        assert!(runtime.outer_home.join("events/events.jsonl").exists());
        assert!(fixture
            .call("sessions/delete", json!({"id":"../outside"}))
            .is_err());
    }

    #[tokio::test]
    async fn busy_sessions_block_single_and_bulk_mutations_before_any_changes() {
        let fixture = Fixture::new();
        let runtime = fixture.runtime();
        let idle = runtime.sessions.create();
        let busy = runtime.sessions.create();
        let id = busy.read().id.clone();
        let mut task = TaskRecord::new(GoalSpec::new("pending work")).unwrap();
        task.session_id = Some(id.clone());
        let task = runtime.tasks.create_task(task).unwrap();
        for method in [
            "sessions/archive",
            "sessions/unarchive",
            "sessions/delete",
            "sessions/rename",
        ] {
            assert_eq!(
                fixture
                    .call(method, json!({"id":id,"name":"blocked"}))
                    .unwrap_err()
                    .code,
                -32003
            );
        }
        for method in ["sessions/archive_all", "sessions/delete_all"] {
            assert_eq!(fixture.call(method, json!({})).unwrap_err().code, -32003);
            assert!(!idle.read().archived);
            assert_eq!(runtime.sessions.list_ids().len(), 2);
        }
        runtime
            .tasks
            .transition_task(&task.id, TaskState::Cancelled)
            .unwrap();
        let guard = SessionTurnGuard::acquire(runtime, &id).unwrap();
        assert_eq!(
            fixture
                .call("sessions/delete", json!({"id":id}))
                .unwrap_err()
                .code,
            -32003
        );
        drop(guard);
        assert_eq!(
            fixture.call("sessions/archive_all", json!({})).unwrap()["count"],
            2
        );
        assert_eq!(
            fixture.call("sessions/delete_all", json!({})).unwrap()["count"],
            2
        );
        assert!(runtime.sessions.list_ids().is_empty());
    }

    #[tokio::test]
    async fn bulk_disk_failure_reports_completed_subset() {
        let fixture = Fixture::new();
        let runtime = fixture.runtime();
        runtime.sessions.create();
        runtime.sessions.create();
        let ids = runtime.sessions.list_ids();
        let failing = runtime
            .outer_home
            .join("sessions")
            .join(format!("{}.json", ids[1]));
        std::fs::remove_file(&failing).unwrap();
        std::fs::create_dir(&failing).unwrap();
        let error = fixture.call("sessions/delete_all", json!({})).unwrap_err();
        assert_eq!(
            error.data.as_ref().unwrap()["completed_ids"],
            json!([ids[0]])
        );
        assert!(runtime.sessions.get(&ids[1]).is_some());
    }

    #[tokio::test]
    async fn model_facing_catalog_tools_follow_live_memory_preferences_instead_of_disk_cache() {
        let fixture = Fixture::new();
        let runtime = fixture.runtime();
        let skill_path = fixture.root.join("fixture-skill.md");
        std::fs::write(
            &skill_path,
            "---\nname: fixture-skill\ndescription: Example procedure\n---\nUse this procedure.",
        )
        .unwrap();
        let skills = Arc::new(aris_skill::SkillCatalog::new(
            runtime.outer_home.join("meta"),
        ));
        skills
            .mount_path(&skill_path, aris_skill::SkillSource::Runtime)
            .unwrap();
        let plugin_dir = fixture.root.join("fixture-plugin");
        std::fs::create_dir(&plugin_dir).unwrap();
        std::fs::write(
            plugin_dir.join("plugin.json"),
            json!({"id":"fixture-plugin","name":"Example plugin","version":"1.0.0"}).to_string(),
        )
        .unwrap();
        let plugins = Arc::new(aris_plugin::PluginRegistry::new(
            runtime.tools.clone(),
            runtime.outer_home.join("meta"),
        ));
        plugins.mount_dir(&plugin_dir).unwrap();
        let learning = runtime.learn.clone();
        let weights: aris_skill::LearnWeightProvider = Arc::new(move || learning.weights());
        aris_skill::register_skill_tools_with_weights(&runtime.tools, skills, weights.clone());
        aris_plugin::register_plugin_tools_with_weights(&runtime.tools, plugins, weights);
        for _ in 0..8 {
            runtime.learn.record_tool_outcome_detailed(
                "fixture",
                "skill_load",
                Some("fixture-skill"),
                true,
                "loaded",
            );
            runtime.learn.record_tool_outcome(
                "fixture",
                "plugin.fixture-plugin.example",
                true,
                "worked",
            );
        }
        runtime.learn.try_persist().unwrap();
        assert!(std::fs::read_to_string(
            runtime
                .project_memory
                .home()
                .join("meta/learn-weights.json")
        )
        .unwrap()
        .contains("fixture-skill"));
        let (_sender, cancel) = tokio::sync::watch::channel(false);
        let ctx = aris_tools::ToolContext {
            agent_id: "operator".into(),
            cwd: fixture.root.clone(),
            outer_home: runtime.outer_home.clone(),
            workspace_outer: runtime.workspace_outer.clone(),
            cancel,
        };
        let args = json!({"query":"unrelateduniquequery"});
        let mut previous_enabled = Vec::new();
        for enabled in [true, false, true] {
            fixture
                .call(
                    "settings/update",
                    json!({"patch":{"memory_inject":enabled,"memory_generate":false}}),
                )
                .unwrap();
            let mut outputs = Vec::new();
            for tool in ["skill_search", "skill_recommend", "plugin_search"] {
                outputs.push(
                    runtime
                        .tools
                        .get(tool)
                        .unwrap()
                        .call(args.clone(), &ctx)
                        .await
                        .unwrap(),
                );
            }
            assert_eq!(outputs[0].contains("learned:+"), enabled);
            assert_eq!(outputs[2].contains("learned:+"), enabled);
            if enabled && previous_enabled.is_empty() {
                previous_enabled = outputs;
            } else if enabled {
                assert_eq!(outputs, previous_enabled);
            } else {
                assert_ne!(outputs[1], previous_enabled[1]);
            }
        }
        let before = runtime.learn.list().episodes.len();
        runtime
            .tools
            .get("skill_load")
            .unwrap()
            .call(json!({"name":"fixture-skill"}), &ctx)
            .await
            .unwrap();
        runtime.learn.record_tool_outcome_detailed(
            "fixture",
            "skill_load",
            Some("fixture-skill"),
            true,
            "disabled generation",
        );
        assert_eq!(runtime.learn.list().episodes.len(), before);
    }
}
