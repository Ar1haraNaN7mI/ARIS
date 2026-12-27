//! Read-only KEI public pricing and, only on explicit request, recent charges.
//! Neither the plan nor the serialized report contains keys or KEI request IDs.
use super::pricing::{self, Catalog};
use reqwest::{redirect::Policy, Client, Url};
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};
use tokio::task::JoinSet;

const ORIGIN: &str = "https://kei-code.com";

pub fn official(url: &str) -> bool {
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    url.origin().ascii_serialization() == ORIGIN
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && matches!(url.path(), "/" | "/v1" | "/v1/")
}

#[derive(Default)]
pub(super) struct Lookup {
    pub catalog: bool,
    // A single key can serve several model profiles and teams.
    by_key: HashMap<String, HashSet<String>>,
    claimed: HashSet<String>,
    duplicates: HashSet<String>,
}

#[derive(Default)]
pub(super) struct Rates {
    pub catalog: Option<Catalog>,
    // Absent = log unavailable. None = log available, no confirmed charge.
    charges: HashMap<String, Option<u64>>,
    unit: Option<f64>,
}

impl Rates {
    pub fn reconcile(&self, ids: &[String], attempts: usize) -> (&'static str, usize, Option<f64>) {
        if ids.is_empty() {
            return ("unmatched", 0, None);
        }
        let mut matched = 0;
        let mut sum = 0u128;
        let mut seen = HashSet::new();
        for id in ids {
            if let Some(Some(quota)) = self.charges.get(id) {
                if seen.insert(id) {
                    matched += 1;
                    sum += *quota as u128;
                }
            }
        }
        if matched == 0 {
            let unavailable = ids.iter().any(|id| !self.charges.contains_key(id));
            return (
                if unavailable {
                    "unavailable"
                } else {
                    "unmatched"
                },
                0,
                None,
            );
        }
        if matched != attempts || ids.len() != attempts {
            return ("partial", matched, None);
        }
        let usd = self
            .unit
            .map(|unit| sum as f64 / unit)
            .filter(|n| n.is_finite());
        (
            if usd.is_some() {
                "matched"
            } else {
                "unavailable"
            },
            matched,
            usd,
        )
    }
}

#[derive(Deserialize)]
struct Envelope<T> {
    success: bool,
    data: T,
}

#[derive(Deserialize)]
struct Status {
    quota_per_unit: f64,
}

#[derive(Deserialize)]
struct Record {
    #[serde(rename = "type")]
    kind: i64,
    request_id: Option<String>,
    quota: Option<i64>,
    other: Option<String>,
}

fn confirmed(other: Option<&str>) -> bool {
    let Some(raw) = other.filter(|s| !s.is_empty()) else {
        return true;
    };
    let Ok(meta) = serde_json::from_str::<serde_json::Value>(raw) else {
        return false;
    };
    meta.is_null() || (meta.is_object() && meta.get("usage_unconfirmed").is_none_or(|v| v == false))
}

fn match_rows(data: &[u8], ids: HashSet<String>) -> Option<HashMap<String, Option<u64>>> {
    let result: Envelope<Vec<Record>> = serde_json::from_slice(data).ok()?;
    if !result.success {
        return None;
    }
    let mut charges: HashMap<_, _> = ids.into_iter().map(|id| (id, None)).collect();
    let mut seen = HashSet::new();
    for row in result.data {
        if !matches!(row.kind, 2 | 6) {
            continue;
        }
        let Some(id) = row.request_id else { continue };
        let Some(amount) = charges.get_mut(&id) else {
            continue;
        };
        // A refund or two entries with the same ID invalidate the match
        // regardless of which row appears first.
        let first = seen.insert(id);
        *amount = if first && row.kind == 2 && confirmed(row.other.as_deref()) {
            row.quota.and_then(|q| q.try_into().ok())
        } else {
            None
        };
    }
    Some(charges)
}

async fn get(client: &Client, url: &str, key: Option<&str>) -> Option<Vec<u8>> {
    let mut req = client.get(url);
    if let Some(key) = key {
        req = req.bearer_auth(key);
    }
    let response = req.send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    Some(response.bytes().await.ok()?.to_vec())
}

async fn fetch_catalog(client: &Client, origin: &str, wanted: bool) -> Option<Catalog> {
    if !wanted {
        return None;
    }
    pricing::parse(&get(client, &format!("{origin}/api/pricing"), None).await?)
}

async fn fetch_unit(client: &Client, origin: &str) -> Option<f64> {
    let result: Envelope<Status> =
        serde_json::from_slice(&get(client, &format!("{origin}/api/status"), None).await?).ok()?;
    let unit = result.data.quota_per_unit;
    (result.success && unit.is_finite() && unit > 0.).then_some(unit)
}

