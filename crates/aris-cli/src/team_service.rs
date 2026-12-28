use anyhow::{Context, Result};
use aris_core::{
    kei::{load_kei_config, save_kei_config, validate_gateway_url, KeiConfig},
    Runtime,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, path::Path, sync::Arc};

pub(crate) mod feedback;
pub(crate) mod recovery;
pub(crate) mod recovery_history;
mod recovery_key;

static KEI_WRITE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

// Missing means a normal inbox batch. An explicitly malformed selection
// (including null) must not silently fall back to an unguarded dispatch.
fn inbox_selection<T: serde::de::DeserializeOwned>(
    params: &Value,
) -> Result<(T, Option<Vec<aris_core::memory_sync::AcceptedReview>>)> {
    let mut params = params.clone();
    let accepted = params
        .as_object_mut()
        .and_then(|p| p.remove("accepted"))
        .map(serde_json::from_value)
        .transpose()?;
    Ok((serde_json::from_value(params)?, accepted))
}

// CLI invocations and the app can run in separate processes. Lock a stable
// sidecar because publication replaces kei.json. Never hold this over HTTP.
pub(crate) struct KeiWrite {
    _file: std::fs::File,
    _local: parking_lot::MutexGuard<'static, ()>,
}

pub(crate) fn lock_kei_write(runtime: &Runtime) -> Result<KeiWrite> {
    lock_kei_home(&runtime.outer_home)
}

pub(crate) fn lock_kei_home(home: &Path) -> Result<KeiWrite> {
    let local = KEI_WRITE.lock();
    std::fs::create_dir_all(home)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(home.join(".kei-settings.lock"))?;
    fs2::FileExt::lock_exclusive(&file)?;
    Ok(KeiWrite {
        _file: file,
        _local: local,
    })
}

fn string<'a>(value: &'a Value, name: &str) -> Result<&'a str> {
    value
        .get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("{name} is required"))
}

pub async fn dispatch(
    runtime: Arc<Runtime>,
    method: &str,
    params: &Value,
) -> Option<Result<Value>> {
    if !method.starts_with("teams/")
        && !method.starts_with("kei/")
        && !method.starts_with("templates/")
    {
        return None;
    }
    Some(handle(runtime, method, params).await)
}

