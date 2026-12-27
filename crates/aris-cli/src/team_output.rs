use anyhow::Result;
use aris_core::{
    harness::{Team, TeamAgent},
    is_standalone_json_reply,
    synthesis::{DeliveryKind, DeliverySource},
};
use clap::ValueEnum;
use std::{collections::HashSet, path::Path};

pub(crate) mod assists;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub(crate) enum Format {
    Text,
    Json,
}

pub(crate) fn text_requested(format: Option<Format>, terminal: bool) -> bool {
    format.map_or(terminal, |format| format == Format::Text)
}

pub(crate) fn category_label(category: &str) -> &str {
    match category {
        "coding" => "编程",
        "research" => "调研",
        "writing" => "写作",
        "review" => "审查",
        "analysis" => "分析",
        "media" => "多媒体",
        "general" => "通用",
        other => other,
    }
}

pub(crate) fn partner_labels(inputs: &[aris_core::model_evidence::Partner]) -> String {
    inputs
        .iter()
        .map(|p| format!("{} {}", category_label(&p.category), p.model))
        .collect::<Vec<_>>()
        .join(" + ")
}

pub(crate) fn efficiency_label(row: aris_core::model_evidence::PartnerEfficiency) -> String {
    let time = match row.median_ms {
        0..=999 => format!("{} 毫秒", row.median_ms),
        1000..=59999 => format!("{:.2} 秒", row.median_ms as f64 / 1000.),
        ms => format!("{} 分 {} 秒", ms / 60_000, ms / 1000 % 60),
    };
    let mut parts = vec![
        if row.samples == 1 {
            "下游整轮".into()
        } else {
            format!("下游 {} 轮中位数", row.samples)
        },
        time,
        format!("{} 次请求", row.median_requests),
    ];
    if let Some(tokens) = row.median_tokens {
        parts.push(format!("{tokens} Token"));
    }
    if let Some(micro) = row.median_cost_microusd {
        parts.push(format!(
            "KEI 公开价估算 ${}.{:06}",
            micro / 1_000_000,
            micro % 1_000_000
        ));
    }
    parts.join(" · ")
}

pub(crate) fn choice_reason(
    mode: aris_core::harness::SelectionMode,
    reason: Option<aris_core::harness::SelectionReason>,
    paired: Option<&aris_core::model_evidence::Collaboration>,
    has_quality: bool,
    has_key_fit: bool,
    has_load: bool,
) -> &'static str {
    use aris_core::harness::{SelectionMode, SelectionReason as Reason};
    match mode {
        SelectionMode::Admin => "Admin 指定",
        SelectionMode::Fixed => "用户固定",
        SelectionMode::Auto => match reason {
            Some(Reason::Only) => "唯一可用档案",
            Some(Reason::Vision) => "支持视觉输入",
            Some(Reason::Health) => "避开冷却或恢复中的线路",
            Some(Reason::Outcome) => "同类任务完成与验证记录",
            Some(Reason::Collaboration)
                if paired.is_some_and(|row| row.adopted.saturating_add(row.revise) >= 3) =>
            {
                "与计划上游搭配时，同类交付的采纳率较高"
            }
            Some(Reason::Quality) if has_quality => "同类交付的用户采纳率较高",
            Some(Reason::PartnerTime) => "相同搭档下的整轮交付更快",
            Some(Reason::PartnerCost) => "相同搭档下的整轮交付预估费用更低",
            Some(Reason::Time) => "单次调用耗时较短",
            Some(Reason::Price) => "参考价较低",
            Some(Reason::Budget) => "预计占用预算比例较低",
            Some(Reason::KeyQuota) if has_key_fit => "优先选择额度预计够用的 Key",
            Some(Reason::Load) => "同批角色分散到不同模型",
            Some(Reason::RouteLoad) if has_load => "优先选择负载较低的线路",
            Some(Reason::Default) => "沿用默认档案",
            Some(Reason::Order) => "按档案顺序选择",
            _ => "本地自动推荐",
        },
    }
}