impl Lookup {
    pub fn add(&mut self, ids: &[String], key: Option<String>) {
        for id in ids {
            if !self.claimed.insert(id.clone()) {
                self.duplicates.insert(id.clone());
            }
        }
        if let Some(key) = key.filter(|key| !key.trim().is_empty()) {
            self.by_key
                .entry(key)
                .or_default()
                .extend(ids.iter().cloned());
        }
    }

    pub fn unique(&self, id: &str) -> bool {
        !self.duplicates.contains(id)
    }

    pub fn needed(&self) -> bool {
        self.catalog || !self.by_key.is_empty()
    }

    pub async fn fetch(self) -> Rates {
        self.fetch_at(ORIGIN).await
    }

    #[cfg(test)]
    pub(super) async fn fetch_fixture(self) -> (Rates, Vec<(String, Option<String>)>) {
        let (origin, server, mut requests) = tests::mock().await;
        let rates = self.fetch_at(&origin).await;
        server.abort();
        let mut calls = vec![];
        while let Ok(request) = requests.try_recv() {
            calls.push(request);
        }
        (rates, calls)
    }

    async fn fetch_at(mut self, origin: &str) -> Rates {
        let Ok(client) = Client::builder()
            .redirect(Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
        else {
            return Rates::default();
        };
        for ids in self.by_key.values_mut() {
            ids.retain(|id| !self.duplicates.contains(id));
        }
        self.by_key.retain(|_, ids| !ids.is_empty());
        let billing = async {
            let mut rates = Rates::default();
            for id in self.duplicates {
                rates.charges.insert(id, None);
            }
            if self.by_key.is_empty() {
                return rates;
            }
            // Bound total latency even when the project spans many accounts.
            let reads = async {
                let Some(unit) = fetch_unit(&client, origin).await else {
                    return;
                };
                rates.unit = Some(unit);
                let mut pending = self.by_key.into_iter();
                let mut requests = JoinSet::new();
                loop {
                    while requests.len() < 3 {
                        let Some((key, ids)) = pending.next() else {
                            break;
                        };
                        let client = client.clone();
                        let url = format!("{origin}/api/log/token");
                        requests.spawn(async move {
                            match_rows(&get(&client, &url, Some(&key)).await?, ids)
                        });
                    }
                    match requests.join_next().await {
                        None => break,
                        Some(Ok(Some(confirmed))) => rates.charges.extend(confirmed),
                        _ => (),
                    }
                }
            };
            let _ = tokio::time::timeout(Duration::from_secs(14), reads).await;
            rates
        };
        let (catalog, mut rates) =
            tokio::join!(fetch_catalog(&client, origin, self.catalog), billing);
        rates.catalog = catalog;
        rates
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    #[test]
    fn only_the_official_https_base_is_eligible_for_credentialed_lookups() {
        assert!(official("https://kei-code.com/v1/"));
        assert!(official("https://kei-code.com"));
        for url in [
            "http://kei-code.com/v1",
            "https://other.invalid/v1",
            "https://kei-code.com.example.com/v1",
            "https://kei-code.com@other.invalid/v1",
            "https://name@kei-code.com/v1",
            "https://kei-code.com/v1?proxy=1",
            "https://kei-code.com:444/v1",
            "https://kei-code.com/v1/relay",
        ] {
            assert!(!official(url), "{url}");
        }
    }

    #[test]
    fn billing_ignores_ambiguous_refunded_and_unconfirmed_records_in_both_orders() {
        let mut rows = vec![
            json!({"type":2,"request_id":"a","quota":120}),
            json!({"type":6,"request_id":"a","quota":-120}),
            json!({"type":2,"request_id":"b","quota":120}),
            json!({"type":2,"request_id":"b","quota":110}),
            json!({"type":2,"request_id":"c","quota":110,"other":"{\"usage_unconfirmed\":true}"}),
            json!({"type":2,"request_id":"d","quota":-1}),
            json!({"type":5,"request_id":"e","quota":10}),
            json!({"type":2,"request_id":"f","quota":0,"other":"null"}),
            json!({"type":2,"upstream_request_id":"g","quota":120}),
            json!({"type":2,"request_id":"outside","quota":120}),
        ];
        for _ in 0..2 {
            rows.reverse();
            let data = json!({"success":true,"data":rows}).to_string();
            let ids = ["a", "b", "c", "d", "e", "f", "g"].map(str::to_owned);
            let charges = match_rows(data.as_bytes(), ids.iter().cloned().collect()).unwrap();
            assert_eq!(charges.len(), ids.len());
            let rates = Rates {
                catalog: None,
                charges,
                unit: Some(1000.),
            };
            assert_eq!(rates.reconcile(&ids, 7), ("partial", 1, None));
            assert_eq!(rates.reconcile(&ids[0..5], 5), ("unmatched", 0, None));
            assert_eq!(rates.reconcile(&ids[5..6], 1), ("matched", 1, Some(0.)));
            assert_eq!(rates.reconcile(&ids[5..6], 2), ("partial", 1, None));
            assert_eq!(
                rates.reconcile(&["outside".into()], 1),
                ("unavailable", 0, None)
            );
        }
    }

    pub(super) async fn mock() -> (
        String,
        tokio::task::JoinHandle<()>,
        tokio::sync::mpsc::UnboundedReceiver<(String, Option<String>)>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut bytes = Vec::new();
                while !bytes.ends_with(b"\r\n\r\n") {
                    if socket.read_buf(&mut bytes).await.unwrap() == 0 {
                        break;
                    }
                }
                let req = String::from_utf8(bytes).unwrap();
                let path = req.split_whitespace().nth(1).unwrap().to_owned();
                let auth = req
                    .lines()
                    .filter_map(|s| s.split_once(':'))
                    .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
                    .map(|(_, value)| value.trim().to_owned());
                tx.send((path.clone(), auth.clone())).unwrap();
                let mut status = "200 OK";
                let body = match path.as_str() {
                    "/api/status" => json!({"success":true,"data":{"quota_per_unit":1000}}),
                    "/api/pricing" => json!({"success":true,"data":[{
                        "model_name":"sample","quota_type":1,"model_price":0.01,"enable_groups":["standard"]
                    }],"group_ratio":{"standard":1}}),
                    "/api/log/token" if auth.as_deref() == Some("Bearer fixture-key") => json!({"success":true,"data":[
                        {"request_id":"req-a","type":2,"quota":125,"content":"irrelevant"},
                        {"request_id":"req-b","type":2,"quota":250},
                        {"request_id":"ambiguous","type":2,"quota":1000},
                        {"request_id":"other-key","type":2,"quota":1000}
                    ]}),
                    "/api/log/token" => {
                        status = "302 Found\r\nLocation: /wrong-place";
                        json!({"success":true,"data":[{"request_id":"other-key","type":2,"quota":1000}]})
                    }
                    _ => json!({"success":false}),
                }.to_string();
                let _ = socket.write_all(format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).as_bytes()).await;
            }
        });
        (origin, server, rx)
    }

    #[tokio::test]
    async fn public_estimates_are_anonymous_and_billing_is_grouped_by_key() {
        let (origin, server, mut requests) = mock().await;
        let mut lookup = Lookup {
            catalog: true,
            ..Default::default()
        };
        assert!(lookup.fetch_at(&origin).await.catalog.is_some());
        assert_eq!(requests.try_recv().unwrap(), ("/api/pricing".into(), None));
        assert!(requests.try_recv().is_err());

        lookup = Lookup {
            catalog: true,
            ..Default::default()
        };
        let key = || Some("fixture-key".to_string());
        lookup.add(&["req-a".into(), "ambiguous".into()], key());
        lookup.add(&["req-b".into(), "ambiguous".into()], key());
        lookup.add(&["other-key".into()], Some("second-key".into()));
        let rates = lookup.fetch_at(&origin).await;
        server.abort();
        let mut observed = vec![];
        while let Ok(pair) = requests.try_recv() {
            observed.push(pair);
        }
        observed.sort();
        assert_eq!(
            observed,
            vec![
                ("/api/log/token".into(), Some("Bearer fixture-key".into())),
                ("/api/log/token".into(), Some("Bearer second-key".into())),
                ("/api/pricing".into(), None),
                ("/api/status".into(), None),
            ]
        );
        assert_eq!(
            rates.reconcile(&["ambiguous".into()], 1),
            ("unmatched", 0, None)
        );
        assert_eq!(
            rates.reconcile(&["other-key".into()], 1),
            ("unavailable", 0, None)
        );
        assert_eq!(
            rates.reconcile(&["req-a".into(), "req-b".into()], 2),
            ("matched", 2, Some(0.375))
        );
        let role = |id: &str| super::super::Role {
            id: id.into(),
            name: id.into(),
            session_turn: (format!("session-{id}"), id.into()),
            profile: "sample".into(),
            model: Some("sample".into()),
            backups: vec![],
            official: Some(true),
        };
        let usage = super::super::usage::Usage {
            calls: 1,
            attempts: 2,
            previous_model: Some("old".into()),
            request_ids: vec!["req-a".into(), "req-b".into()],
            ..Default::default()
        };
        let one = super::super::lane(role("first"), usage, &rates, true);
        let missing = super::super::lane(role("second"), Default::default(), &rates, true);
        assert!(one.model_changed);
        let totals = super::super::Totals::from_lanes([&one, &missing].into_iter());
        assert_eq!(
            (totals.priced_roles, totals.billed_roles, totals.roles),
            (1, 1, 2)
        );
        assert_eq!(
            (totals.low_usd, totals.high_usd, totals.billed_usd),
            (Some(0.01), Some(0.02), Some(0.375))
        );
        let wire = json!([one, missing, totals]).to_string();
        for private in ["fixture-key", "req-a", "req-b", "irrelevant", "other-key"] {
            assert!(!wire.contains(private));
        }
    }
}
