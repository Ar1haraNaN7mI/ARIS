use super::*;
use crate::{LlmBackend, LlmProtocol};
use std::sync::{Arc, Barrier};

fn route() -> LlmConfig {
    LlmConfig {
        model: "fixture-kei-main".into(),
        base_url: "https://private-gateway.example/v1".into(),
        api_key: "fixture-credential-900".into(),
        backend: LlmBackend::Kei,
        protocol: LlmProtocol::ChatCompletions,
        ..LlmConfig::default()
    }
}

fn blocked(home: &Path, config: &LlmConfig, at: i64) -> KeiHealth {
    acquire_at(home, config, at)
        .err()
        .expect("unavailable route")
        .health
}

#[test]
fn records_are_private_and_isolate_keys_models_protocols_homes_and_gateways() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let config = route();
    let at = now();
    acquire_at(home, &config, at).unwrap().success();
    assert!(!home.join("kei-health").exists());
    acquire_at(home, &config, at)
        .unwrap()
        .failure_at(Some(429), false, Some("120"), at);
    let snapshot = KeiHealthSnapshot::read(home);
    let status = snapshot.lookup(&config).unwrap();
    assert_eq!(status.reason, KeiFailure::RateLimit);
    assert_eq!(status.state, KeiHealthState::Cooldown);
    assert_eq!(blocked(home, &config, at + 1).retry_after_secs, 120);
    assert_eq!(blocked(home, &config, at + 119_999).retry_after_secs, 1);
    let raw = fs::read_to_string(home.join("kei-health/active.json")).unwrap();
    for item in [&config.api_key, &config.model, &config.base_url] {
        assert!(!raw.contains(item));
    }
    for other in [
        LlmConfig {
            model: "different".into(),
            ..config.clone()
        },
        LlmConfig {
            api_key: "rotated".into(),
            ..config.clone()
        },
        LlmConfig {
            base_url: "https://different.example/v1".into(),
            ..config.clone()
        },
        LlmConfig {
            protocol: LlmProtocol::Responses,
            ..config.clone()
        },
    ] {
        assert!(snapshot.lookup(&other).is_none());
        assert!(acquire_at(home, &other, at).is_ok());
    }
    assert!(acquire_at(&home.join("another"), &config, at).is_ok());
    let mut alias = config.clone();
    alias.base_url.push('/');
    assert_eq!(snapshot.lookup(&alias), Some(status));
    assert!(acquire_at(home, &config, at + 120_000 + DAY_MS).is_ok());
    assert!(skip(
        &LlmConfig {
            model: config.api_key.clone(),
            ..config
        },
        blocked(home, &route(), at)
    )
    .model
    .is_empty());
}

#[test]
fn parallel_failures_share_one_deadline_then_only_one_real_call_can_probe() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let config = route();
    let at = now();
    let first = acquire_at(home, &config, at).unwrap();
    let second = acquire_at(home, &config, at).unwrap();
    let stale = acquire_at(home, &config, at).unwrap();
    first.failure_at(Some(503), false, None, at);
    second.failure_at(Some(429), false, Some("90"), at);
    stale.success();
    let state = blocked(home, &config, at);
    assert_eq!((state.failures, state.retry_after_secs), (1, 90));

    let ready = at + 90_000;
    let barrier = Arc::new(Barrier::new(8));
    let probes = std::thread::scope(|scope| {
        let lanes = (0..8)
            .map(|_| {
                let gate = barrier.clone();
                let profile = config.clone();
                scope.spawn(move || {
                    gate.wait();
                    acquire_at(home, &profile, ready)
                })
            })
            .collect::<Vec<_>>();
        lanes
            .into_iter()
            .map(|lane| lane.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert_eq!(probes.iter().filter(|p| p.is_ok()).count(), 1);
    assert!(probes
        .iter()
        .filter_map(|p| p.as_ref().err())
        .all(|s| s.health.state == KeiHealthState::Probing));
    let view = || {
        load(&home.join("kei-health")).unwrap()[&config.replay_route()]
            .view(&home.join("kei-health"), ready)
            .state
    };
    assert_eq!(view(), KeiHealthState::Probing);
    drop(probes); // a cancelled recovery must immediately release its slot
    assert_eq!(view(), KeiHealthState::ProbeReady);
    acquire_at(home, &config, ready).unwrap().success();
    assert!(KeiHealthSnapshot::read(home).is_empty());
    assert_eq!(
        fs::read_dir(home.join("kei-health"))
            .unwrap()
            .filter_map(Result::ok)
            .filter(|f| f.file_name().to_string_lossy().starts_with("probe-"))
            .count(),
        0
    );
}

#[test]
fn backoff_is_bounded_and_retry_after_accepts_both_http_forms() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let config = route();
    let mut at = now();
    for (index, seconds) in [15, 30, 60, 120, 240, 300, 300].into_iter().enumerate() {
        acquire_at(home, &config, at)
            .unwrap()
            .failure_at(None, false, None, at);
        let state = blocked(home, &config, at);
        assert_eq!(state.reason, KeiFailure::Connection);
        assert_eq!(state.retry_after_secs, seconds);
        assert_eq!(state.failures, index as u32 + 1);
        at += seconds as i64 * 1000;
    }
    assert_eq!(
        retry_ms(Some("Sat, 01 Jan 2000 00:01:00 GMT"), 946684800000),
        60_000
    );
    assert_eq!(
        retry_ms(Some("Sat, 01 Jan 2000 00:01:00 GMT"), 946684900000),
        0
    );
    assert_eq!(retry_ms(Some(" 42 "), 0), 42_000);
    assert_eq!(retry_ms(Some("1000000"), 0), DAY_MS);
    assert_eq!(retry_ms(Some("-1"), 0), 0);
}

#[test]
fn manual_reset_survives_late_completion_of_an_old_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let config = route();
    let at = now();
    for success in [true, false] {
        acquire_at(home, &config, at)
            .unwrap()
            .failure_at(None, true, None, at);
        assert_eq!(blocked(home, &config, at).reason, KeiFailure::Timeout);
        let old = acquire_at(home, &config, at + 30_000).unwrap();
        reset_kei_health(home, &config).unwrap();
        acquire_at(home, &config, at)
            .unwrap()
            .failure_at(Some(502), false, None, at);
        if success {
            old.success()
        } else {
            old.failure_at(Some(503), false, None, at);
        }
        let state = blocked(home, &config, at);
        assert_eq!((state.http_status, state.failures), (Some(502), 1));
        reset_kei_health(home, &config).unwrap();
    }
}

#[test]
fn invalid_or_unwritable_state_never_blocks_regular_requests() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let config = route();
    fs::write(home.join("kei-health"), "ordinary file").unwrap();
    acquire(home, &config)
        .unwrap()
        .failure(Some(503), false, None);
    assert!(KeiHealthSnapshot::read(home).is_empty());
    assert!(reset_kei_health(home, &config).is_err());
    assert!(acquire(home, &config).is_ok());
    fs::remove_file(home.join("kei-health")).unwrap();
    fs::create_dir_all(home.join("kei-health")).unwrap();
    fs::write(home.join("kei-health/active.json"), "{partial").unwrap();
    acquire(home, &config)
        .unwrap()
        .failure(Some(503), false, None);
    assert_eq!(
        KeiHealthSnapshot::read(home)
            .lookup(&config)
            .unwrap()
            .failures,
        1
    );
}
