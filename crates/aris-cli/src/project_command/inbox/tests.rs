use super::*;
use crate::project_command::MemoryCmd;
use crate::{Cli, Commands};
use aris_core::project_memory::Actor;
use clap::Parser;
use serde_json::{json, Value};

const STAMP: &str = "2026-11-27T11:38:03Z";

#[test]
fn inbox_inspects_a_keyless_project_without_recovering_local_work() {
    use aris_core::project_memory::{ProjectMemory, ProposalInput};
    // Keep ARIS_HOME and all model settings local to this command. Do not
    // mutate the process environment shared with concurrently running tests.
    const CHILD: &str = "ARIS_TEST_INSPECT_INBOX";
    if std::env::var_os(CHILD).is_some() {
        let cli = Cli::try_parse_from(["aris", "memory", "inbox", "--json"]).unwrap();
        crate::run(cli).unwrap();
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("project");
    let home = dir.path().join("profile");
    std::fs::create_dir(&workspace).unwrap();
    let memory = ProjectMemory::open(&home, &workspace).unwrap();
    let original = memory.save("Brand", "official-body", None).unwrap();
    let draft = memory
        .propose(
            ProposalInput {
                id: original.id.clone(),
                updated_at: original.updated_at.to_rfc3339(),
                name: "mobile".into(),
                title: "Brand".into(),
                content: "draft-body".into(),
                proposal_id: None,
                version: None,
            },
            Actor::user("panel"),
        )
        .unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "project_command::inbox::tests::inbox_inspects_a_keyless_project_without_recovering_local_work", "--nocapture"])
        .current_dir(&workspace)
        .env(CHILD, "1")
        .env("ARIS_HOME", &home)
        .env_remove("KEI_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("DEEPSEEK_API_KEY")
        .env_remove("KEI_BASE_URL")
        .env_remove("ARIS_BASE_URL")
        .env_remove("ARIS_LLM_BASE_URL")
        .env_remove("ARIS_LLM_BACKEND")
        .output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success(),
        "{text}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains(&draft.proposals[0].id), "{text}");
    assert!(!text.contains("official-body") && !text.contains("draft-body"));
    assert!(!home.join("events/events.jsonl").exists());
    assert!(!home.join("plugins").exists());
    assert_eq!(memory.list().unwrap(), vec![original]);
}

fn snapshot() -> Value {
    json!({
        "workspace":"local-project","generated_at":STAMP,"incomplete":false,"warnings":[],
        "notes":[
            {"id":"rate","title":"定价口径","version":4,"updated_at":STAMP,"deleted":false},
            {"id":"alias","title":"旧口径","version":2,"updated_at":STAMP,"deleted":true}
        ],
        "proposals":[],"issues":[],"teams":[]
    })
}

#[test]
fn inbox_is_a_project_command_with_plain_text_default_and_an_unmodified_json_view() {
    for json in [false, true] {
        let mut args = vec!["aris", "--workspace", "local-project", "memory", "inbox"];
        if json {
            args.push("--json");
        }
        let cli = Cli::try_parse_from(args).unwrap();
        assert!(matches!(cli.command, Some(Commands::Memory {
            action: MemoryCmd::Inbox {json:value},
        }) if value == json));
    }
    assert!(Cli::try_parse_from(["aris", "memory", "inbox", "--yes"]).is_err());
    let report: ReviewInbox = serde_json::from_value(snapshot()).unwrap();
    let mut output = Vec::new();
    write(&mut output, &report, true).unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&output).unwrap(),
        serde_json::to_value(&report).unwrap()
    );
    let text = render(&report);
    assert!(text.contains("暂无待办"));
    assert!(!text.contains("定价口径"));
}