async fn handle(runtime: Arc<Runtime>, method: &str, params: &Value) -> Result<Value> {
    Ok(match method {
        "teams/workflowPreview" => {
            let params = params.clone();
            tokio::task::spawn_blocking(move || feedback::preview(&runtime, &params)).await??
        }
        "teams/feedback" | "teams/feedbackHistory" => {
            let history = method == "teams/feedbackHistory";
            let params = params.clone();
            tokio::task::spawn_blocking(move || feedback::rpc(&runtime, history, &params)).await??
        }
        "kei/recoveryKey" => recovery_key::create(&runtime, params)?,
        "teams/recovery" => recovery::preview(&runtime, params)?,
        "teams/recoveryUsage" => recovery_history::rpc(runtime, params).await?,
        "teams/recover" => recovery::resume(runtime, params).await?,
        "kei/import/start" => crate::kei_import::start(&runtime)?,
        "kei/import/status" => crate::kei_import::status(&runtime),
        "kei/import/cancel" => crate::kei_import::cancel(&runtime, string(params, "import_id")?)?,
        "templates/list" => json!({"templates":aris_core::templates::list(&runtime.outer_home)?}),
        "templates/save" => {
            json!({"template":aris_core::templates::save(&runtime.outer_home,serde_json::from_value(params.get("template").cloned().context("template is required")?)?)?})
        }
        "templates/delete" => {
            aris_core::templates::delete(&runtime.outer_home, string(params, "id")?)?;
            json!({"deleted":true})
        }
        "teams/list" => json!({"teams":runtime.teams.list_with_archived(params["all"] == true)?}),
        "teams/get" => json!({"team":runtime.teams.get(string(params,"id")?)?}),
        // Inspecting a past memory write must never reconcile a running
        // team's state, including after the user switched workspaces.
        "teams/inspect" => {
            anyhow::ensure!(
                params["workspace"].as_str()
                    == Some(runtime.workspace_root.to_string_lossy().as_ref()),
                "当前项目已切换，请在原项目查看分工"
            );
            let team = runtime.teams.inspection(&runtime, string(params, "id")?)?;
            json!({"team": team, "proposal_followup":true, "proposal_followup_retry":true,
                "proposal_followup_route":true})
        }
        "teams/answerProposal" => {
            let mut params = params.clone();
            let admission = tokio::task::spawn_blocking(move || -> Result<Value> {
                let model = string(&params, "model")?.to_owned();
                let revision = string(&params, "revision")?.to_owned();
                let fields = params.as_object_mut().context("缺少转交信息")?;
                fields.remove("model");
                fields.remove("revision");
                let request: aris_core::harness::ProposalFollowup =
                    serde_json::from_value(params).context("请重新打开原稿并核对转交信息")?;
                anyhow::ensure!(
                    runtime.workspace_root.to_str() == Some(request.workspace.as_str()),
                    "当前项目已变化，请重新打开备选方案"
                );
                // Keep the selected local KEI route stable across admission.
                // No HTTP request or model call is made under this guard.
                let _guard = lock_kei_write(&runtime)?;
                let config = load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
                let snapshot = local_snapshot(&runtime.outer_home, &config)?;
                let profile = &snapshot["profile_status"][request.requested_profile_id()];
                anyhow::ensure!(
                    snapshot["revision"] == revision
                        && profile["state"] == "ready"
                        && profile["model"] == model,
                    "KEI 模型或配置已变化，请重新核对原作者。"
                );
                let team = runtime.teams.answer_proposal(runtime.clone(), &request)?;
                Ok(json!({"accepted":true,"team":team}))
            })
            .await?;
            // answer_proposal returns Err only before the dispatch commits.
            // Join errors and transport failures have an unknown outcome.
            match admission {
                Ok(receipt) => receipt,
                Err(error) => json!({"accepted":false,"rejected":true,"reason":error.to_string()}),
            }
        }
        "teams/deliverable" => {
            let team = runtime.teams.get(string(params, "id")?)?;
            json!({"delivery":aris_core::synthesis::deliverable(&runtime, &team)?})
        }
        "teams/reviewFixes" | "teams/applyReviewFixes" => {
            let params = params.clone();
            let send = method == "teams/applyReviewFixes";
            tokio::task::spawn_blocking(move || {
                let _guard = send.then(|| lock_kei_write(&runtime)).transpose()?;
                let config = load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
                let routes = local_snapshot(&runtime.outer_home, &config)?;
                aris_core::workflow_reviewer::review_fixes(runtime, params, send, &routes)
            })
            .await??
        }
        "teams/previewRevision" | "teams/reviseEdition" => {
            let params = params.clone();
            let send = method == "teams/reviseEdition";
            tokio::task::spawn_blocking(move || crate::team_revision::handle(runtime, params, send))
                .await??
        }
        "teams/revisionChanges" | "teams/revisionTurns" => {
            let turns = method == "teams/revisionTurns";
            let params = params.clone();
            tokio::task::spawn_blocking(move || {
                crate::team_revision_changes::inspect(&runtime, params, turns)
            })
            .await??
        }
        "teams/resultEditions" => {
            let params = params.clone();
            tokio::task::spawn_blocking(move || crate::team_editions::inspect(&runtime, params))
                .await??
        }
        "teams/resultInbox" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Scope {
                workspace: String,
            }
            let scope: Scope =
                serde_json::from_value(params.clone()).context("请指定收件箱所在项目")?;
            anyhow::ensure!(
                runtime.workspace_root.to_str() == Some(&scope.workspace),
                "当前项目已切换，请刷新协商收件箱"
            );
            tokio::task::spawn_blocking(move || aris_core::tunnel::result_threads::inbox(&runtime))
                .await??
        }
        "teams/organizeInbox" => {
            let change = params.clone();
            tokio::task::spawn_blocking(move || {
                aris_core::tunnel::result_threads::organize_inbox(&runtime, &change)
            })
            .await??
        }
        "teams/resultThreads" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Participant {
                workspace: String,
                team_id: String,
                agent_id: String,
                session_id: String,
                tunnel_id: Option<String>,
                message_id: Option<String>,
            }
            let role: Participant =
                serde_json::from_value(params.clone()).context("请指定项目、团队和协商角色会话")?;
            anyhow::ensure!(
                runtime.workspace_root.to_string_lossy() == role.workspace,
                "当前项目已切换，请回到原项目查看成果协商"
            );
            // A malformed inbox selection must never become the unrestricted
            // participant view, including when either identifier is null.
            if params.get("tunnel_id").is_some() || params.get("message_id").is_some() {
                anyhow::ensure!(
                    role.tunnel_id
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                        && role
                            .message_id
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty()),
                    "请同时指定协商通道和末条消息"
                );
            }
            tokio::task::spawn_blocking(move || {
                if let (Some(thread), Some(message)) = (role.tunnel_id, role.message_id) {
                    return aris_core::tunnel::result_threads::inspect_pending(
                        &runtime,
                        &role.team_id,
                        &role.agent_id,
                        &role.session_id,
                        &thread,
                        &message,
                    );
                }
                aris_core::tunnel::result_threads::inspect(
                    &runtime,
                    &role.team_id,
                    &role.agent_id,
                    &role.session_id,
                )
            })
            .await??
        }
        "teams/resultReaders" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Publication {
                workspace: String,
                team_id: String,
                agent_id: String,
                session_id: String,
                run_id: String,
            }
            let target: Publication =
                serde_json::from_value(params.clone()).context("请指定项目和完整的交付版本")?;
            anyhow::ensure!(
                runtime.workspace_root.to_string_lossy() == target.workspace,
                "当前项目已切换，请在交付所在项目查看读取记录"
            );
            tokio::task::spawn_blocking(move || {
                aris_core::project_results::readers(
                    &runtime,
                    &target.team_id,
                    &target.agent_id,
                    &target.session_id,
                    &target.run_id,
                )
            })
            .await??
        }
        "teams/resultLink" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Link {
                workspace: String,
                session_id: String,
                turn_id: String,
                result_id: String,
                current_id: String,
            }
            let link: Link =
                serde_json::from_value(params.clone()).context("请指定读取轮次和交付版本")?;
            anyhow::ensure!(
                runtime.workspace_root.to_string_lossy() == link.workspace,
                "当前项目已切换，请回到原项目核对交付"
            );
            tokio::task::spawn_blocking(move || {
                aris_core::project_results::link(
                    &runtime,
                    &link.session_id,
                    &link.turn_id,
                    &link.result_id,
                    &link.current_id,
                )
            })
            .await??
        }
        "teams/compareResult" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Read {
                session_id: String,
                turn_id: String,
                result_id: String,
            }
            let read: Read =
                serde_json::from_value(params.clone()).context("请指定接收会话、轮次和成果编号")?;
            tokio::task::spawn_blocking(move || {
                aris_core::project_results::compare(
                    &runtime,
                    &read.session_id,
                    &read.turn_id,
                    &read.result_id,
                )
            })
            .await??
        }
        "teams/memoryImpact" => {
            let id = string(params, "id")?.to_owned();
            let report = tokio::task::spawn_blocking(move || {
                aris_core::synthesis::impact::memory_impact(&runtime, &id)
            })
            .await??;
            serde_json::to_value(report)?
        }
        "teams/impact" => {
            let id = string(params, "id")?.to_owned();
            let impact =
                tokio::task::spawn_blocking(move || runtime.teams.delivery_impact(&runtime, &id))
                    .await??;
            json!({"impact":impact})
        }
        "teams/estimateInbox" => {
            use aris_core::synthesis::impact::estimate::{self, Target};
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Selection {
                revisions: Vec<estimate::Revision>,
                with_billing: bool,
            }
            let (
                Selection {
                    revisions,
                    with_billing,
                },
                accepted,
            ) = inbox_selection(params).context("请先核对待审中心的团队和版本")?;
            let quote = match accepted {
                Some(items) => {
                    aris_core::memory_sync::estimate_accepted(
                        runtime,
                        items,
                        revisions,
                        with_billing,
                    )
                    .await?
                }
                None => estimate::run(runtime, Target::Inbox { revisions }, with_billing).await?,
            };
            serde_json::to_value(quote)?
        }
        "teams/startInboxQueue" => {
            use aris_core::synthesis::impact::queue;
            let (request, accepted) = inbox_selection(params).context("请先预估并确认所选团队")?;
            let queue = match accepted {
                Some(items) => queue::start_accepted(runtime, request, items).await?,
                None => queue::start_inbox(runtime, request).await?,
            };
            json!({"queue":queue})
        }
        "teams/estimateRefresh" => {
            use aris_core::synthesis::impact::estimate::{self, Target};
            let billing = params["with_billing"]
                .as_bool()
                .context("请选择是否核对历史账单")?;
            let target = match (params.get("id"), params.get("memory_id")) {
                (Some(_), None) => Target::Team {
                    id: string(params, "id")?.into(),
                    revision: Some(string(params, "revision")?.into()),
                },
                (None, Some(_)) => Target::Memory {
                    id: string(params, "memory_id")?.into(),
                    latest_updated_at: Some(string(params, "latest_updated_at")?.into()),
                    revisions: if billing {
                        Some(
                            serde_json::from_value(params["revisions"].clone())
                                .context("请先预估各团队的用量")?,
                        )
                    } else {
                        None
                    },
                },
                _ => anyhow::bail!("请选择一项团队交付或项目记忆"),
            };
            serde_json::to_value(estimate::run(runtime, target, billing).await?)?
        }
        "teams/startRefreshQueue" => {
            let request =
                serde_json::from_value(params.clone()).context("请先预估用量并选择要更新的团队")?;
            let queue = aris_core::synthesis::impact::queue::start(runtime, request).await?;
            json!({"queue":queue})
        }
        "teams/previewRefreshResume" => {
            let id = string(params, "id")?.to_owned();
            let plan = aris_core::synthesis::impact::queue::preview_resume(runtime, id).await?;
            serde_json::to_value(plan)?
        }
        "teams/resumeRefreshQueue" => {
            let request =
                serde_json::from_value(params.clone()).context("请先检查待办并选择要续办的团队")?;
            let queue = aris_core::synthesis::impact::queue::resume(runtime, request).await?;
            json!({"queue":queue})
        }
        "teams/refreshQueue" => {
            let queue = crate::team_queue::status(runtime).await?;
            json!({"queue":queue})
        }
        "teams/refreshQueueHistory" => {
            anyhow::ensure!(
                params.as_object().is_some_and(|fields| fields.is_empty()),
                "历史批次仅查询当前项目，请传入空对象"
            );
            crate::team_queue::history::list(runtime).await?
        }
        "teams/reviewUsage" => crate::team_queue::review_usage::rpc(runtime, params).await?,
        "teams/refreshQueueUsage" => {
            // Require a named object and an explicit boolean. Serde's struct
            // deserializer can also accept positional arrays without this check.
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Query {
                id: String,
                with_billing: bool,
            }
            anyhow::ensure!(params.is_object(), "查询用量需要队列编号和是否核对账单");
            let query: Query = serde_json::from_value(params.clone())
                .context("请提供队列编号 id 和布尔值 with_billing")?;
            let id = crate::team_queue::queue_id(&query.id).map_err(anyhow::Error::msg)?;
            let report =
                aris_core::synthesis::impact::queue::usage(runtime, Some(id), query.with_billing)
                    .await?;
            serde_json::to_value(report)?
        }
        "teams/stopRefreshQueue" => {
            let id = string(params, "id")?.to_owned();
            let queue = crate::team_queue::stop(runtime, id).await?;
            json!({"queue":queue})
        }
        "teams/refreshAffected" => {
            let id = string(params, "id")?.to_owned();
            let revision = string(params, "revision")?.to_owned();
            let team = tokio::task::spawn_blocking(move || {
                runtime
                    .teams
                    .refresh_affected(runtime.clone(), &id, &revision)
            })
            .await??;
            json!({"accepted":true,"team":team})
        }
        "teams/plan" => json!({"team":crate::team_planner::plan(&runtime,params).await?}),
        "teams/admin" => {
            json!({"accepted":true,"team":crate::team_planner::admin(runtime.clone(),params).await?})
        }
        "teams/model" => json!({"team":runtime.teams.set_model(
            &runtime, string(params,"id")?, string(params,"agent_id")?, string(params,"profile_id")?
        )?}),
        "teams/create" => crate::team_budget::create(runtime, params).await?,
        "teams/setBudget" => crate::team_budget::set(runtime, params).await?,
        "teams/run" => {
            json!({"accepted":true,"team":runtime.teams.start_all(runtime.clone(),string(params,"id")?)?})
        }
        "teams/cancel" => json!({"team":runtime.teams.cancel(string(params,"id")?)?}),
        "teams/message" => {
            let id = string(params, "id")?;
            let agent = match params.get("agent_id") {
                None | Some(Value::Null) => None,
                Some(Value::String(value)) if !value.is_empty() => Some(value.as_str()),
                _ => anyhow::bail!("agent_id must be a nonempty string or null"),
            };
            let cascade = params.get("cascade").and_then(Value::as_bool) == Some(true);
            let message = string(params, "message")?;
            let team = runtime
                .teams
                .submit_followup(id, agent, message, cascade)
                .await?;
            // Bind explicit user declarations before the next worker turn.
            // Never interpret a generated worker brief as a user-authored note.
            let actor = aris_core::project_memory::Actor::user_team(&team, agent);
            let receipt = runtime.remember_declaration_as(message, actor);
            if matches!(team.status.as_str(), "running" | "cancelling") {
                json!({"accepted":true,"team":team,"project_memory_receipt":receipt})
            } else {
                // A just-completed run may still own its lock for a few milliseconds.
                let mut retries = 0;
                let team = loop {
                    match runtime.teams.start(runtime.clone(), id) {
                        Ok(team) => break team,
                        Err(error) if error.to_string().contains("already running") => {
                            let current = runtime.teams.get(id)?;
                            if matches!(current.status.as_str(), "running" | "cancelling") {
                                break current;
                            }
                            if retries >= 10 {
                                return Err(error);
                            }
                            retries += 1;
                            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                        }
                        Err(error) => return Err(error),
                    }
                };
                json!({"accepted":true,"team":team,"project_memory_receipt":receipt})
            }
        }
        "teams/checkpoint" => {
            json!({"team":runtime.teams.checkpoint(string(params,"id")?,string(params,"label")?)?})
        }
        "teams/restore" => {
            json!({"team":runtime.teams.restore(string(params,"id")?,string(params,"checkpoint_id")?)?})
        }
        "teams/handoff" => {
            let id = string(params, "id")?;
            runtime.teams.handoff(
                id,
                string(params, "from")?,
                string(params, "to")?,
                params
                    .get("instruction")
                    .and_then(Value::as_str)
                    .unwrap_or("Continue from the previous agent's deliverable"),
            )?;
            json!({"accepted":true,"team":runtime.teams.start(runtime.clone(),id)?})
        }
        "kei/config" => kei_status(&runtime)?,
        "kei/routing" | "kei/routing/prices" => {
            crate::team_planner::routing::report(runtime, method == "kei/routing/prices").await?
        }
        "kei/health" | "kei/health/reset" => {
            let reset = if method == "kei/health/reset" {
                Some((
                    string(params, "profile_id")?.to_owned(),
                    string(params, "revision")?.to_owned(),
                ))
            } else {
                None
            };
            tokio::task::spawn_blocking(move || {
                kei_health(&runtime.outer_home, &runtime.config.kei, reset)
            })
            .await??
        }
        "kei/update" | "kei/credential" | "kei/failover" => {
            let _guard = lock_kei_write(&runtime)?;
            let mut config = load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
            if params.get("revision").is_some() {
                check_revision(&runtime.outer_home, &config, string(params, "revision")?)?;
            }
            if method == "kei/credential" {
                config.api_key_env = new_credential_name();
                publish_kei(&runtime, &config, Some(string(params, "api_key")?))?;
            } else if method == "kei/failover" {
                let id = string(params, "profile_id")?;
                let ids = serde_json::from_value(params["fallback_profile_ids"].clone())
                    .context("请传入有序的备用档案 ID 列表，清空时使用空数组")?;
                if crate::kei_failover::replace(&mut config, id, ids)? {
                    publish_kei(&runtime, &config, None)?;
                }
            } else {
                if let Some(url) = params.get("base_url") {
                    config.base_url = url
                        .as_str()
                        .context("base_url must be a string")?
                        .to_owned();
                    validate_gateway_url(&config.base_url)?;
                }
                if let Some(profiles) = params.get("profiles") {
                    // Keep private server-only fields when the settings form
                    // round-trips the public subset of an existing profile.
                    let mut next: Vec<aris_core::kei::ModelProfileConfig> =
                        serde_json::from_value(profiles.clone())?;
                    for (raw, p) in profiles
                        .as_array()
                        .context("profiles must be an array")?
                        .iter()
                        .zip(&mut next)
                    {
                        if let Some(old) = config.profiles.iter().find(|old| old.id == p.id) {
                            if raw.get("extra_body").is_none() {
                                p.extra_body = old.extra_body.clone();
                            }
                            if raw.get("instructions").is_none() {
                                p.instructions = old.instructions.clone();
                            }
                            // Older settings forms omit this property. Only
                            // an explicit [] removes an existing backup list.
                            if raw.get("fallback_profile_ids").is_none() {
                                p.fallback_profile_ids.clone_from(&old.fallback_profile_ids);
                            }
                        }
                    }
                    config.profiles = next;
                }
                publish_kei(&runtime, &config, None)?;
            }
            config_snapshot(&runtime, &config)?
        }
        "kei/models" => {
            let config = load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
            let key = config
                .key(&runtime.outer_home)
                .context("请先配置 KEI API 密钥")?;
            let resolved = config.resolved_base_url();
            validate_gateway_url(&resolved)?;
            let base = aris_core::kei::api_root(&resolved);
            let url = if base.ends_with("/v1") {
                format!("{base}/models")
            } else {
                format!("{base}/v1/models")
            };
            let response = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
                .build()?
                .get(url)
                .bearer_auth(key)
                .send()
                .await?;
            anyhow::ensure!(
                response.status().is_success(),
                "KEI model discovery returned HTTP {}",
                response.status()
            );
            let body: Value = response.json().await?;
            let models = body
                .get("data")
                .and_then(Value::as_array)
                .context("KEI /models returned no data array")?;
            json!({"models":models.iter().filter_map(|m|m.get("id").and_then(Value::as_str).map(|id|json!({"id":id,"owned_by":m.get("owned_by")}))).collect::<Vec<_>>()})
        }
        _ => anyhow::bail!("unknown ARIS method: {method}"),
    })
}