/// Keep dispatch metadata in its own read-only view, out of public answers.
pub(crate) fn render_choices(team: &Team) -> String {
    use aris_core::harness::{admin_workers, SelectionMode, SelectionReason as Reason};
    let mut lines = vec!["选模依据 · 创建角色时的记录".to_owned()];
    for agent in admin_workers(team) {
        let Some(choice) = agent
            .model_choice
            .as_ref()
            .filter(|c| c.profile_id == agent.profile_id && !c.model.trim().is_empty())
        else {
            lines.push(format!("{} · 当前档案没有选模记录", agent.name));
            continue;
        };
        let load = choice
            .route_load
            .as_ref()
            .filter(|s| s.active_model <= s.active_key && s.parallel_model <= s.parallel_key);
        let paired = choice.collaboration.as_ref().filter(|row| {
            !row.inputs.is_empty()
                && row.category == choice.category
                && (row.adopted > 0 || row.revise > 0)
        });
        let mode = choice_reason(
            choice.mode,
            choice.reason,
            paired,
            choice.quality.is_some(),
            choice.key_fit.is_some(),
            load.is_some(),
        );
        lines.push(format!("{} · {} · {mode}", agent.name, choice.model));
        if let Some(row) = paired {
            lines.push(format!(
                "  计划搭档 · {} → {} {} · 同组合下游交付已采纳 {} 份 · 需返工 {} 份",
                partner_labels(&row.inputs),
                category_label(&choice.category),
                choice.model,
                row.adopted,
                row.revise
            ));
            if let Some(stats) = row.efficiency {
                lines.push(format!("  {}", efficiency_label(stats)));
            }
        }
        if let Some(q) = choice.quality.filter(|q| q.adopted > 0 || q.revise > 0) {
            lines.push(format!(
                "  本项目同类交付 · 已采纳 {} 份 · 需返工 {} 份",
                q.adopted, q.revise
            ));
        }
        if let Some(s) = load.filter(|s| {
            s.active_key != 0
                || s.parallel_key != 0
                || choice.mode == SelectionMode::Auto && choice.reason == Some(Reason::RouteLoad)
        }) {
            lines.push(format!(
                "  派工时本机当前项目 · 此 Key 有 {} 个进行中的请求（本模型 {} 个） · 同层另有 {} 个角色共用此 Key（本模型 {} 个）",
                s.active_key, s.active_model, s.parallel_key, s.parallel_model
            ));
        }
    }
    if lines.len() == 1 {
        lines.push("团队尚未创建工作角色。".into());
    }
    lines.join("\n")
}

