use super::*;
use crate::{AttemptGate, AttemptPermit, AttemptReceipt};
use std::sync::Arc;

#[derive(Default)]
struct Log {
    requests: Vec<(String, bool)>,
    active: Vec<crate::RouteIdentity>,
    receipts: Vec<AttemptReceipt>,
    rejected_protocols: Vec<u32>,
    released: usize,
}

#[derive(Clone, Default)]
struct Gate {
    log: Arc<Mutex<Log>>,
    reject_at: Option<usize>,
}

impl AttemptGate for Gate {
    fn acquire(&self, model: &str, kei_gateway: bool) -> Result<Box<dyn AttemptPermit>, String> {
        let mut log = self.log.lock();
        log.requests.push((model.to_string(), kei_gateway));
        if self.reject_at == Some(log.requests.len()) {
            return Err("budget exhausted".into());
        }
        Ok(Box::new(self.clone()))
    }
}

impl AttemptPermit for Gate {
    fn dispatched(&mut self, route: &crate::RouteIdentity) {
        self.log.lock().active.push(*route);
    }
    fn protocol_rejected(&mut self, receipt: &AttemptReceipt) {
        self.log.lock().rejected_protocols.push(receipt.attempt);
        self.finish(receipt);
    }
    fn finish(&mut self, receipt: &AttemptReceipt) {
        self.log.lock().receipts.push(receipt.clone());
    }

    fn not_dispatched(&mut self) {
        self.log.lock().released += 1;
    }
}

#[tokio::test]
async fn protocol_retries_and_fallbacks_acquire_separately_but_cooling_routes_do_not() {
    let home = tempfile::tempdir().unwrap();
    let gate = Arc::new(Gate::default());
    let (client, listener) = fixture(None).await;
    let client = client.with_attempt_gate(Some(gate.clone()));
    client.replace_config(client.config().with_kei_health_home(home.path()));
    let server = tokio::spawn(async move {
        for (path, code) in [
            ("responses", 404),
            (CHAT, 503),
            ("responses", 404),
            (CHAT, 200),
        ] {
            let (socket, _, _) = receive_json_with_auth(&listener, path).await;
            reply(
                socket,
                code,
                "receipt",
                if code == 200 { SUCCESS } else { "{}" },
            )
            .await;
        }
        let (socket, body, _) = receive_json_with_auth(&listener, "responses").await;
        assert_eq!(body["model"], "opaque-next");
        reply(socket, 403, "fixture-backup", "{}").await;
    });
    let (result, mut rows) = observed_call(&client).await;
    assert!(result.is_ok());
    let (result, second) = observed_call(&client).await;
    assert!(result.is_err());
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].skipped_routes.len(), 1);
    assert!(second[0].usage.request_id.is_none());
    rows.extend(second);
    server.await.unwrap();

    let log = gate.log.lock();
    let config = client.config();
    let primary = crate::RouteIdentity::for_config(&config).unwrap();
    let backup =
        crate::RouteIdentity::for_config(&config.fallbacks[0].resolved_kei().unwrap()).unwrap();
    assert!(primary != backup);
    assert!(log.active == [primary, primary, backup, backup, backup]);
    assert_eq!(
        log.requests,
        [
            "opaque-first",
            "opaque-first",
            "opaque-next",
            "opaque-next",
            "opaque-next"
        ]
        .map(|model| (model.to_owned(), false))
    );
    assert_eq!(log.receipts, rows);
    assert_eq!(log.rejected_protocols, [1, 3]);
    assert_eq!(log.released, 0);
}