pub(crate) fn new_credential_name() -> String {
    format!(
        "ARIS_KEY_{}",
        uuid::Uuid::new_v4().simple().to_string().to_uppercase()
    )
}

// Called with KeiWrite held. Stage each new credential under a fresh name,
// then publish a single atomic document. Existing references remain usable.
pub(crate) fn publish_kei(runtime: &Runtime, config: &KeiConfig, key: Option<&str>) -> Result<()> {
    config.validate()?;
    if let Some(value) = key {
        aris_core::credentials::save_named_api_key(
            &runtime.outer_home,
            &config.api_key_env,
            value,
        )?;
    }
    if let Err(err) = save_kei_config(&runtime.outer_home, config) {
        if key.is_some() {
            let _ = std::fs::remove_file(
                runtime
                    .outer_home
                    .join("credentials.d")
                    .join(&config.api_key_env),
            );
        }
        return Err(err);
    }
    runtime.refresh_kei_projects(config);
    Ok(())
}

fn public_profiles(config: &KeiConfig) -> Result<Value> {
    let mut profiles = serde_json::to_value(&config.profiles)?;
    if let Some(rows) = profiles.as_array_mut() {
        for row in rows.iter_mut().filter_map(Value::as_object_mut) {
            row.remove("extra_body");
            row.remove("instructions");
            row.entry("fallback_profile_ids")
                .or_insert_with(|| json!([]));
        }
    }
    Ok(profiles)
}

