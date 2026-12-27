use super::*;
use crate::{model_evidence::ReceiptCounts, synthesis::impact::estimate::store_fixture_prices};
use serde_json::json;

#[test]
fn cost_breaks_only_a_complete_tie_in_quality_and_speed_and_modes_must_be_comparable() {
    use crate::model_evidence::{WorkflowGroup, WorkflowMode};
    let choice = |mode: &str, adopted, cost, requests| WorkflowGroup {
        workflow: flow(mode),
        adopted,
        revise: 4 - adopted,
        modes: vec![WorkflowMode {
            mode: mode.into(),
            adopted,
            revise: 4 - adopted,
            median_ms: 130,
            median_requests: requests,
            median_tokens: None,
            median_cost_microusd: cost,
            preferred: false,
        }],
    };
    let decide = |mut rows: Vec<WorkflowGroup>| {
        modes::prefer(&mut rows);
        rows.into_iter()
            .flat_map(|g| g.modes)
            .filter(|m| m.preferred)
            .map(|m| m.mode)
            .collect::<Vec<_>>()
    };
    let a = choice("solo", 3, Some(0), 4);
    let b = choice("parallel", 3, Some(10), 3);
    assert_eq!(decide(vec![a.clone(), b.clone()]), ["solo"]);
    assert_eq!(
        decide(vec![a.clone(), choice("parallel", 3, None, 3)]),
        ["parallel"]
    );
    assert_eq!(
        decide(vec![a.clone(), choice("parallel", 4, Some(50), 9)]),
        ["parallel"]
    );
    assert!(decide(vec![
        choice("solo", 2, Some(0), 1),
        choice("parallel", 1, None, 5)
    ])
    .is_empty());
    let mut other = b.clone();
    other.workflow.nodes.last_mut().unwrap().category = "review".into();
    assert!(decide(vec![a.clone(), other]).is_empty());
    let mut generic = vec![a, b];
    for g in &mut generic {
        g.workflow.intents = vec!["general".into()];
    }
    assert!(decide(generic).is_empty());
}

fn flow(kind: &str) -> Workflow {
    let nodes = match kind {
        "solo" => vec![node("writing", &[])],
        "chain" => vec![node("research", &[]), node("writing", &[0])],
        _ => vec![
            node("research", &[]),
            node("review", &[]),
            node("writing", &[0, 1]),
        ],
    };
    Workflow::from_graph("research and write", nodes).unwrap()
}

fn observation(original: &Record, id: usize, kind: &str, ms: u64, vote: Rating) -> Record {
    let graph = flow(kind);
    let mut r = sample(original, id, id, &graph, vote);
    let lanes = graph
        .nodes
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let name = if i + 1 == graph.nodes.len() {
                r.model.clone()
            } else {
                "private-model".into()
            };
            let count = i + 1;
            let receipt = ReceiptCounts {
                input: Some(20),
                output: Some(10),
                read: Some(0),
                write: Some(0),
            };
            (
                name,
                DeliveryEffort {
                    elapsed_ms: 20,
                    requests: count as u64,
                    tokens: Some(30 * count as u64),
                    kei: vec![receipt; count],
                },
            )
        })
        .collect();
    r.workflow_run = Some(WorkflowRun {
        parallel: kind == "parallel",
        elapsed_ms: ms,
        lanes,
    });
    r
}

