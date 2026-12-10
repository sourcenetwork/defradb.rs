//! A term checked through a Vera node reached over JSON-RPC that is a backup.
//!
//! A DefraDB node that reaches its deployment over HTTP is told the same
//! refusal a device's own embedded node gives: the node answers
//! `vera_sendNativeTx` with vera.rs's backup refusal, and the check defers
//! what the term voided instead of sending it until the bound ends.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use acp_light_client::{
    AcpLightClient, AcpTransport, FreshnessPolicy, HeaderStream, TransportError,
};
use futures::future::BoxFuture;
use futures::FutureExt as _;
use nuclei::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use nuclei::net::TcpListener;
use serde_json::{json, Value};

use super::fixtures::*;
use super::*;
use crate::vera_rs::client::tests::TRUSTED_KEY;
use crate::vera_rs::client::VeraRsClient;
use crate::vera_rs::receipt_wait::Fallback;

/// The light client of a node that serves no header: no term certificate,
/// so a receipt's revision is admitted as it verifies.
struct NoHeaders;

impl AcpTransport for NoHeaders {
    fn call(
        &self,
        method: &'static str,
        _params: Value,
        _max_bytes: usize,
    ) -> BoxFuture<'_, Result<Value, TransportError>> {
        async move { Err(TransportError::other(format!("{method}: not served"))) }.boxed()
    }

    fn subscribe_headers(&self) -> BoxFuture<'_, Result<HeaderStream, TransportError>> {
        async { Err(TransportError::other("headers are not served")) }.boxed()
    }
}

/// A Vera node over HTTP that is a backup: it knows no receipt and refuses
/// every submission as vera.rs's `TxSubmitError::Backup` does. Counts the
/// submissions it refused.
async fn backup_node() -> (String, Arc<AtomicUsize>, nuclei::Task<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.get_ref().local_addr().unwrap());
    let sent = Arc::new(AtomicUsize::new(0));
    let refused = sent.clone();
    let task = nuclei::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let mut stream = BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                if stream.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; length];
            if stream.read_exact(&mut body).await.is_err() {
                continue;
            }
            let request: Value = serde_json::from_slice(&body).unwrap();
            let answer = match request["method"].as_str() {
                Some("vera_sendNativeTx") => {
                    refused.fetch_add(1, Ordering::Relaxed);
                    json!({"jsonrpc": "2.0", "id": request["id"], "error": {
                        "code": -32002,
                        "message": "this node is a backup of its deployment; submit to the active device",
                        "data": {"retryable": true, "role": "backup"},
                    }})
                }
                _ => json!({"jsonrpc": "2.0", "id": request["id"], "result": null}),
            }
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
            let _ = stream.get_mut().write_all(response.as_bytes()).await;
            let _ = stream.get_mut().flush().await;
        }
    });
    (url, sent, task)
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
async fn a_backup_reached_over_rpc_defers_the_check_and_serves_other_reads() {
    let (url, refused, _node) = backup_node().await;
    let edge = edge::testing::edge();
    let light_client = edge::compat(async {
        AcpLightClient::with_transport(
            Arc::new(NoHeaders),
            TRUSTED_KEY,
            10,
            FreshnessPolicy::default(),
        )
        .expect("light client")
    })
    .await;
    let request = Duration::from_secs(2);
    // Far longer than a backup takes to answer: the check ends at its
    // refusal, not at the bound.
    let bound = Duration::from_secs(30);
    let chain = ProviderChain {
        client: Arc::new(VeraRsClient::new(url, request, &edge).unwrap()),
        light_client: Arc::new(light_client),
        trusted: {
            use commonware_codec::DecodeExt as _;
            vera_domain::ConsensusPublicKey::decode(hex::decode(TRUSTED_KEY).unwrap()).unwrap()
        },
        timeout: bound,
        fallback: Arc::new(Fallback::new(Duration::from_millis(200))),
    };
    let directory = tempfile::tempdir().unwrap();
    let mut journal = Journal::open(directory.path(), 0).unwrap();
    journal
        .record(&confirmed(wire(0, "voided", register()), 6))
        .unwrap();
    let follow = Follow::from_journal(&journal);

    let started = std::time::Instant::now();
    let outcome = reconcile(&mut journal, &chain, 1, &mut |_, _| Ok(()))
        .await
        .expect("the check ends at the backup's refusal");
    assert!(started.elapsed() < bound, "deferred, not timed out");
    let Reconciled::Deferred(deferral) = outcome else {
        panic!("a backup sends nothing again: {outcome:?}");
    };
    assert_eq!(refused.load(Ordering::Relaxed), 1, "asked once");
    assert_eq!(deferral.requests(), 1);
    follow.update(&journal);
    follow.defer(deferral);
    assert_eq!(follow.owed_replays(), 1);
    assert_eq!(
        journal.replaying(),
        Some(journal::Replaying { term: 1, from: 0 }),
        "what waits is marked in the journal"
    );
    assert!(
        matches!(follow.admit(1), Err(ProviderError::Unavailable(ref reason)) if reason.contains("backup")),
        "nothing is sent while the request waits"
    );
    assert_eq!(
        follow
            .admit_read(
                1,
                &ReadScope::Policy {
                    policy: OTHER_POLICY
                }
            )
            .unwrap(),
        1,
        "a read the request cannot change is served at the new term"
    );
    assert!(
        follow
            .admit_read(1, &ReadScope::Policy { policy: POLICY })
            .is_err(),
        "a read of its policy waits"
    );
}