/// Inspect local bindings only. A working gateway key says nothing about
/// profiles that specify their own key (and vice versa).
fn profile_status(home: &Path, config: &KeiConfig) -> (bool, Value) {
    let mut statuses = serde_json::Map::new();
    let mut credentials = HashMap::new();
    let gateway_url = config.resolved_base_url();
    // Only the implicit KEI_API_KEY may use the legacy credentials.env.
    let gateway_key = (config.api_key_env != "KEI_API_KEY").then_some(config.api_key_env.as_str());
    let defaults = aris_llm::LlmConfig::default();
    for profile in &config.profiles {
        let own_key = profile.api_key_env.as_deref();
        let mut status = json!({"key_source":if own_key.is_some() {"profile"} else {"gateway"}});
        let url = profile.base_url.as_deref().unwrap_or(&gateway_url).trim();
        let model = if profile.model.trim().is_empty() {
            std::env::var(format!(
                "KEI_MODEL_{}",
                profile.family.id().to_ascii_uppercase()
            ))
            .unwrap_or_default()
        } else {
            profile.model.clone()
        };
        let model = model.trim();
        let state = if validate_gateway_url(url).is_err() || model.chars().any(char::is_control) {
            "invalid"
        } else if model.is_empty() {
            "missing_model"
        } else {
            // The loaded catalog has already passed validation. Resolve each
            // distinct credential once, keeping only a boolean in this snapshot.
            let ready = credentials
                .entry(own_key.or(gateway_key))
                .or_insert_with(|| profile.resolve(config, &defaults, home).is_ok());
            if *ready {
                let route = aris_llm::LlmConfig {
                    backend: aris_llm::LlmBackend::Kei,
                    model_family: Some(profile.family),
                    base_url: url.to_owned(),
                    model: model.to_owned(),
                    ..Default::default()
                }
                .with_protocol(profile.protocol);
                status["model"] = json!(route.model);
                status["protocol"] = json!(route.protocol);
                "ready"
            } else {
                "missing_key"
            }
        };
        status["state"] = json!(state);
        statuses.insert(profile.id.clone(), status);
    }
    let configured = credentials
        .get(&gateway_key)
        .copied()
        .unwrap_or_else(|| config.key(home).is_some());
    (configured, Value::Object(statuses))
}