#[test]
fn unresolved_proposals_are_grouped_by_note_and_partial_scans_are_visible() {
    let mut data = snapshot();
    let mut author = Actor::agent();
    author.agent_name = Some("核对员".into());
    let draft = json!({
        "entry_id":"rate","id":"web","name":"官网方案","base_version":1,
        "version":2,"creator":author,"author":Actor::user("cli"),"updated_at":STAMP,
        "conflicts":["title","content"]
    });
    let mut second = draft.clone();
    second["id"] = json!("app");
    second["name"] = json!("客户端方案");
    second["conflicts"] = json!([]);
    let issue = json!({"id":"disagreement","entry_id":"rate","related_id":"alias",
        "kind":"conflict","reason":"计费周期不同"});
    data["proposals"] = json!([draft, draft, second]);
    data["issues"] = json!([issue, issue]);
    data["incomplete"] = json!(true);
    data["warnings"] = json!(["一条交付记录缺失", "一条交付记录缺失"]);
    let legacy: ReviewInbox = serde_json::from_value(data).unwrap();
    assert!(json!(legacy)["proposals"][0]
        .get("author_reviews")
        .is_none());
    let text = render(&legacy);
    for phrase in [
        "部分记录无法核对",
        "待审方案 · 2 个",
        "基线 v1",
        "方案 v2",
        "核对员",
        "用户 · 命令行",
        "标题、正文有冲突",
        "待核对提醒 · 1 条",
        "旧口径 (alias) · v2 · 已删除",
        "aris memory review",
    ] {
        assert!(text.contains(phrase), "{phrase}: {text}");
    }
    for once in [
        "官网方案",
        "客户端方案",
        "一条交付记录缺失",
        "计费周期不同",
        "aris memory proposals rate --proposal-id web",
        "aris memory proposals rate --proposal-id app",
    ] {
        assert_eq!(text.matches(once).count(), 1, "{once}");
    }
    assert!(!text.contains("merge-proposal"));
    assert!(!text.contains("dismiss"));
}

#[test]
fn proposals_show_the_latest_dispatch_per_opinion_without_counting_new_inbox_items() {
    let mut data = snapshot();
    let old = "2026-11-20T11:38:03Z";
    let mut review = json!({
        "team_id":"team","team_name":"价格核查","author_id":"writer","author_name":"主笔",
        "author_session_id":"session","reviewer_id":"checker","reviewer_name":"复核员",
        "tunnel_id":"channel","message_id":"revise-1","dispatch_id":"retry","verdict":"revise",
        "status":"interrupted","at":"2026-11-21T11:38:03Z","updated_at":old,"official_updated_at":old,
        "version":1,"attempts":2,"archived":true
    });
    let mut rows = vec![review.clone(), review.clone()];
    review["version"] = json!(2);
    review["attempts"] = json!(1);
    review["verdict"] = json!("question");
    review["archived"] = json!(false);
    review["reviewer_name"] = json!("");
    review["official_updated_at"] = json!("2026-11-27T11:38:03+00:00");
    review["updated_at"] = json!(STAMP);
    review["at"] = json!(STAMP);
    for status in ["pending", "cancelled", "failed", "completed"] {
        review["status"] = json!(status);
        review["message_id"] = json!(format!("review-{status}"));
        review["dispatch_id"] = json!(format!("dispatch-{status}"));
        rows.push(review.clone());
    }
    data["proposals"] = json!([{
        "entry_id":"rate","id":"web","name":"官网方案","base_version":1,"version":2,
        "creator":Actor::agent(),"author":Actor::agent(),"updated_at":STAMP,
        "conflicts":[],"author_reviews":rows
    }]);
    let report: ReviewInbox = serde_json::from_value(data).unwrap();
    let text = render(&report);
    for once in [
        "待审方案 · 1 个",
        "第 1 稿修改建议 · 复核员 → 主笔 · 第 2 次转交 · 处理中断 · 已有第 2 稿",
        "正式版已更新",
        "团队已归档",
        "价格核查 · 2026-11-21T11:38:03Z · 意见 revise-1",
        "等待处理结果",
        "已取消",
        "处理失败",
        "处理完成",
    ] {
        assert_eq!(text.matches(once).count(), 1, "{once}: {text}");
    }
    assert_eq!(text.matches("第 2 稿疑问 · checker → 主笔").count(), 4);
    assert!(!text.contains("待核对") && !text.contains("续办"));
    let mut output = Vec::new();
    write(&mut output, &report, true).unwrap();
    let result: Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(result["proposals"][0]["author_reviews"], json!(rows));
}

