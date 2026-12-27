//! Anonymous public-price snapshot for local KEI dispatch decisions.
//! Persist only standard reference costs, never the gateway response.
use super::{gateway, pricing::Catalog, usage::Usage};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

// Bump the version when changing the reference request or pricing semantics.
const FILE: &str = "kei-public-prices-v1.json";
const LOCK: &str = "kei-public-prices.lock";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    requested_at: DateTime<Utc>,
    usd: BTreeMap<String, f64>,
}

fn model_id(name: &str) -> String {
    format!("{:x}", Sha256::digest(name.as_bytes()))
}

fn read(home: &Path) -> Option<Snapshot> {
    let path = home.join(FILE);
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    let snapshot: Snapshot = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let age = Utc::now() - snapshot.requested_at;
    (age >= TimeDelta::zero() && age < TimeDelta::hours(24)).then_some(snapshot)
}

/// Read cached upper USD prices for one 10k-input, 2k-output uncached text
/// request. Callers select official KEI models only. This never initiates I/O
/// beyond reading the local snapshot, even if the snapshot has expired.
pub fn reference_prices(home: &Path, models: &[String]) -> BTreeMap<String, f64> {
    let Some(snapshot) = read(home) else {
        return BTreeMap::new();
    };
    models
        .iter()
        .filter_map(|name| {
            let price = *snapshot.usd.get(&model_id(name))?;
            (price.is_finite() && price >= 0.).then(|| (name.clone(), price))
        })
        .collect()
}

pub(super) fn store(home: &Path, requested_at: DateTime<Utc>, catalog: &Catalog) -> Result<()> {
    let usage = Usage {
        calls: 1,
        attempts: 1,
        input_tokens: Some(10_000),
        output_tokens: Some(2_000),
        cache_read_tokens: Some(0),
        cache_write_tokens: Some(0),
        ..Usage::default()
    };
    let usd: BTreeMap<_, _> = catalog
        .models()
        .filter_map(|name| {
            let high = catalog.quote(name, &usage).2?;
            Some((model_id(name), high))
        })
        .collect();
    ensure!(!usd.is_empty(), "KEI 公开价中暂无可用的模型报价");

    fs::create_dir_all(home)?;
    let path = home.join(LOCK);
    if let Ok(meta) = fs::symlink_metadata(&path) {
        ensure!(meta.is_file(), "公开价缓存目录不可用");
    }
    let guard = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    guard.lock_exclusive()?;
    // No lock during network access. A slower earlier estimate must not replace
    // a newer refresh, including when a billing lookup delayed its completion.
    if read(home).is_some_and(|previous| previous.requested_at > requested_at) {
        return Ok(());
    }
    let snapshot = Snapshot { requested_at, usd };
    crate::settings::atomic_write(&home.join(FILE), &serde_json::to_vec(&snapshot)?)
}