fn config_revision(
    home: &Path,
    config: &KeiConfig,
    profiles: &Value,
    status: &Value,
    configured: bool,
) -> Result<String> {
    // The token covers public settings and file change stamps, never key
    // material or a digest of the secret. New keys have fresh references.
    let mut digest = Sha256::new();
    digest.update(serde_json::to_vec(&(
        &config.base_url,
        &config.api_key_env,
        profiles,
        status,
        configured,
    ))?);
    let refs: std::collections::BTreeSet<_> = config
        .profiles
        .iter()
        .filter_map(|p| p.api_key_env.as_deref())
        .chain(std::iter::once(config.api_key_env.as_str()))
        .collect();
    let files = refs.into_iter().filter_map(|name| {
        if name == "KEI_API_KEY" {
            Some(aris_core::credentials::credentials_path(home))
        } else if name.starts_with("ARIS_KEY_") {
            Some(home.join("credentials.d").join(name))
        } else {
            None
        }
    });
    for path in files.chain(std::iter::once(home.join("kei.json"))) {
        let stamp = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|t| t.as_nanos())
            .unwrap_or_default();
        digest.update(stamp.to_le_bytes());
    }
    Ok(hex::encode(digest.finalize()))
}

fn check_revision(home: &Path, config: &KeiConfig, expected: &str) -> Result<()> {
    let profiles = public_profiles(config)?;
    let (configured, status) = profile_status(home, config);
    anyhow::ensure!(
        config_revision(home, config, &profiles, &status, configured)? == expected,
        "KEI 配置已被其他窗口更新，请刷新后重试"
    );
    Ok(())
}

