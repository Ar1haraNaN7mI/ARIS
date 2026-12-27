use super::*;
use crate::model_evidence::WorkflowNode;
use crate::{model_evidence::delivery::tests::publish, tests::RuntimeFixture};
mod comparison;

fn node(category: &str, depends_on: &[usize]) -> WorkflowNode {
    WorkflowNode {
        category: category.into(),
        depends_on: depends_on.to_vec(),
    }
}

#[test]
fn role_structure_keeps_real_handoffs_and_merges_permuted_siblings() {
    let graph = |nodes| Workflow::from_graph("RESEARCH, then write a draft", nodes).unwrap();
    let a = graph(vec![
        node("research", &[]),
        node("research", &[]),
        node("analysis", &[0]),
        node("review", &[1]),
        node("writing", &[2, 3]),
    ]);
    let b = graph(vec![
        node("research", &[]),
        node("review", &[0]),
        node("research", &[]),
        node("analysis", &[2]),
        node("writing", &[3, 1]),
    ]);
    let c = graph(vec![
        node("research", &[]),
        node("research", &[]),
        node("analysis", &[0]),
        node("review", &[0, 1]),
        node("writing", &[2, 3]),
    ]);
    assert_eq!(a, b);
    assert_ne!(a, c);
    assert_eq!(a.intents, ["research", "writing"]);
    assert_eq!(
        a,
        Workflow::from_graph("调研竞品，写一版文案", b.nodes).unwrap()
    );
    let mut all = vec![node("research", &[]); 7];
    all.push(node("writing", &[6, 5, 4, 3, 2, 1, 0]));
    assert_eq!(graph(all).nodes[7].depends_on, (0..7).collect::<Vec<_>>());
    for invalid in [
        vec![],
        vec![node("unknown", &[])],
        vec![node("review", &[0])],
        vec![node("research", &[]), node("review", &[0, 0])],
        vec![node("review", &[]), node("analysis", &[])],
        vec![node("review", &[1]), node("analysis", &[0])],
        vec![node("review", &[]); 9],
    ] {
        assert!(Workflow::from_graph("Review", invalid).is_none());
    }
}

fn example(rt: &Runtime) -> Record {
    let team = publish(rt);
    let preview = access(rt, &team.id, "author", None, None).unwrap();
    vote(rt, &preview, Some(Rating::Adopted)).unwrap();
    read(rt).unwrap().records.pop().unwrap()
}

fn sample(base: &Record, id: usize, team: usize, flow: &Workflow, rating: Rating) -> Record {
    let sink = flow.nodes.last().unwrap();
    Record {
        token: format!("sample-{id}"),
        team_id: format!("private-team-{team}"),
        run_id: format!("run-{id}"),
        category: sink.category.clone(),
        inputs: sink
            .depends_on
            .iter()
            .map(|&i| Partner {
                model: "private-model".into(),
                category: flow.nodes[i].category.clone(),
            })
            .collect(),
        workflow: Some(flow.clone()),
        rating,
        ..base.clone()
    }
}

#[test]
fn hints_count_teams_not_rewrites_and_respect_revocation_isolation_and_clear() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let original = example(rt);
    let flow = Workflow::from_graph(
        "调研后撰写文案",
        vec![node("research", &[]), node("writing", &[0])],
    )
    .unwrap();
    let mut index = read(rt).unwrap();
    for i in 0..3 {
        index
            .records
            .push(sample(&original, i, i, &flow, Rating::Adopted));
    }
    index
        .records
        .push(sample(&original, 3, 0, &flow, Rating::Revise));
    persist(rt, &index).unwrap();
    let hints = || workflow_hints(rt, "research and write a new article", None);
    let groups = hints();
    assert_eq!(groups.len(), 1);
    assert_eq!((groups[0].adopted, groups[0].revise), (2, 1));
    let packet = serde_json::to_string(&groups).unwrap();
    for hidden in [
        "private",
        "writer-model",
        "sample-",
        "run-",
        "summary.md",
        "团队",
        "研究报告",
    ] {
        assert!(!packet.contains(hidden));
    }
    assert!(workflow_hints(rt, "调研后写文案", Some("private-team-1")).is_empty());
    assert!(workflow_hints(rt, "write a new article", None).is_empty());
    assert!(workflow_hints(rt, "write a code review", None).is_empty());
    forget(rt, "sample-3").unwrap();
    assert_eq!(hints()[0].adopted, 3);
    let nested = rt.workspace_root.join("unrelated");
    fs::create_dir_all(&nested).unwrap();
    let other = Runtime::open_for_inspection(rt.config.clone(), nested).unwrap();
    fs::create_dir_all(path(&other).parent().unwrap()).unwrap();
    fs::copy(path(rt), path(&other)).unwrap();
    assert!(workflows(&other).is_empty());
    rt.settings.write().memory_inject = false;
    assert!(hints().is_empty() && workflows(rt).is_empty());
    assert_eq!(history(rt).unwrap()[0].workflow.as_ref(), Some(&flow));
    rt.settings.write().memory_inject = true;
    forget(rt, "sample-0").unwrap();
    assert!(hints().is_empty());
    assert_eq!(workflows(rt)[0].adopted, 2);
    let prior = fs::read(path(rt)).unwrap();
    crate::workflow_reviewer::clear_memory(rt).unwrap();
    fs::write(path(rt), prior).unwrap();
    assert!(workflows(rt).is_empty());
}

