use super::*;
use crate::{project_memory::Issue, tests::RuntimeFixture};
use RecallReason::*;

fn assert_same_turn(rt: &Runtime, intent: &RecallQuery) -> RecallPreview {
    let preview = rt.preview_recall(intent).unwrap();
    let payload = rt.project_context_for(intent);
    let sent = payload["entries"].as_array().unwrap();
    assert!(preview.enabled);
    assert_eq!(payload["total"], preview.total);
    assert_eq!(sent.len(), preview.items.len());
    for (row, item) in sent.iter().zip(&preview.items) {
        assert_eq!(row["id"], item.id);
        assert_eq!(row["updated_at"], json!(item.updated_at));
        assert_eq!(
            row["needs_confirmation"].is_array(),
            item.needs_confirmation
        );
        assert!(!item.reasons.is_empty());
        assert!(row.get("reasons").is_none());
    }
    preview
}

#[test]
fn bilingual_recall_sends_only_the_relevant_full_note_and_previews_no_body() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let body = "按付款方式退回".repeat(5000);
    let target = store.save("退款流程", &body, None).unwrap();
    for n in 0..14 {
        store
            .save(&format!("活动海报 {n}"), "仅供线下印刷", None)
            .unwrap();
    }
    let intent = RecallQuery::admin("Check refund policy", "活动海报");
    let preview = assert_same_turn(rt, &intent);
    assert_eq!(preview.total, 15);
    assert_eq!(preview.items.len(), 1);
    assert_eq!(preview.items[0].id, target.id);
    assert_eq!(preview.items[0].reasons, vec![Concept]);
    let public = json!(preview).to_string();
    assert!(!public.contains("按付款方式") && !public.contains("policy"));
    assert_eq!(rt.project_context_for(&intent)["entries"], json!([target]));
    let followup = assert_same_turn(rt, &RecallQuery::admin("继续", "Check refund policy"));
    assert_eq!(followup.items.len(), 1);
    assert!(followup.items[0].reasons.contains(&Background));
    let none = assert_same_turn(rt, &RecallQuery::plain("snowstorm"));
    assert_eq!(none.items.len(), 3);
    assert!(none.items.iter().all(|item| item.reasons == [Recent]));
    assert!(store.search("snowstorm").unwrap().is_empty());
    assert_eq!(
        store.recall("snowstorm", true).unwrap()["entries"],
        json!([])
    );
}

#[test]
fn acknowledgements_cannot_outvote_the_subject_of_the_previous_request() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let topic = store.save("航运报价", "月底结算", None).unwrap();
    store.save("执行要求", "next step", None).unwrap();
    store.save("展开菜单", "keep going", None).unwrap();
    for reply in ["继续执行", "展开一下", "Next step!", "keep going"] {
        let preview = assert_same_turn(rt, &RecallQuery::admin(reply, "核对航运报价"));
        assert_eq!(preview.items.len(), 1, "{reply}");
        assert_eq!(preview.items[0].id, topic.id);
        assert!(preview.items[0].reasons.contains(&Background));
    }
    assert_eq!(store.search("执行").unwrap().len(), 1);
}

#[test]
fn word_boundaries_ids_and_repetition_do_not_overrule_exact_titles() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let exact = store.save("AI", "图片提示", None).unwrap();
    let mention = store
        .save("Mail", "AI ".repeat(500).as_str(), None)
        .unwrap();
    store.save("Email", "mail", None).unwrap();
    store.save("Mailing", "aid", None).unwrap();
    let preview = assert_same_turn(rt, &RecallQuery::plain("ＡＩ"));
    assert_eq!(preview.items.len(), 2);
    assert_eq!(preview.items[0].id, exact.id);
    assert_eq!(preview.items[1].reasons, [Content]);
    let by_id = assert_same_turn(rt, &RecallQuery::plain(&format!("AI 【{}】", mention.id)));
    assert_eq!(by_id.items[0].id, mention.id);
    assert!(by_id.items[0].reasons.contains(&Id));
    assert!(store
        .search(&format!("{}abc", mention.id))
        .unwrap()
        .is_empty());
    assert_eq!(store.search("图").unwrap(), vec![exact]);
}