#[test]
fn scope_limits_votes_costs_recommendations_and_withdrawals_even_for_identical_teams() {
    use crate::model_evidence::WorkflowScope::*;
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let base = example(rt);
    let mut index = read(rt).unwrap();
    index.records.clear();
    // Same three teams try the same two graphs on tasks with opposite
    // outcomes. Legacy, sparse and unrated modes must not supply votes.
    for (scope_index, scope) in [None, Some(Focused), Some(Extended), Some(Condensed)]
        .into_iter()
        .enumerate()
    {
        for (offset, kind) in ["solo", "parallel"].into_iter().enumerate() {
            for team in 0..3 {
                if scope == Some(Condensed) && team == 2 {
                    continue;
                }
                let vote = if (scope == Some(Extended)) == (kind == "parallel") {
                    Rating::Adopted
                } else {
                    Rating::Revise
                };
                let mut r = observation(
                    &base,
                    scope_index * 6 + offset * 3 + team,
                    kind,
                    100 + scope_index as u64 * 100 + team as u64,
                    vote,
                );
                r.team_id = format!("private-team-{team}");
                r.workflow.as_mut().unwrap().scope = scope;
                index.records.push(r);
            }
        }
    }
    persist(rt, &index).unwrap();
    assert_eq!(workflows(rt).len(), 8);
    let short = "调研后写一篇 200 字文案";
    let long = "调研后写一篇 3000 字文案";
    for (goal, expected, kind, time) in [
        ("research and write", None, "solo", 101),
        (short, Some(Focused), "solo", 201),
        (long, Some(Extended), "parallel", 301),
    ] {
        let hints = workflow_hints(rt, goal, None);
        assert_eq!(hints.len(), 2, "{goal}");
        assert!(hints
            .iter()
            .all(|h| h.workflow.scope == expected && h.adopted + h.revise == 3));
        assert_eq!(hints[0].modes[0].mode, kind);
        assert_eq!(hints[0].modes[0].median_ms, time);
        assert!(hints[0].modes[0].preferred && !hints[1].modes[0].preferred);
        assert!(workflow_hints(rt, goal, Some("private-team-1")).is_empty());
    }
    assert!(workflow_hints(rt, "调研 5 家中转站，写 200 字文案", None).is_empty());
    forget(rt, "sample-15").unwrap();
    let remaining = workflow_hints(rt, long, None);
    assert_eq!(remaining.len(), 1);
    assert!(!remaining[0].modes[0].preferred);
    assert!(workflow_hints(rt, short, None)[0].modes[0].preferred);
    assert!(workflows(rt)
        .iter()
        .filter(|r| r.workflow.scope == Some(Extended))
        .flat_map(|g| &g.modes)
        .all(|m| !m.preferred));
}

#[test]
fn unrecognized_scope_is_not_a_legacy_vote_or_a_reason_to_lose_the_index() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let base = example(rt);
    let mut index = read(rt).unwrap();
    index.records = (0..3)
        .map(|i| observation(&base, i, "solo", 100, Rating::Adopted))
        .collect();
    let mut raw = serde_json::to_value(index).unwrap();
    raw["records"][2]["workflow"]["scope"] = json!("private goal that should stay local");
    fs::write(path(rt), raw.to_string()).unwrap();
    let history = history(rt).unwrap();
    assert_eq!(history.len(), 3);
    assert!(history[0].workflow.is_none());
    assert!(workflow_hints(rt, "research and write", None).is_empty());
    assert_eq!(workflows(rt)[0].adopted, 2);
    forget(rt, "sample-2").unwrap();
    assert_eq!(read(rt).unwrap().records.len(), 2);
}

#[test]
fn the_same_graph_can_run_in_series_or_in_parallel_and_team_revisions_replace_one_sample() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let base = example(rt);
    let mut index = read(rt).unwrap();
    index.records.clear();
    for (i, ms) in [102u64, 100, 1500, 302, 300, 320].into_iter().enumerate() {
        let kind = if i < 3 { "parallel" } else { "serial" };
        index
            .records
            .push(observation(&base, i, kind, ms, Rating::Adopted));
    }
    persist(rt, &index).unwrap();
    let groups = || workflow_hints(rt, "research and write the report", None);
    let read_modes = || groups().remove(0).modes;
    assert_eq!(groups().len(), 1);
    let both = read_modes();
    assert_eq!(both.len(), 2);
    assert_eq!(
        (both[0].mode.as_str(), both[0].adopted, both[0].median_ms),
        ("parallel", 3, 102)
    );
    assert!(both[0].preferred && !both[1].preferred);
    assert_eq!((both[1].mode.as_str(), both[1].median_ms), ("serial", 302));
    assert_eq!(
        (both[0].median_requests, both[0].median_tokens),
        (6, Some(180))
    );
    assert_eq!(both[0].median_cost_microusd, None);
    let anonymous = serde_json::to_string(&both).unwrap();
    assert!(!anonymous.contains("private") && !anonymous.contains("writer-model"));
    let local = serde_json::to_string(&history(rt).unwrap()).unwrap();
    assert!(!local.contains("workflow_run") && !local.contains("lanes"));
    let mut later = observation(&base, 10, "serial", 410, Rating::Revise);
    later.team_id = index.records[0].team_id.clone();
    index.records.push(later);
    persist(rt, &index).unwrap();
    let hints = read_modes();
    assert_eq!(hints.len(), 1);
    assert_eq!(
        (hints[0].adopted, hints[0].revise, hints[0].preferred),
        (3, 1, false)
    );
    assert_eq!(workflows(rt)[0].modes[0].adopted, 2);
    forget(rt, "sample-10").unwrap();
    assert_eq!(read_modes(), both);
    let omit = workflow_hints(rt, "research and write", Some("private-team-0"));
    assert_eq!(omit[0].modes.len(), 1);
    assert!(!omit[0].modes[0].preferred);
}