#[test]
fn workflow_advice_orders_comparable_patterns_and_ignores_inconsistent_rows() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let original = example(rt);
    let mut index = read(rt).unwrap();
    for (j, kind) in ["analysis", "review", "media", "research", "coding"]
        .iter()
        .enumerate()
    {
        let flow = Workflow::from_graph("写一版文案", vec![node(kind, &[]), node("writing", &[0])])
            .unwrap();
        for i in 0..4 {
            let id = j * 4 + i;
            index.records.push(sample(
                &original,
                id,
                id,
                &flow,
                if i < j {
                    Rating::Adopted
                } else {
                    Rating::Revise
                },
            ));
        }
    }
    let plain = Workflow::from_graph("hello", vec![node("writing", &[])]).unwrap();
    for i in 20..23 {
        index
            .records
            .push(sample(&original, i, i, &plain, Rating::Adopted));
    }
    let mut bad = sample(&original, 23, 23, &plain, Rating::Adopted);
    bad.workflow.as_mut().unwrap().intents[0] = "untrusted".into();
    index.records.push(bad);
    let mut mismatch = sample(&original, 24, 24, &plain, Rating::Adopted);
    mismatch.category = "research".into();
    index.records.push(mismatch);
    let mut missing = index.records[1].clone();
    missing.token = "broken".into();
    missing.run_id = "broken".into();
    missing.inputs.clear();
    index.records.push(missing);
    persist(rt, &index).unwrap();
    let retained = history(rt).unwrap();
    assert!(retained[..3].iter().all(|r| r.workflow.is_none()));
    assert_eq!(workflows(rt).len(), 6);
    assert!(workflow_hints(rt, "hello again", None).is_empty());
    let selected = workflow_hints(rt, "write another draft", None);
    assert_eq!(
        selected.iter().map(|g| g.adopted).collect::<Vec<_>>(),
        [4, 3, 2]
    );
}

#[test]
fn cowork_results_do_not_vote_on_the_primary_delivery_or_on_each_other() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team = publish(rt);
    let view = access(rt, &team.id, "author", None, None).unwrap();
    let delivery = vote(rt, &view, Some(Rating::Revise)).unwrap();
    let mut index = read(rt).unwrap();
    let base = index.records[0].clone();
    let observation = |i: usize| Record {
        token: format!("help-{i}"),
        rating: if i == 1 {
            Rating::Revise
        } else {
            Rating::Adopted
        },
        cowork: Some(CoworkOrigin {
            tunnel_id: "audit".into(),
            invite_id: format!("ask-{i}"),
            message_id: format!("result-{i}"),
            requester_id: "lead".into(),
            requester_model: if i == 3 { "another" } else { "lead-model" }.into(),
            start_ms: [Some(0), None, Some(6), None][i],
            result_ms: [Some(100), Some(400), Some(200), None][i],
        }),
        ..base.clone()
    };
    index.records.extend((0..4).map(observation));
    persist(rt, &index).unwrap();
    let original = access(rt, &team.id, "author", None, None).unwrap();
    assert_eq!(original.token, delivery.token);
    assert_eq!(original.rating, Some(Rating::Revise));
    assert!(original.cowork.is_none());
    let counts = summary(rt);
    assert_eq!(
        counts.individual.values().copied().collect::<Vec<_>>(),
        vec![Quality {
            adopted: 0,
            revise: 1
        }]
    );
    assert!(counts.collaborations.is_empty());
    let groups = &counts.cowork["writer-model"];
    assert_eq!(groups.len(), 2);
    let group = groups
        .iter()
        .find(|g| g.requester_model == "lead-model")
        .unwrap();
    assert_eq!((group.adopted, group.revise), (2, 1));
    assert_eq!((group.started, group.median_start_ms), (2, Some(3)));
    assert_eq!((group.timed, group.median_result_ms), (3, Some(200)));
    assert_eq!(group.efficiency, None);
    let mut duplicate = observation(2);
    duplicate.token = "different-token".into();
    duplicate.cowork.as_mut().unwrap().message_id = "another-msg".into();
    index.records.push(duplicate);
    persist(rt, &index).unwrap();
    assert!(history(rt).is_err());
    index.records.pop();
    persist(rt, &index).unwrap();
    forget(rt, "help-1").unwrap();
    assert_eq!(history(rt).unwrap().len(), 4);
    assert_eq!(
        summary(rt).cowork["writer-model"]
            .iter()
            .find(|g| g.requester_model == "lead-model")
            .unwrap()
            .median_result_ms,
        Some(150)
    );
    vote(rt, &original, None).unwrap();
    assert!(summary(rt).individual.is_empty());
    assert_eq!(history(rt).unwrap().len(), 3);
    rt.settings.write().memory_inject = false;
    assert!(summary(rt).cowork.is_empty());
    assert_eq!(history(rt).unwrap().len(), 3);
    rt.settings.write().memory_inject = true;
    crate::workflow_reviewer::clear_memory(rt).unwrap();
    assert!(summary(rt).cowork.is_empty());
    assert!(history(rt).unwrap().is_empty());
}

