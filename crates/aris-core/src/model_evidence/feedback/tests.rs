use super::*;
use crate::{model_evidence::delivery::tests::publish, tests::RuntimeFixture};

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