/// Only turns finished since this invocation can contribute a public answer.
pub(crate) fn render(
    team: &Team,
    round_start: usize,
    admin_request: Option<&str>,
    mut delivery: impl FnMut(&TeamAgent) -> Result<Option<DeliverySource>>,
) -> Result<String> {
    let events = team.events.get(round_start..).unwrap_or_default();
    let admin = team
        .admin
        .as_ref()
        .filter(|admin| Some(admin.request_id.as_str()) == admin_request);
    let direct_answer = admin.filter(|admin| {
        admin.phase == "answered" && events.iter().any(|e| e.kind == "admin_answered")
    });
    if let Some(admin) = direct_answer
        .filter(|a| !a.response.trim().is_empty() && !is_standalone_json_reply(&a.response))
    {
        return Ok(admin.response.clone());
    }
    let mut sections = Vec::new();
    let ended: HashSet<_> = events
        .iter()
        .filter(|e| matches!(e.kind.as_str(), "agent_finished" | "agent_error"))
        .filter_map(|e| e.agent_id.as_deref())
        .collect();
    if team.status == "waiting_input" {
        sections.push("任务已暂停，等待补充信息。".into());
        for role in team.agents.iter().filter(|r| r.status == "waiting_input") {
            let question = role.output.trim();
            sections.push(
                format!("{} [{}]\n{}", role.name, role.id, question)
                    .trim_end()
                    .to_owned(),
            );
        }
    }
    if matches!(team.status.as_str(), "failed" | "cancelled") {
        sections.push(
            if team.status == "cancelled" {
                "任务已取消。"
            } else {
                "任务未完成。"
            }
            .into(),
        );
        if let Some(reason) = admin.and_then(|admin| admin.error.as_deref()) {
            sections.push(reason.to_owned());
        }
        for role in team
            .agents
            .iter()
            .filter(|r| ended.contains(r.id.as_str()) && r.status == "failed")
        {
            if let Some(error) = &role.error {
                sections.push(format!("{} · {error}", role.name));
            }
        }
    }
    let finished: Vec<_> = team
        .agents
        .iter()
        .filter(|role| ended.contains(role.id.as_str()) && role.status == "completed")
        .collect();
    let mut publications: Vec<_> = finished
        .iter()
        .copied()
        .filter(|role| {
            matches!(
                role.delivery,
                Some(DeliveryKind::Final | DeliveryKind::Independent)
            ) || !finished
                .iter()
                .any(|other| other.depends_on.contains(&role.id))
        })
        .collect();
    publications.sort_by_key(|role| role.delivery != Some(DeliveryKind::Final));
    let label_roles = publications.len() > 1;
    for role in publications {
        let Some(source) = delivery(role)? else {
            sections.push(format!("{} 的本轮交付缺少可核对的快照。", role.name));
            continue;
        };
        let mut contents = Vec::new();
        for artifact in &source.artifacts {
            let extension = Path::new(&artifact.path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if matches!(extension.as_str(), "md" | "markdown" | "txt" | "rst")
                && !artifact.text.trim().is_empty()
                && !is_standalone_json_reply(&artifact.text)
            {
                contents.push(format!("{}\n\n{}", artifact.path, artifact.text));
            } else {
                contents.push(format!("已生成 {}", artifact.path));
            }
        }
        let structured_answer = is_standalone_json_reply(&source.text);
        if !source.text.trim().is_empty()
            && !structured_answer
            && !source.artifacts.iter().any(|a| a.text == source.text)
        {
            contents.insert(0, source.text);
        }
        if contents.is_empty() {
            let message = if structured_answer {
                "本轮已完成，结果以结构化数据保存。"
            } else {
                "本轮已完成，没有文字交付。"
            };
            contents.push(message.to_owned());
        }
        if label_roles {
            contents.insert(0, role.name.clone());
        }
        sections.push(contents.join("\n\n"));
    }
    if sections.is_empty() {
        sections.push(
            if direct_answer.is_some_and(|a| is_standalone_json_reply(&a.response)) {
                "本轮管理员回答已保存为结构化数据。".into()
            } else {
                "本轮没有新增交付。".into()
            },
        );
    }
    Ok(sections.join("\n\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn role(id: &str, kind: Option<&str>, depends_on: &[&str]) -> Value {
        json!({"id":id,"name":id,"profile_id":"kei","delivery":kind,"depends_on":depends_on,"status":"completed","output":"old stream"})
    }
    fn team(roles: Vec<Value>, events: &[&str]) -> Team {
        serde_json::from_value(json!({"id":"test","name":"test","goal":"test","status":"completed",
            "agents":roles,"files":[],"handoffs":[],"messages":[],"checkpoints":[],"created_at":"now",
            "events":events.iter().map(|id|json!({"at":"now","agent_id":id,"kind":"agent_finished","message":"finished"})).collect::<Vec<_>>()})).unwrap()
    }
    fn answer(agent: &TeamAgent) -> Result<Option<DeliverySource>> {
        Ok(Some(serde_json::from_value(json!({
            "agent_id":agent.id,"session_id":"s","run_id":"r","task_id":"k","turn_id":"t","event_id":"e",
            "text":format!("已核对 {}",agent.name),"artifacts":[],"references":[]
        }))?))
    }

    #[test]
    fn terminal_text_and_pipe_json_can_be_overridden() {
        assert!(text_requested(None, true));
        assert!(!text_requested(None, false));
        assert!(text_requested(Some(Format::Text), false));
        assert!(!text_requested(Some(Format::Json), true));
    }

    #[test]
    fn choice_history_distinguishes_idle_routes_and_shared_plans_from_key_limits() {
        let chosen = |id: &str, mode: &str, counts: [usize; 4]| {
            let mut data = role(id, None, &[]);
            data["prompt"] = json!("private-prompt");
            data["model_choice"] = json!({
                "profile_id":"kei", "model":"sample", "category":"writing", "mode":mode,
                "reason":"route_load", "route_load":{
                    "active_key":counts[0],"active_model":counts[1],
                    "parallel_key":counts[2],"parallel_model":counts[3],
                    "key_group":"private-reference"
                }
            });
            data
        };
        let mut rebound = chosen("modified", "fixed", [3, 2, 3, 1]);
        rebound["profile_id"] = json!("other");
        let t = team(
            vec![
                chosen("auto", "auto", [0; 4]),
                chosen("fixed", "fixed", [4, 2, 1, 0]),
                chosen("admin", "admin", [0; 4]),
                chosen("invalid", "auto", [2, 3, 1, 1]),
                rebound,
                role("legacy", None, &[]),
            ],
            &["auto"],
        );
        let text = render_choices(&t);
        assert_eq!(text.matches("负载较低").count(), 1);
        assert_eq!(text.matches("派工时本机当前项目").count(), 2);
        assert!(text.contains("0 个进行中的请求（本模型 0 个）"));
        assert!(text.contains(
            "4 个进行中的请求（本模型 2 个） · 同层另有 1 个角色共用此 Key（本模型 0 个）"
        ));
        assert!(text.contains("用户固定") && text.contains("Admin 指定"));
        assert_eq!(text.matches("当前档案没有选模记录").count(), 2);
        assert!(!text.contains("private-") && !text.contains("old stream"));
        assert_eq!(render(&t, 0, None, answer).unwrap(), "已核对 auto");
    }

    #[tokio::test]
    async fn choices_read_does_not_intervene_in_abandoned_runs_or_change_regular_get() {
        use crate::{Cli, Commands, TeamCmd};
        use aris_core::{AppConfig, Runtime};
        use clap::Parser;
        let root = tempfile::tempdir().unwrap();
        let mut config = AppConfig::builtin_default();
        config.paths.outer_home = root.path().join("outer").display().to_string();
        let rt = Runtime::open_for_inspection(config, root.path().to_owned()).unwrap();
        let mut record = team(vec![role("editor", None, &[])], &[]);
        record.status = "running".into();
        record.id = uuid::Uuid::new_v4().to_string();
        let dir = rt.workspace_outer.join("teams").join(&record.id);
        std::fs::create_dir_all(&dir).unwrap();
        let bytes = serde_json::to_vec(&record).unwrap();
        std::fs::write(dir.join("team.json"), &bytes).unwrap();
        let parse = |opt: &[&str]| {
            let args = ["aris", "team", "get", &record.id]
                .into_iter()
                .chain(opt.iter().copied());
            let Some(Commands::Team { action }) = Cli::try_parse_from(args).unwrap().command else {
                panic!("expected team command")
            };
            action
        };
        assert!(matches!(
            parse(&[]),
            TeamCmd::Get {
                choices: false,
                assists: false,
                json: false,
                ..
            }
        ));
        assert!(!parse(&[]).inspection_only());
        for flags in [&["--choices"][..], &["--assists"], &["--assists", "--json"]] {
            let cmd = parse(flags);
            assert!(cmd.inspection_only());
            crate::run_team_command(rt.clone(), cmd).await.unwrap();
        }
        for flags in [&["--choices", "--assists"][..], &["--json"]] {
            let args = ["aris", "team", "get", &record.id]
                .into_iter()
                .chain(flags.iter().copied());
            assert!(Cli::try_parse_from(args).is_err());
        }
        assert_eq!(std::fs::read(dir.join("team.json")).unwrap(), bytes);
        assert!(!dir.join("run.lock").exists() && !dir.join("state.lock").exists());
    }

    fn assist_team() -> Team {
        let agent = |id: &str| {
            let mut a = role(id, None, &[]);
            a["session_id"] = json!(id);
            a
        };
        let mut t = team(vec![agent("author"), agent("first"), agent("helper")], &[]);
        let snapshot = json!({
            "session_id":"author","task_id":"task","turn_id":"turn",
            "available":["first","helper"],"blocked":["first"],"progress":3
        });
        t.events = serde_json::from_value(json!([
            {"kind":"capacity_offer","agent_id":"author","at":"2026-01-01T10:00:00Z","message":snapshot.to_string()},
            {"kind":"agent_started","agent_id":"helper","at":"2026-01-01T10:00:01.125Z","message":"helper"}
        ])).unwrap();
        let message = |id: &str, seq: usize, kind: &str, at: &str| {
            let invite = kind == "cowork_invite";
            let (from, to) = if invite {
                ("author", "helper")
            } else {
                ("helper", "author")
            };
            json!({
                "id":id,"seq":seq,"kind":kind,"text":"private-message","data":{"file":"private-file"},
                "from":from,"to":to,"session_id":from,"task_id":"task","run_id":"run",
                "turn_id":"turn","at":at,"expects_reply":invite,"reply_to":(!invite).then_some("ask")
            })
        };
        let mut invite = message("ask", 1, "cowork_invite", "2026-01-01T10:00:01Z");
        invite["idle_only"] = json!(true);
        invite["idle_requested"] = json!("first");
        invite["started_at"] = json!("2026-01-01T10:00:01.125Z");
        invite["started_as"] = json!("co_work");
        let mut decline = message("decline", 5, "cowork_decline", "2026-01-01T10:00:09Z");
        decline["reply_to"] = json!("normal");
        t.tunnels = serde_json::from_value(json!([{
            "id":"t","topic":"private-topic","participants":["author","helper"],"status":"open",
            "created_at":"now","updated_at":"now","messages":[invite,
                message("accepted", 2, "cowork_accept", "2026-01-01T10:00:02Z"),
                message("done", 3, "cowork_result", "2026-01-01T10:00:04.875Z"),
                message("normal", 4, "cowork_invite", "2026-01-01T10:00:08Z"),decline]
        }]))
        .unwrap();
        t
    }

    #[test]
    fn assists_distinguish_dispatch_and_delivery_from_ordinary_requests() {
        let mut t = assist_team();
        t.events.push(t.events[0].clone());
        let duplicate = t.tunnels[0].messages[0].clone();
        t.tunnels[0].messages.push(duplicate);
        let json = assists::render(&t, true).unwrap();
        let text = assists::render(&t, false).unwrap();
        assert!(!json.contains("private-") && !text.contains("private-"));
        assert!(text.contains("首选 first") && text.contains("普通协作"));
        assert!(text.contains("已接单") && text.contains("已交付") && text.contains("已婉拒"));
        let report: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(report["offers"].as_array().unwrap().len(), 1);
        assert_eq!(report["offers"][0]["invite_id"], "ask");
        assert_eq!(report["invitations"].as_array().unwrap().len(), 2);
        let first = &report["invitations"][0];
        assert_eq!(first["requested"], "first");
        assert_eq!(first["to"], "helper");
        assert_eq!(first["accepted"], true);
        assert_eq!(first["status"], "delivered");
        assert_eq!(first["start_ms"], 125);
        assert_eq!(first["result_ms"], 3875);
        let ordinary = &report["invitations"][1];
        assert_eq!(ordinary["idle_only"], false);
        assert_eq!(ordinary["status"], "declined");
        assert!(ordinary["start_ms"].is_null() && ordinary["result_ms"].is_null());
    }

    #[test]
    fn assists_require_exact_turn_and_independent_start_and_result_evidence() {
        let mut t = assist_team();
        t.events[1].agent_id = Some("author".into());
        let messages = &mut t.tunnels[0].messages;
        messages[0].turn_id = "previous".into();
        messages[2].reply_to = Some("unrelated".into());
        let report: Value = serde_json::from_str(&assists::render(&t, true).unwrap()).unwrap();
        assert!(report["offers"][0]["invite_id"].is_null());
        let first = &report["invitations"][0];
        assert_eq!(first["status"], "accepted");
        assert!(first["start_ms"].is_null() && first["result_ms"].is_null());
        assert!(assists::render(&t, false).unwrap().contains("仅建议"));
        let messages = &mut t.tunnels[0].messages;
        messages[0].turn_id = "turn".into();
        messages[3].idle_only = true;
        let report: Value = serde_json::from_str(&assists::render(&t, true).unwrap()).unwrap();
        assert!(report["offers"][0]["invite_id"].is_null());
        assert_eq!(report["offers"][0]["ambiguous"], true);
    }

    #[test]
    fn current_final_and_independent_replies_survive_a_mixed_dispatch() {
        let t = team(
            vec![
                role("old", None, &[]),
                role("evidence", Some("supporting"), &[]),
                role("独立回复", Some("independent"), &[]),
                role("最终回复", Some("final"), &["evidence", "独立回复"]),
            ],
            &["old", "evidence", "独立回复", "最终回复"],
        );
        let output = render(&t, 1, None, answer).unwrap();
        assert_eq!(
            output,
            "最终回复\n\n已核对 最终回复\n\n独立回复\n\n已核对 独立回复"
        );
        assert_eq!(render(&t, 4, None, answer).unwrap(), "本轮没有新增交付。");
    }

    #[test]
    fn waiting_lanes_show_each_question_and_current_completed_work() {
        let mut t = team(
            vec![
                role("github", None, &[]),
                role("chat", None, &[]),
                role("文稿", Some("independent"), &[]),
            ],
            &["github", "chat", "文稿"],
        );
        t.status = "waiting_input".into();
        for (role, (name, question)) in t
            .agents
            .iter_mut()
            .zip([("仓库", "请提供 owner/repo。"), ("聊天", "请提供消息 ID。")])
        {
            role.name = name.into();
            role.status = "waiting_input".into();
            role.output = question.into();
        }
        let output = render(&t, 1, None, answer).unwrap();
        assert_eq!(output,
            "任务已暂停，等待补充信息。\n\n仓库 [github]\n请提供 owner/repo。\n\n聊天 [chat]\n请提供消息 ID。\n\n已核对 文稿");
    }

    #[test]
    fn only_the_current_admin_answer_can_win_over_workers_or_failure() {
        let mut t = team(vec![role("研究", None, &[])], &["研究"]);
        t.admin = Some(serde_json::from_value(json!({"request_id":"new","session_id":"admin","profile_id":"kei","model_id":"A","family":"gpt","phase":"answered","response":"今天交付两组数据。"})).unwrap());
        t.events.push(
            serde_json::from_value(
                json!({"at":"now","kind":"admin_answered","message":"answered"}),
            )
            .unwrap(),
        );
        assert_eq!(
            render(&t, 1, Some("new"), answer).unwrap(),
            "今天交付两组数据。"
        );
        assert_eq!(render(&t, 1, None, answer).unwrap(), "本轮没有新增交付。");
        t.status = "failed".into();
        t.agents[0].status = "failed".into();
        t.agents[0].error = Some("缺少输入文件".into());
        assert_eq!(
            render(&t, 0, Some("other"), answer).unwrap(),
            "任务未完成。\n\n研究 · 缺少输入文件"
        );
    }

    #[test]
    fn legacy_structured_answers_and_text_artifacts_publish_only_readable_content() {
        let mut t = team(vec![role("编辑", Some("final"), &[])], &["编辑"]);
        t.admin = Some(serde_json::from_value(json!({"request_id":"new","session_id":"admin","profile_id":"kei","model_id":"A","family":"gpt","phase":"answered","response":"{\"action\":\"a\"}"})).unwrap());
        t.events.push(
            serde_json::from_value(
                json!({"at":"now","kind":"admin_answered","message":"answered"}),
            )
            .unwrap(),
        );
        let output = render(&t, 0, Some("new"), |agent| {
            let mut source = answer(agent)?.unwrap();
            source.text = "[{\"action\":\"b\"}]".into();
            source.artifacts = vec![
                ("数据.txt", "[1,2]"),
                ("表格.md", "```json\n{\"action\":\"c\"}\n```"),
                ("结论.md", "两种方案均已覆盖。\n\n```json\n[1,2]\n```"),
            ].into_iter().map(|(path, text)| serde_json::from_value(json!({"path":path,"text":text,"sha256":"s","size_bytes":text.len(),"event_id":"e"})).unwrap()).collect();
            Ok(Some(source))
        }).unwrap();
        assert_eq!(output, "已生成 数据.txt\n\n已生成 表格.md\n\n结论.md\n\n两种方案均已覆盖。\n\n```json\n[1,2]\n```");
        assert_eq!(
            render(&t, 1, Some("new"), answer).unwrap(),
            "本轮管理员回答已保存为结构化数据。"
        );
    }
}