fn vote(rt: &Runtime, row: &View, rating: Option<Rating>) -> Result<View> {
    access(
        rt,
        &row.id,
        &row.agent_id,
        Some((&row.session_id, &row.run_id)),
        Some(Change {
            revision: row.revision.as_ref().unwrap(),
            expected: row.token.as_deref(),
            rating,
        }),
    )
}

#[test]
fn a_delivery_has_one_reversible_rating_bound_to_its_author_and_run() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let team = publish(rt);
    let preview = access(rt, &team.id, "author", None, None).unwrap();
    assert!(preview.enabled && preview.available && preview.rating.is_none());
    assert!(!path(rt).exists());
    let key = ("writer-model".to_string(), "writing".to_string());
    assert!(access(
        rt,
        &team.id,
        "author",
        Some((&preview.session_id, "wrong-run")),
        None
    )
    .is_err());
    let adopted = vote(rt, &preview, Some(Rating::Adopted)).unwrap();
    assert!(vote(rt, &preview, Some(Rating::Revise)).is_err());
    assert_eq!(
        quality(rt)[&key],
        Quality {
            adopted: 1,
            revise: 0
        }
    );
    assert_eq!(quality(rt).len(), 1);
    let reopened =
        Runtime::open_for_inspection(rt.config.clone(), rt.workspace_root.clone()).unwrap();
    let observed = access(&reopened, &team.id, "author", None, None).unwrap();
    assert_eq!(observed.token, adopted.token);
    assert_eq!(observed.revision, preview.revision);
    let same = vote(&reopened, &observed, Some(Rating::Adopted)).unwrap();
    assert_eq!(same.token, adopted.token);
    let revise = vote(&reopened, &observed, Some(Rating::Revise)).unwrap();
    assert_ne!(revise.token, adopted.token);
    assert!(forget(rt, adopted.token.as_ref().unwrap()).is_err());
    assert!(vote(rt, &adopted, None).is_err());
    assert_eq!(
        quality(rt)[&key],
        Quality {
            adopted: 0,
            revise: 1
        }
    );
    let rows = history(rt).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].turn_id, "publish");
    let saved = fs::read_to_string(path(rt)).unwrap();
    for secret in [
        "original",
        "summary.md",
        "整理调研结论",
        "provider-model",
        "primary",
    ] {
        assert!(!saved.contains(secret));
    }
    rt.settings.write().memory_inject = false;
    assert!(quality(rt).is_empty());
    assert_eq!(history(rt).unwrap().len(), 1);
    assert!(vote(rt, &revise, Some(Rating::Adopted)).is_err());
    let withdrawn = vote(rt, &revise, None).unwrap();
    assert!(withdrawn.token.is_none() && !withdrawn.enabled);
    assert!(history(rt).unwrap().is_empty());
    rt.settings.write().memory_inject = true;
    assert!(quality(rt).is_empty());
}