#[test]
fn inbox_reports_the_source_of_an_indirect_dependency_once() {
    let mut data = snapshot();
    let source = aris_core::project_memory::ResultSource {
        team_name: "仓储".into(),
        agent_name: "数据员".into(),
        files: vec!["运费.tsv".into()],
        relation: "searched".into(),
        ..Default::default()
    };
    let link = json!({"id":"rate","version":2,"relation":"result","change":"memory_updated","via_results":[source]});
    data["teams"] = json!([{
        "team_id":"receiver","name":"月报","archived":false,"revision":"rev",
        "lanes":[{"agent_id":"writer","session_id":"s1","name":"主笔","files":[],"status":"affected","memories":[link,link]}],
        "plan":[{"agent_id":"writer","session_id":"s1"}]
    }]);
    let text = render(&serde_json::from_value(data).unwrap());
    assert!(text.contains("经项目成果 · 项目记忆已更新"));
    assert_eq!(
        text.matches("仓储 · 数据员 · 原团队检索命中 · 运费.tsv")
            .count(),
        1
    );
}

#[test]
fn only_unblocked_plans_contribute_unique_roles_and_estimate_commands() {
    let mut data = snapshot();
    let lanes = json!([{
        "agent_id":"author","session_id":"chat","name":"主笔","files":["release.md"],"status":"affected",
        "memories":[
            {"id":"rate","version":2,"relation":"cited","change":"memory_updated"},
            {"id":"rate","version":2,"relation":"cited","change":"memory_updated"},
            {"id":"other","version":1,"relation":"searched","change":"memory_updated"}
        ]
    }]);
    let first = json!({"agent_id":"author","session_id":"chat"});
    let second = json!({"agent_id":"editor","session_id":"final"});
    let active = json!({"team_id":"ready","name":"官网发布","archived":false,"blocked":null,
        "revision":"v3","lanes":lanes,"plan":[first,first,second]});
    let mut archived = active.clone();
    archived["team_id"] = json!("archived");
    archived["archived"] = json!(true);
    let mut blocked = active.clone();
    blocked["team_id"] = json!("blocked");
    blocked["blocked"] = json!("有未完成的操作");
    let mut provided = active.clone();
    provided["team_id"] = json!("provided");
    provided["lanes"][0]["status"] = json!("review");
    provided["lanes"][0]["memories"] = json!([{
        "id":"rate","version":1,"relation":"provided","change":"memory_provided"
    }]);
    provided["plan"] = json!([]);
    data["teams"] = json!([active, active, blocked, archived, provided]);
    let text = render(&serde_json::from_value(data.clone()).unwrap());
    for phrase in [
        "可预估更新 · 1 个团队 · 2 个角色",
        "其他待更新角色  editor",
        "定价口径 (rate) · v2 → v4",
        "检索命中",
        "release.md",
        "仅系统提供",
        "仅供核对",
        "已归档",
        "有未完成的操作",
        "aris team impact ready",
    ] {
        assert!(text.contains(phrase), "{phrase}: {text}");
    }
    assert_eq!(text.matches("明确引用").count(), 3);
    assert_eq!(text.matches("aris team estimate").count(), 1);
    assert!(text.contains("aris team estimate ready"));
    assert!(!text.contains("refresh-affected"));
    let mut additional = data["teams"][0].clone();
    additional["team_id"] = json!("another");
    data["teams"].as_array_mut().unwrap().push(additional);
    let batch = render(&serde_json::from_value(data).unwrap());
    assert_eq!(batch.matches("aris team estimate --inbox").count(), 1);
}