#[test]
fn project_glossary_uses_only_current_uncontested_user_titles() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let anchor = store.save("客户终身价值（LTV）", "本季度", None).unwrap();
    let metric = store.save("增长目标", "客户终身价值提高", None).unwrap();
    store.save("出版", "明年", None).unwrap();
    let query = RecallQuery::plain("LTV");
    let first = assert_same_turn(rt, &query);
    let hit = first.items.iter().find(|r| r.id == metric.id).unwrap();
    assert_eq!(hit.reasons, [ProjectAlias]);
    let folder = rt.workspace_root.join("another-project");
    std::fs::create_dir(&folder).unwrap();
    let other = ProjectMemory::open(&rt.outer_home, &folder).unwrap();
    other.save(&metric.title, &metric.content, None).unwrap();
    assert!(other.search("LTV").unwrap().is_empty());

    let issue = Issue::new(
        Kind::Conflict,
        &anchor,
        Some(&metric),
        "manual conflict".into(),
    );
    store.organize("conflict", vec![issue]).unwrap();
    let flagged = assert_same_turn(rt, &query);
    assert_eq!(flagged.items.len(), 1);
    assert!(flagged.items[0].needs_confirmation);
    let changed = store
        .save(
            "续费指标",
            "新算法",
            Some((&anchor.id, &anchor.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert!(store.search("LTV").unwrap().is_empty());
    let latest = assert_same_turn(rt, &RecallQuery::plain("续费指标"));
    assert_eq!(latest.items[0].updated_at, changed.updated_at);
    assert_eq!(latest.items[0].version, 2);
    assert!(!latest.items[0].needs_confirmation);
}

#[test]
fn merged_aliases_return_the_live_version_and_expired_automatic_notes_are_manual_only() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let official = store.save("写作规范", "先陈述结论", None).unwrap();
    let alias = store.put("行文基调", "结论前置", None, "agent").unwrap();
    let expired = store
        .put("限时促销", "有效至 2010-01-01", None, "agent")
        .unwrap();
    for title in ["运费", "税率"] {
        store.save(title, "未定", None).unwrap();
    }
    store
        .organize(
            "aliases",
            vec![Issue::new(
                Kind::Merged,
                &alias,
                Some(&official),
                "一致".into(),
            )],
        )
        .unwrap();
    let preview = assert_same_turn(rt, &RecallQuery::plain("基调"));
    assert_eq!(preview.total, 3);
    assert_eq!(preview.items.len(), 1);
    assert_eq!(preview.items[0].id, official.id);
    assert!(preview.items[0].reasons.contains(&Merged));
    assert_eq!(store.search("基调").unwrap(), vec![alias]);
    let auto = assert_same_turn(rt, &RecallQuery::plain("促销"));
    assert!(auto.items.iter().all(|i| i.id != expired.id));
    assert_eq!(
        store.recall("促销", true).unwrap()["entries"][0]["needs_confirmation"],
        json!(["expired"])
    );
}

#[test]
fn required_versions_survive_ranking_and_disabled_previews_never_touch_the_catalog() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let store = &rt.project_memory;
    let note = store.save("图表", "沿用横版", None).unwrap();
    let key = ReferenceKey {
        id: note.id.clone(),
        updated_at: note.updated_at,
    };
    let query = RecallQuery::plain("退款");
    for n in 0..15 {
        store
            .save(&format!("退款批次 {n}"), "原路返回", None)
            .unwrap();
    }
    assert_eq!(assert_same_turn(rt, &query).items.len(), TURN_NOTES);
    let required = store
        .recall_for_task(&query, std::slice::from_ref(&key))
        .unwrap();
    assert_eq!(
        required["entries"].as_array().unwrap().len(),
        TURN_NOTES + 1
    );
    assert_eq!(required["entries"][TURN_NOTES]["id"], key.id);
    assert_eq!(required["recheck_versions"], json!([key]));
    store
        .save(
            "图表",
            "竖版",
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap();
    assert!(store.recall_for_task(&query, &[key]).is_err());
    std::fs::write(store.home().join("organization.json"), b"{").unwrap();
    assert!(rt.preview_recall(&query).is_err());
    assert!(rt.project_context_for(&query).get("error").is_some());
    rt.settings.write().memory_inject = false;
    assert_eq!(
        json!(rt.preview_recall(&query).unwrap()),
        json!({"enabled":false,"total":0,"items":[]})
    );
    assert!(rt.project_context_for(&query).is_null());
}