#[test]
fn feedback_is_scoped_survives_archiving_and_cannot_return_after_a_clear() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let team = publish(rt);
    let before = access(rt, &team.id, "author", None, None).unwrap();
    let adopted = vote(rt, &before, Some(Rating::Adopted)).unwrap();
    let nested = rt.workspace_root.join("other");
    fs::create_dir_all(&nested).unwrap();
    let other = Runtime::open_for_inspection(rt.config.clone(), nested).unwrap();
    assert!(history(&other).unwrap().is_empty());
    assert!(quality(&other).is_empty());
    assert!(access(&other, &team.id, "author", None, None).is_err());
    fs::create_dir_all(path(&other).parent().unwrap()).unwrap();
    fs::copy(path(rt), path(&other)).unwrap();
    assert!(quality(&other).is_empty() && history(&other).is_err());
    let prior = fs::read(path(rt)).unwrap();
    crate::workflow_reviewer::clear_memory(rt).unwrap();
    assert!(!path(rt).exists());
    assert!(vote(rt, &before, Some(Rating::Adopted)).is_err());
    fs::write(path(rt), prior).unwrap();
    assert!(history(rt).unwrap().is_empty());
    let new = access(rt, &team.id, "author", None, None).unwrap();
    assert_ne!(new.revision, adopted.revision);
    let vote_after = vote(rt, &new, Some(Rating::Revise)).unwrap();
    rt.teams
        .mutate(&team.id, |team| {
            team.archived = true;
            Ok(())
        })
        .unwrap();
    assert!(vote(rt, &vote_after, Some(Rating::Adopted)).is_err());
    forget(rt, vote_after.token.as_ref().unwrap()).unwrap();
    assert!(history(rt).unwrap().is_empty());
}

#[test]
fn changed_artifacts_or_broken_index_cannot_be_rated() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let team = publish(rt);
    let preview = access(rt, &team.id, "author", None, None).unwrap();
    rt.settings.write().memory_generate = false;
    assert!(vote(rt, &preview, Some(Rating::Adopted)).is_err());
    rt.settings.write().memory_generate = true;
    fs::write(path(rt), b"invalid").unwrap();
    assert!(quality(rt).is_empty());
    assert!(vote(rt, &preview, Some(Rating::Adopted)).is_err());
    assert_eq!(fs::read(path(rt)).unwrap(), b"invalid");
    fs::remove_file(path(rt)).unwrap();
    fs::write(rt.workspace_root.join("summary.md"), "modified").unwrap();
    assert!(vote(rt, &preview, Some(Rating::Adopted)).is_err());
    assert!(
        !access(rt, &team.id, "author", None, None)
            .unwrap()
            .available
    );
    assert!(!path(rt).exists());
}

#[test]
fn an_input_set_is_one_downstream_observation_and_legacy_votes_stay_unpaired() {
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team = publish(rt);
    let view = access(rt, &team.id, "author", None, None).unwrap();
    vote(rt, &view, Some(Rating::Adopted)).unwrap();
    let mut index = read(rt).unwrap();
    let old = index.records[0].clone();
    assert!(!serde_json::to_value(&old)
        .unwrap()
        .as_object()
        .unwrap()
        .contains_key("inputs"));
    assert!(summary(rt).collaborations.is_empty());
    let a = Partner {
        category: "research".into(),
        model: "a".into(),
    };
    let b = Partner {
        category: "review".into(),
        model: "b".into(),
    };
    for (i, inputs) in [
        vec![a.clone(), b.clone()],
        vec![a.clone(), b],
        vec![a.clone(), a.clone()],
        vec![a],
    ]
    .into_iter()
    .enumerate()
    {
        index.records.push(Record {
            token: format!("t-{i}"),
            turn_id: format!("turn-{i}"),
            run_id: format!("r-{i}"),
            inputs,
            rating: if i == 0 {
                Rating::Revise
            } else {
                Rating::Adopted
            },
            ..old.clone()
        });
    }
    persist(rt, &index).unwrap();
    let before = summary(rt);
    assert_eq!(before.individual.len(), 1);
    assert_eq!(
        before.individual.values().next().unwrap(),
        &Quality {
            adopted: 4,
            revise: 1
        }
    );
    let cases = &before.collaborations["writer-model"];
    assert_eq!(cases.len(), 3);
    assert_eq!(cases.iter().map(|c| c.adopted + c.revise).sum::<usize>(), 4);
    let ab = cases
        .iter()
        .find(|c| c.inputs.len() == 2 && c.inputs[1].model == "b")
        .unwrap();
    assert_eq!((ab.adopted, ab.revise), (1, 1));
    forget(rt, "t-0").unwrap();
    let current = summary(rt);
    assert!(current.collaborations["writer-model"]
        .iter()
        .all(|r| r.revise == 0));
    rt.settings.write().memory_inject = false;
    assert!(summary(rt).collaborations.is_empty());
    rt.settings.write().memory_inject = true;
    crate::workflow_reviewer::clear_memory(rt).unwrap();
    assert!(summary(rt).collaborations.is_empty());
}

