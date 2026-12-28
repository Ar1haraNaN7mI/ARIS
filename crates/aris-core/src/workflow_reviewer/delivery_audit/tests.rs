use super::*;
use crate::workflow_reviewer::{drain, enqueue_team, get, read, root};

#[test]
fn excludes_notes_private_text_and_working_copies_from_number_comparison() {
    let mut source: DeliverySource = serde_json::from_value(json!({
        "agent_id":"writer","session_id":"session","turn_id":"turn","event_id":"event",
        "text":"成交率：7%\n## 修订说明 · 123456abcdef\n1. 已删除 · 正文 · 「成交率：9%」 · 错误",
        "artifacts":[],"references":[]
    }))
    .unwrap();
    let mut report = Report::default();
    report.publication(&source, &[], "");
    source.text = "成交率：9%".into();
    report.publication(&source, &[], "");
    assert!(report.figures.is_empty());
    source.artifacts = ["成交率：7%", "成交率：9%", "https://user:pass@example.org/\n成交率：12%"].into_iter()
        .enumerate().map(|(i,s)| serde_json::from_value(json!({
            "path":format!("{i}.md"),"text":s,"sha256":"hash","event_id":"event","size_bytes":s.len()
        })).unwrap()).collect();
    report.publication(&source, &["0.md".into(), "plot.png".into()], "作者 · ");
    assert_eq!(report.figures.len(), 1);
    assert_eq!(
        report.figures[0]["occurrences"].as_array().unwrap().len(),
        2
    );
    assert_eq!(report.figures[0]["occurrences"][0]["path"], "作者 · 0.md");
    assert_eq!(report.skipped_files, 2);
    assert_eq!(report.documents, 4);
}

#[tokio::test]
async fn local_review_reports_unfinished_requests_once_without_sending_or_learning_them() {
    let fixture = crate::tests::RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team:Team = serde_json::from_value(json!({
        "id":uuid::Uuid::new_v4(),"name":"May","goal":"月报","created_at":"2026-01-01T00:00:00Z",
        "status":"failed","files":[],"checkpoints":[],"handoffs":[],
        "agents":[{"id":"writer","name":"编辑","profile_id":"w","session_id":"s","status":"failed"}],
        "events":[{"kind":"edition_revision","message":"request","at":"2026-01-01T00:00:01Z",
                   "agent_id":"writer","edition_names":{"team_name":"old title","agent_name":"old author"}},
                  {"kind":"finished","at":"2026-01-01T00:00:03Z","message":"Stopped because a stage failed"}]
    })).unwrap();
    let id = enqueue_team(rt, &team).unwrap();
    let stored: Evidence = read(&root(rt).join(&id).join("input.json")).unwrap();
    assert!(!serde_json::to_string(&stored.facts)
        .unwrap()
        .contains("request"));
    assert!(stored.team.unwrap().events[0].edition_names.is_none());
    drain(rt).await.unwrap();
    let report = get(rt, Some("team"), Some(&team.id)).unwrap();
    let audit = &report["review"]["delivery_audit"];
    assert_eq!(audit["revisions"][0]["state"], "undelivered");
    assert_eq!(audit["revisions"][0]["request_id"], "request");
    assert!(report["review"]["evidence"].get("delivery_audit").is_none());
    assert_eq!(enqueue_team(rt, &team).unwrap(), id);
    drain(rt).await.unwrap();
    assert_eq!(get(rt, Some("team"), Some(&team.id)).unwrap(), report);
    let legacy: Evidence = serde_json::from_value(json!({"team":null,"facts":{}})).unwrap();
    assert!(legacy.audit.is_none());
}
