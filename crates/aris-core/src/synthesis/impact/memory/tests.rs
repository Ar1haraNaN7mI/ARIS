use super::*;
use crate::{
    project_memory::Entry,
    synthesis::{reuse::reusable_with_memory, tests::published_team},
    tests::RuntimeFixture,
};

fn reference(note: &Entry, relation: &str) -> MemoryReference {
    MemoryReference {
        id: note.id.clone(),
        updated_at: note.updated_at,
        provided: relation == "provided",
        searched: relation == "searched",
        cited: relation == "cited",
        needs_confirmation: false,
        via_results: if relation == "result" {
            vec![ResultSource {
                result_id: format!("result-{}", note.updated_at),
                relation: "searched".into(),
                ..Default::default()
            }]
        } else {
            vec![]
        },
    }
}

fn key(note: &Entry) -> ReferenceKey {
    ReferenceKey {
        id: note.id.clone(),
        updated_at: note.updated_at,
    }
}

fn revise(rt: &Runtime, note: &Entry, content: &str) -> Entry {
    rt.project_memory
        .save(
            &note.title,
            content,
            Some((&note.id, &note.updated_at.to_rfc3339())),
        )
        .unwrap()
}

#[test]
fn prompt_refresh_does_not_transfer_a_search_to_another_version() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let (team, mut prior, report) = published_team(rt);
    let old = rt.project_memory.save("currency", "CNY", None).unwrap();
    let current = revise(rt, &old, "USD");
    prior.memory_references = vec![reference(&old, "searched"), reference(&current, "provided")];
    assert_eq!(
        baseline(&prior.memory_references),
        [(key(&current), "provided")]
    );
    save(rt, &team, &prior).unwrap();
    save(rt, &team, &report).unwrap();
    let forwarded = || {
        reusable_with_memory(rt, &team, &team.agents[1])
            .unwrap()
            .unwrap()
            .2
    };
    assert!(forwarded().is_empty());
    prior
        .memory_references
        .push(reference(&current, "searched"));
    prior.memory_references.reverse();
    save(rt, &team, &prior).unwrap();
    assert_eq!(forwarded(), [(key(&current), "searched")]);
}

#[test]
fn newer_prompt_context_cannot_clear_a_report_dependency_but_a_direct_recheck_can() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let one = rt.project_memory.save("currency", "CNY", None).unwrap();
    let two = revise(rt, &one, "USD");
    let three = revise(rt, &two, "EUR");
    let mut inputs = vec![
        reference(&two, "result"),
        reference(&one, "result"),
        reference(&three, "provided"),
        reference(&one, "result"),
    ];
    assert_eq!(
        baseline(&inputs),
        [(key(&one), "result"), (key(&two), "result")]
    );
    inputs.push(reference(&one, "cited"));
    assert_eq!(
        baseline(&inputs),
        [(key(&one), "cited"), (key(&two), "result")]
    );
    inputs.push(reference(&three, "searched"));
    assert_eq!(baseline(&inputs), [(key(&three), "searched")]);
    inputs.push(reference(&three, "cited"));
    inputs.reverse();
    assert_eq!(baseline(&inputs), [(key(&three), "cited")]);
}

#[test]
fn changed_result_versions_reach_the_inbox_and_downstream_once_per_target() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let (team, mut research, _) = published_team(rt);
    let one = rt.project_memory.save("currency", "CNY", None).unwrap();
    let two = revise(rt, &one, "USD");
    let three = revise(rt, &two, "EUR");
    research.memory_references = vec![
        reference(&two, "result"),
        reference(&one, "result"),
        reference(&three, "provided"),
    ];
    save(rt, &team, &research).unwrap();
    let preview = preview(rt, &team).unwrap();
    assert_eq!(preview.waves, vec![vec!["research"], vec!["editor"]]);
    let targets = queue::inbox::targets(&preview);
    assert_eq!(targets, [key(&three)]);
    let reasons = &preview.lanes[0].reasons;
    assert_eq!(reasons.len(), 2);
    assert_eq!(
        reasons[0].via_results,
        reference(&one, "result").via_results
    );
    assert_eq!(
        reasons[1].via_results,
        reference(&two, "result").via_results
    );
    let rows = inbox::linked_lanes(&team, &preview, |id| id == one.id).unwrap();
    assert_eq!(rows[0].memories.len(), 2);
    for (index, link) in rows[0].memories.iter().enumerate() {
        assert_eq!(link.relation, "result");
        assert_eq!(link.version, Some(index as u64 + 1));
        assert_eq!(link.via_results, reasons[index].via_results);
    }
    assert_eq!(rows[1].memories.len(), 1);
    assert_eq!(rows[1].memories[0].relation, "downstream");
    assert!(rows[1].memories[0].via_results.is_empty());
    let summary = summarize(&team, &preview, &one.id).unwrap().unwrap();
    assert_eq!(summary.lanes[0].version, None);
    assert_eq!(summary.lanes[0].via_results.len(), 2);
    assert!(summary.lanes[1].via_results.is_empty());
    assert!(reusable_with_memory(rt, &team, &team.agents[1])
        .unwrap()
        .is_none());
}

#[test]
fn verified_publication_only_forwards_real_inputs_from_the_owner_and_its_ancestors() {
    let fixture = RuntimeFixture::new(Default::default(), false);
    let rt = &fixture.runtime;
    let (team, mut prior, mut report) = published_team(rt);
    let original = rt.project_memory.save("currency", "CNY", None).unwrap();
    let inherited = rt.project_memory.save("year", "2026", None).unwrap();
    let context = rt.project_memory.save("color", "blue", None).unwrap();
    prior.memory_references = vec![
        reference(&original, "searched"),
        reference(&inherited, "result"),
    ];
    report.memory_references = vec![
        reference(&original, "cited"),
        reference(&context, "provided"),
    ];
    save(rt, &team, &prior).unwrap();
    save(rt, &team, &report).unwrap();
    let load = || reusable_with_memory(rt, &team, &team.agents[1]).unwrap();
    let (source, when, records) = load().unwrap();
    assert_eq!(when, report.at);
    assert_eq!(source.text, report.owner.text);
    assert_eq!(records.len(), 2);
    assert!(records.contains(&(key(&original), "cited")));
    assert!(records.contains(&(key(&inherited), "result")));
    // Prompt context still participates in the publisher's reuse checks.
    revise(rt, &context, "orange");
    assert!(load().is_none());
}