#[test]
fn partner_efficiency_reprices_local_receipts_without_freezing_prices_or_inventing_usage() {
    use crate::{model_evidence::ReceiptCounts, synthesis::impact::estimate::store_fixture_prices};
    use serde_json::json;
    let fixture = RuntimeFixture::new(Default::default(), true);
    let rt = &fixture.runtime;
    let team = publish(rt);
    let view = access(rt, &team.id, "author", None, None).unwrap();
    vote(rt, &view, Some(Rating::Adopted)).unwrap();
    let mut index = read(rt).unwrap();
    let old = index.records.pop().unwrap();
    let inputs = vec![Partner {
        model: "source".into(),
        category: "research".into(),
    }];
    for (i, ms) in [900, 400, 500, 12_000].into_iter().enumerate() {
        let n = i + 1;
        let counter = ReceiptCounts {
            input: Some(1000),
            output: Some(100),
            read: Some(400),
            write: Some(0),
        };
        index.records.push(Record {
            token: format!("vote-{i}"),
            run_id: format!("run-{i}"),
            turn_id: format!("turn-{i}"),
            inputs: inputs.clone(),
            rating: if i == 0 {
                Rating::Revise
            } else {
                Rating::Adopted
            },
            effort: Some(DeliveryEffort {
                elapsed_ms: ms,
                requests: n as u64,
                tokens: Some(1100 * n as u64),
                kei: vec![counter; n],
            }),
            ..old.clone()
        });
    }
    // Old ratings still count towards adoption but never acquire a duration.
    index.records.push(Record { inputs, ..old });
    persist(rt, &index).unwrap();
    let before = fs::read(path(rt)).unwrap();
    let observe = || summary(rt).collaborations["writer-model"][0].clone();
    let no_prices = observe();
    assert_eq!((no_prices.adopted, no_prices.revise), (4, 1));
    let sample = no_prices.efficiency.unwrap();
    assert_eq!(
        sample,
        PartnerEfficiency {
            samples: 4,
            median_ms: 700,
            median_requests: 3,
            median_tokens: Some(2750),
            median_cost_microusd: None
        }
    );
    let prices = |at, ratio| {
        store_fixture_prices(
            &rt.outer_home,
            at,
            json!({
                "success":true,"group_ratio":{"base":ratio,"lower":0.5,"other":4.0},
                "data":[{"model_name":"writer-model","quota_type":0,"enable_groups":["base","lower"],
                        "model_ratio":1.0,"completion_ratio":2.0,"cache_ratio":0.25}]
            }),
        )
    };
    prices(Utc::now() - chrono::TimeDelta::hours(25), 1.);
    assert_eq!(observe().efficiency, Some(sample));
    prices(Utc::now() - chrono::TimeDelta::minutes(5), 1.);
    // (600 cold + 100 cache equivalent + 200 output equivalent) * 2 micro-USD.
    assert_eq!(
        observe().efficiency.unwrap().median_cost_microusd,
        Some(4500)
    );
    prices(Utc::now(), 2.);
    assert_eq!(
        observe().efficiency.unwrap().median_cost_microusd,
        Some(9000)
    );
    let history = serde_json::to_value(history(rt).unwrap()).unwrap();
    assert!(history[0].get("efficiency").is_none());
    assert_eq!(history[1]["efficiency"]["median_cost_microusd"], 14400);
    assert!(history[1].get("effort").is_none());
    assert_eq!(fs::read(path(rt)).unwrap(), before);
    let effort = index.records[3].effort.as_mut().unwrap();
    effort.kei.pop();
    effort.tokens = None;
    persist(rt, &index).unwrap();
    let partial = observe().efficiency.unwrap();
    assert_eq!(partial.median_ms, 700);
    assert_eq!(partial.median_cost_microusd, None);
    assert_eq!(partial.median_tokens, None);
    forget(rt, "vote-3").unwrap();
    assert_eq!(
        observe().efficiency,
        Some(PartnerEfficiency {
            samples: 3,
            median_ms: 500,
            median_requests: 2,
            median_tokens: Some(2200),
            median_cost_microusd: Some(7200)
        })
    );
    assert_eq!(observe().revise, 1);
}