pub(crate) fn kei_health(
    home: &Path,
    fallback: &KeiConfig,
    reset: Option<(String, String)>,
) -> Result<Value> {
    // Reset only the saved route under the same lock as edits and rotations.
    let _guard = reset.as_ref().map(|_| lock_kei_home(home)).transpose()?;
    let config = load_kei_config(home, fallback)?;
    if let Some((id, revision)) = reset {
        check_revision(home, &config, &revision)?;
        config.reset_health(&id, home)?;
    }
    Ok(json!({"health":config.health(home)}))
}

pub(crate) fn local_snapshot(home: &Path, config: &KeiConfig) -> Result<Value> {
    let profiles = public_profiles(config)?;
    let (configured, status) = profile_status(home, config);
    let revision = config_revision(home, config, &profiles, &status, configured)?;
    let mut snapshot = json!({"base_url":config.base_url,"profiles":profiles,
        "configured":configured,"profile_status":status,"revision":revision});
    // Cooldown countdowns and probe leases are live observations, not edits.
    let health = config.health(home);
    if !health.is_empty() {
        snapshot["health"] = serde_json::to_value(health)?;
    }
    Ok(snapshot)
}

fn config_snapshot(runtime: &Runtime, config: &KeiConfig) -> Result<Value> {
    let mut snapshot = local_snapshot(&runtime.outer_home, config)?;
    let model = runtime.llm.config();
    snapshot["effective_model"] = json!({"name":model.model,"backend":model.backend.label(),
        "ready":runtime.llm.is_ready(),"local":model.backend.is_local()});
    Ok(snapshot)
}

pub fn kei_status(runtime: &Runtime) -> Result<Value> {
    let _guard = KEI_WRITE.lock();
    let config = load_kei_config(&runtime.outer_home, &runtime.config.kei)?;
    runtime.refresh_kei_chat(&config);
    config_snapshot(runtime, &config)
}