#[tokio::test]
async fn rejection_stops_before_sending_and_keeps_the_declined_route_healthy() {
    for reject_at in [1, 2] {
        let home = tempfile::tempdir().unwrap();
        let gate = Arc::new(Gate {
            reject_at: Some(reject_at),
            ..Default::default()
        });
        let (client, listener) = fixture(Some(LlmProtocol::ChatCompletions)).await;
        let client = client.with_attempt_gate(Some(gate.clone()));
        client.replace_config(client.config().with_kei_health_home(home.path()));
        let server = tokio::spawn(async move {
            if reject_at == 2 {
                let (socket, _, _) = receive_json_with_auth(&listener, CHAT).await;
                limited(socket, 120).await;
            }
            let (socket, body, _) = receive_json_with_auth(&listener, CHAT).await;
            assert_eq!(
                body["model"],
                if reject_at == 1 {
                    "opaque-first"
                } else {
                    "opaque-next"
                }
            );
            reply(socket, 200, "retry", SUCCESS).await;
        });
        let (result, rows) = observed_call(&client).await;
        assert!(matches!(result, Err(LlmError::Api(message)) if message == "budget exhausted"));
        assert_eq!(rows.len(), reject_at - 1);
        assert_eq!(gate.log.lock().receipts, rows);
        // A subsequent call without a reporter still settles via the gate.
        let response = client
            .complete_once(&[ChatMessage::user("again")], &[])
            .await
            .unwrap();
        server.await.unwrap();
        let log = gate.log.lock();
        assert_eq!(log.requests.len(), reject_at + 1);
        assert_eq!(log.active.len(), reject_at);
        assert_eq!(log.receipts.len(), reject_at);
        assert_eq!(log.receipts.last().unwrap().usage, response.usage);
        assert_eq!(log.receipts.last().unwrap().status, AttemptStatus::Success);
        assert_eq!(log.released, 0);
    }
}

#[tokio::test]
async fn pre_cancel_skips_acquisition_and_invalid_scheme_releases_without_a_receipt() {
    let gate = Arc::new(Gate::default());
    let (client, _listener) = fixture(None).await;
    let client = client.with_attempt_gate(Some(gate.clone()));
    let (tx, _rx) = mpsc::channel(8);
    let (_signal, cancel) = watch::channel(true);
    let result = client
        .stream_chat_cancellable(&[], &[], tx, Some(cancel))
        .await;
    assert!(matches!(result, Err(LlmError::Api(message)) if message == "cancelled"));
    assert!(gate.log.lock().requests.is_empty());
    client.set_base_url("ftp://127.0.0.1:1/v1");
    let (result, rows) = observed_call(&client).await;
    assert!(result.is_err() && rows.is_empty());
    let log = gate.log.lock();
    assert_eq!(log.requests.len(), 1);
    assert!(log.active.is_empty());
    assert_eq!(log.released, 1);
    assert!(log.receipts.is_empty());
}

#[tokio::test]
async fn cancellation_or_dropping_the_future_settles_the_same_receipt_once() {
    for drop_future in [false, true] {
        let gate = Arc::new(Gate::default());
        let (client, listener) = fixture(Some(LlmProtocol::ChatCompletions)).await;
        let client = client.with_attempt_gate(Some(gate.clone()));
        let (signal, cancel) = watch::channel(false);
        let (tx, _rx) = mpsc::channel(8);
        let rows = Mutex::new(Vec::new());
        {
            let request = client.stream_chat_cancellable_with_receipts(
                &[],
                &[],
                tx,
                Some(cancel),
                None,
                |row| rows.lock().push(row),
            );
            tokio::pin!(request);
            let _socket = tokio::select! {
                (socket, _, _) = receive_json_with_auth(&listener, CHAT) => socket,
                result = &mut request => panic!("completed before cancellation: {result:?}"),
            };
            if !drop_future {
                signal.send(true).unwrap();
                assert!(
                    matches!(request.await, Err(LlmError::Api(message)) if message == "cancelled")
                );
            }
        }
        let log = gate.log.lock();
        assert_eq!(log.requests.len(), 1);
        assert_eq!(log.active.len(), 1);
        assert_eq!(log.receipts, rows.into_inner());
        assert_eq!(log.receipts.len(), 1);
        assert_eq!(log.receipts[0].status, AttemptStatus::Cancelled);
        assert_eq!(log.released, 0);
    }
}