/// Explicit user refresh. A fresh lookup has no keys and requests only the
/// official public catalog through the same no-redirect client as estimates.
pub async fn refresh_reference_prices(home: PathBuf) -> Result<()> {
    let mut lookup = gateway::Lookup::default();
    lookup.catalog = true;
    let requested_at = Utc::now();
    let public = lookup
        .fetch()
        .await
        .catalog
        .context("KEI 公开价暂不可用，请稍后重试")?;
    tokio::task::spawn_blocking(move || store(&home, requested_at, &public)).await?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::RuntimeFixture;
    use serde_json::json;

    fn catalog(flat: f64) -> Catalog {
        let response = json!({
            "success":true,
            "unknown":"private-upstream-field",
            "group_ratio":{"basic":0.5,"fast":1.5,"unrelated":40},
            "data":[
                {"model_name":"text","quota_type":0,"model_ratio":1.25,
                 "completion_ratio":4,"cache_ratio":0,"create_cache_ratio":3,
                 "enable_groups":["basic","fast"],"description":"private-description"},
                {"model_name":"fixed","quota_type":1,"model_price":flat,
                 "enable_groups":["fast"],"api_key":"private-key"},
                {"model_name":"free","quota_type":1,"model_price":0,"enable_groups":["fast"]},
                {"model_name":"tier","quota_type":0,"billing_mode":"tiered_expr",
                 "billing_expr":"private-expression","enable_groups":["basic"]},
                {"model_name":"invalid","quota_type":1,"model_price":-1,"enable_groups":["fast"]},
                {"model_name":"duplicate","quota_type":1,"model_price":1,"enable_groups":["fast"]},
                {"model_name":"duplicate","quota_type":1,"model_price":2,"enable_groups":["fast"]}
            ]
        });
        super::super::pricing::parse(&serde_json::to_vec(&response).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn reference_uses_high_uncached_quotes_and_persists_no_gateway_payload() {
        let fixture = RuntimeFixture::new(Default::default(), false);
        let home = &fixture.runtime.outer_home;
        let models = [
            "text",
            "fixed",
            "free",
            "tier",
            "invalid",
            "duplicate",
            "unknown",
        ]
        .map(str::to_owned);
        assert!(reference_prices(home, &models).is_empty());
        assert!(!home.join(FILE).exists() && !home.join(LOCK).exists());
        store(home, Utc::now(), &catalog(0.25)).unwrap();
        let prices = reference_prices(home, &models);
        assert_eq!(prices.len(), 3);
        // (10,000 + 2,000 * 4) * $2.50 per million * highest eligible group 1.5.
        assert!((prices["text"] - 0.0675).abs() < 1e-12);
        assert_eq!(prices["fixed"], 0.375);
        assert_eq!(prices["free"], 0.0);
        assert_eq!(reference_prices(home, &models[1..2]).len(), 1);

        let wire = fs::read_to_string(home.join(FILE)).unwrap();
        let snapshot: Snapshot = serde_json::from_str(&wire).unwrap();
        assert_eq!(snapshot.usd.len(), 3);
        assert!(snapshot
            .usd
            .keys()
            .all(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())));
        for field in [
            "private-",
            "api_key",
            "description",
            "group_ratio",
            "fixed",
            "text",
        ] {
            assert!(!wire.contains(field));
        }
    }

    #[tokio::test]
    async fn missing_expired_future_or_corrupt_snapshot_gives_no_reference() {
        let fixture = RuntimeFixture::new(Default::default(), false);
        let home = &fixture.runtime.outer_home;
        let prices = || reference_prices(home, &["fixed".into()]);
        let now = Utc::now();
        for timestamp in [now - TimeDelta::hours(24), now + TimeDelta::hours(1)] {
            store(home, timestamp, &catalog(1.)).unwrap();
            assert!(prices().is_empty());
        }
        fs::write(home.join(FILE), b"{broken").unwrap();
        assert!(prices().is_empty());
        store(home, now - TimeDelta::hours(23), &catalog(1.)).unwrap();
        assert_eq!(prices()["fixed"], 1.5);
        let empty = super::super::pricing::parse(br#"{"success":true,"data":[]}"#).unwrap();
        assert!(store(home, now, &empty).is_err());
        assert_eq!(prices()["fixed"], 1.5);
    }

    #[tokio::test]
    async fn concurrent_writers_cannot_replace_a_newer_reference_with_a_slow_response() {
        let fixture = RuntimeFixture::new(Default::default(), false);
        let home = &fixture.runtime.outer_home;
        let now = Utc::now();
        std::thread::scope(|scope| {
            for i in 1..=4 {
                scope.spawn(move || {
                    store(home, now - TimeDelta::seconds(4 - i), &catalog(i as f64)).unwrap();
                });
            }
        });
        store(home, now - TimeDelta::minutes(1), &catalog(10.)).unwrap();
        assert_eq!(reference_prices(home, &["fixed".into()])["fixed"], 6.);
    }
}