#[test]
fn dispatch_medians_reprice_a_complete_mixed_model_run_and_round_only_once() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let base = example(rt);
    let mut index = read(rt).unwrap();
    index.records = (0..3)
        .map(|i| observation(&base, i, "parallel", 111, Rating::Adopted))
        .collect();
    persist(rt, &index).unwrap();
    let prices = |factor: f64| {
        store_fixture_prices(
            &rt.outer_home,
            Utc::now(),
            json!({
                "success":true,"group_ratio":{"base":factor},
                "data":[
                    {"model_name":"private-model","quota_type":1,"enable_groups":["base"],"model_price":0.0000001},
                    {"model_name":base.model,"quota_type":1,"enable_groups":["base"],"model_price":0.0000002}]
            }),
        )
    };
    let read_mode = || workflows(rt).remove(0).modes.remove(0);
    let before = fs::read(path(rt)).unwrap();
    prices(1.0);
    // 3 source attempts at 0.1 and 3 publisher attempts at 0.2 micro USD.
    assert_eq!(read_mode().median_cost_microusd, Some(1));
    prices(10.0);
    assert_eq!(read_mode().median_cost_microusd, Some(9));
    assert_eq!(fs::read(path(rt)).unwrap(), before);
    let upstream = &mut index.records[0].workflow_run.as_mut().unwrap().lanes[0].1;
    upstream.tokens = None;
    upstream.kei.clear();
    persist(rt, &index).unwrap();
    let partial = read_mode();
    assert_eq!(
        (partial.median_tokens, partial.median_cost_microusd),
        (None, None)
    );
    assert_eq!((partial.median_requests, partial.adopted), (6, 3));
}

#[test]
fn contradictory_dispatch_metadata_drops_only_the_measurement_and_a_tie_has_no_winner() {
    let f = RuntimeFixture::new(Default::default(), true);
    let rt = &f.runtime;
    let base = example(rt);
    let mut index = read(rt).unwrap();
    index.records.clear();
    for i in 0..6 {
        let mut r = observation(&base, i, "chain", 100, Rating::Adopted);
        let run = r.workflow_run.as_mut().unwrap();
        match i {
            0 => run.parallel = true,
            1 => run.lanes[0].0 = "wrong-upstream".into(),
            2 => run.lanes[1].0 = "wrong-publisher".into(),
            3 => run.elapsed_ms = 30,
            4 => run.lanes[1].1.requests = u64::MAX,
            _ => run.lanes[1].1.tokens = Some(1),
        }
        index.records.push(r);
    }
    persist(rt, &index).unwrap();
    let first = &workflows(rt)[0];
    assert_eq!(first.adopted, 6);
    assert!(first.modes.is_empty());
    index.records.clear();
    for i in 10..16 {
        let kind = if i < 13 { "parallel" } else { "serial" };
        index
            .records
            .push(observation(&base, i, kind, 100, Rating::Adopted));
    }
    persist(rt, &index).unwrap();
    let both = &workflows(rt)[0].modes;
    assert_eq!(both.len(), 2);
    assert!(both.iter().all(|m| !m.preferred));
    // Missing optional performance fields do not invalidate a legacy vote.
    let mut raw = serde_json::to_value(&index).unwrap();
    raw["records"][0]["workflow_run"] = json!("old");
    fs::write(path(rt), raw.to_string()).unwrap();
    let prior = &workflows(rt)[0];
    assert_eq!(prior.adopted, 6);
    assert_eq!(prior.modes[0].adopted, 2);
}
