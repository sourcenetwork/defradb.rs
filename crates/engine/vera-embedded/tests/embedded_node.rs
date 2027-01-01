//! The transports against a Vera node hosted in the test process.
//!
//! The node serves no RPC socket: everything the provider reads or submits
//! goes through its in-process method table. The tests run on nuclei, which
//! is not the runtime the node runs on.

// The layout of the node's start future is deeper than the default limit.
#![recursion_limit = "256"]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use serde_json::json;
use vera::vera_rs::{
    AcpTransport, ClientError, NativeWorker, RpcTransport, TransportError, VeraRsProvider,
};
use vera::{AcpTuning, VeraProvider};
use vera_embedded::{EmbeddedError, EmbeddedTransport};
use vera_node::{EmbeddedConfig, EmbeddedNode, SoloGenesis};

const DEPLOYMENT: u64 = 9402;
const ACCOUNT_KEY: &str = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const POLICY: &str = "\
name: embedded
resources:
  - name: document
    permissions:
      - name: read
        expr: reader
    relations:
      - name: reader
        types:
          - actor
";

/// A single-validator node in `directory`, with its consensus listener on a
/// reserved loopback port and no RPC listener.
async fn start(directory: &Path) -> EmbeddedNode {
    let genesis = SoloGenesis {
        blocks_per_epoch: vera_node::SOLO_BLOCKS_PER_EPOCH,
        sealed_bulletin: false,
        policies: Vec::new(),
        devices: Vec::new(),
        chain_id: DEPLOYMENT,
        operators: serde_json::from_value(json!({ "threshold": 1, "keys": [ACCOUNT_KEY] }))
            .expect("operator policy"),
        timestamp: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    };
    let config = EmbeddedConfig::new(directory, genesis, edge::testing::reserved_loopback());
    assert!(config.rpc_listen.is_none());
    EmbeddedNode::start(config).await.expect("embedded node")
}

#[nuclei::test]
async fn a_provider_creates_and_reads_back_a_policy_through_the_embedded_node() {
    let directory = tempfile::tempdir().unwrap();
    let node = start(&directory.path().join("vera")).await;
    let tuning = AcpTuning::default();
    let edge = edge::testing::edge();
    let transport = Arc::new(EmbeddedTransport::new(
        node.rpc().clone(),
        tuning.request_timeout,
        &edge,
    ));

    let keyring = keyring::FileKeyring::open(directory.path().join("keys"), b"test-password")
        .expect("keyring");
    let worker =
        NativeWorker::open(&directory.path().join("worker"), &keyring, DEPLOYMENT).expect("worker");
    let chain = transport.clone();
    let provider = VeraRsProvider::with_transition(
        transport.clone(),
        transport,
        vera_embedded::home_trust(&node.record().expect("record"), node.genesis_id().0)
            .expect("home trust"),
        std::sync::Arc::new(
            vera::vera_rs::Secp256k1Signer::from_slice(&[42; 32]).expect("actor key"),
        ),
        worker,
        &tuning,
        None,
        &edge,
    )
    .await
    .expect("provider");
    assert!(
        provider
            .acp_light_client_status()
            .expect("status")
            .connected
    );
    // The genesis identity the hosted node gave is the one it names
    // as its first block's parent.
    let first = RpcTransport::call(&*chain, "vera_getLightBlock", json!(["0x1"]), 4 << 20)
        .await
        .expect("first block");
    let parent = first["parent_hash"].as_str().expect("parent hash");
    let genesis: [u8; 32] = hex::decode(parent.trim_start_matches("0x"))
        .expect("hexadecimal")
        .try_into()
        .expect("32 bytes");
    assert_eq!(
        provider.delegation_audience().expect("audience").genesis_id,
        Some(genesis)
    );

    let policy = provider.create_policy(POLICY, None).await.expect("policy");
    let read = provider
        .query_policy(&policy)
        .await
        .expect("policy proof")
        .expect("policy exists");
    assert_eq!(read.id, policy);
    assert_eq!(read.raw_policy.as_deref(), Some(POLICY));

    let owner = provider.self_did().expect("actor DID");
    let delegation = provider
        .create_bearer_token(&owner)
        .await
        .expect("delegation");
    provider
        .register_object(&delegation, &policy, "document", "first", &[])
        .await
        .expect("registration");
    assert_eq!(
        provider
            .query_object_owner(&policy, "document", "first")
            .await
            .expect("owner proof"),
        (true, owner.clone())
    );
    assert!(provider
        .verify_access(&policy, "document", "first", "read", &owner)
        .await
        .expect("permission proof"));
    let stranger = "did:key:z6MkiTBz1ymuepAQ4HEHYSF1H8quG5GLVVQR3djdX3mDooWp";
    assert!(!provider
        .verify_access(&policy, "document", "first", "read", stranger)
        .await
        .expect("permission proof"));

    drop(provider);
    node.stop().await.expect("stop");
}

/// How long a lone validator waits for a request before it proposes anyway.
const HEARTBEAT: Duration = Duration::from_secs(10);

/// A fresh deployment finalizes its first block as it starts, before any
/// light client subscribes, and proposes the next only on a request or at its
/// heartbeat. The provider takes that first block from the stream as it takes
/// any header, verified, and does not wait for the next one.
#[nuclei::test]
async fn a_fresh_deployments_provider_starts_on_its_first_block() {
    let directory = tempfile::tempdir().unwrap();
    let node = start(&directory.path().join("vera")).await;
    let tuning = AcpTuning::default();
    let edge = edge::testing::edge();
    let transport = Arc::new(EmbeddedTransport::new(
        node.rpc().clone(),
        tuning.request_timeout,
        &edge,
    ));
    // Settled past the start: the first block is finalized, and nothing
    // asks the node for another.
    nuclei::time::sleep(Duration::from_millis(500)).await;
    let keyring = keyring::FileKeyring::open(directory.path().join("keys"), b"test-password")
        .expect("keyring");
    let worker =
        NativeWorker::open(&directory.path().join("worker"), &keyring, DEPLOYMENT).expect("worker");

    let started = std::time::Instant::now();
    let provider = VeraRsProvider::with_transition(
        transport.clone(),
        transport,
        vera_embedded::home_trust(&node.record().expect("record"), node.genesis_id().0)
            .expect("home trust"),
        std::sync::Arc::new(
            vera::vera_rs::Secp256k1Signer::from_slice(&[42; 32]).expect("actor key"),
        ),
        worker,
        &tuning,
        None,
        &edge,
    )
    .await
    .expect("provider");
    let took = started.elapsed();
    assert!(
        took < HEARTBEAT / 2,
        "the provider waited {took:?}, as for the heartbeat's block"
    );
    assert!(provider.acp_light_client_status().expect("status").height >= 1);

    drop(provider);
    node.stop().await.expect("stop");
}

#[nuclei::test]
async fn answers_limits_and_failures_arrive_as_they_do_over_the_network() {
    let directory = tempfile::tempdir().unwrap();
    let node = start(directory.path()).await;
    let edge = edge::testing::edge();
    let transport = EmbeddedTransport::new(node.rpc().clone(), Duration::from_secs(5), &edge);

    let status = RpcTransport::call(&transport, "vera_nodeStatus", json!([]), 4096)
        .await
        .expect("node status");
    assert!(status.is_object());
    assert_eq!(
        AcpTransport::call(&transport, "vera_nodeStatus", json!([]), 4096)
            .await
            .expect("node status")
            .as_object()
            .map(|status| status.keys().collect::<Vec<_>>()),
        status
            .as_object()
            .map(|status| status.keys().collect::<Vec<_>>())
    );

    // The same answer under a limit it exceeds.
    assert!(matches!(
        RpcTransport::call(&transport, "vera_nodeStatus", json!([]), 8).await,
        Err(vera::ProviderError::Client(ClientError::InvalidResponse(
            "response exceeds byte limit"
        )))
    ));
    assert!(matches!(
        AcpTransport::call(&transport, "vera_nodeStatus", json!([]), 8).await,
        Err(TransportError::ResponseTooLarge {
            method: "vera_nodeStatus"
        })
    ));

    // The node's own refusals keep the codes a network client gets.
    assert!(matches!(
        RpcTransport::call(&transport, "vera_noSuchMethod", json!([]), 4096).await,
        Err(vera::ProviderError::Client(ClientError::Rpc {
            code: -32601,
            ..
        }))
    ));
    assert!(matches!(
        AcpTransport::call(&transport, "vera_getLightBlock", json!(["no height"]), 4096).await,
        Err(TransportError::Rpc {
            method: "vera_getLightBlock",
            code: -32602,
            ..
        })
    ));

    let mut headers = transport.subscribe_headers().await.expect("subscription");
    let first = headers.next().await.expect("header").expect("header");
    let second = headers.next().await.expect("header").expect("header");
    assert!(first.height >= 1);
    assert!(second.height > first.height);

    node.stop().await.expect("stop");

    let stopped = RpcTransport::call(&transport, "vera_nodeStatus", json!([]), 4096)
        .await
        .expect_err("stopped node");
    assert!(matches!(
        &stopped,
        vera::ProviderError::Client(ClientError::Transport {
            retryable: false,
            ..
        })
    ));
    assert_eq!(
        stopped.to_string(),
        "transport: vera_nodeStatus: the embedded Vera node has stopped"
    );
    for stopped in [
        AcpTransport::call(&transport, "vera_nodeStatus", json!([]), 4096)
            .await
            .expect_err("stopped node"),
        transport
            .subscribe_headers()
            .await
            .err()
            .expect("stopped node"),
    ] {
        let TransportError::Other(source) = &stopped else {
            panic!("expected a channel failure, got {stopped:?}");
        };
        assert!(matches!(
            source.downcast_ref::<EmbeddedError>(),
            Some(EmbeddedError::Stopped { .. })
        ));
    }
    // A block can finalize while the node settles its stop, so the stream may
    // still hold a header before it ends.
    while let Some(header) = headers.next().await {
        header.expect("header");
    }
}

#[nuclei::test]
async fn a_call_the_node_answers_too_late_ends_at_the_deadline_and_may_be_asked_again() {
    let directory = tempfile::tempdir().unwrap();
    let node = start(directory.path()).await;
    let edge = edge::testing::edge();
    // A proof at a height the chain has not reached: the node waits two
    // seconds for it and then answers that it is busy. The height leads the
    // head by less than the node's waiting lead (256 revisions): a larger one
    // is refused at once as soon as a block is indexed, which would race the
    // deadline below.
    let proof = || json!(["acp", "0x00", 200u64]);

    let deadline = Duration::from_millis(100);
    let hurried = EmbeddedTransport::new(node.rpc().clone(), deadline, &edge);
    let started = std::time::Instant::now();
    let elapsed = RpcTransport::call(&hurried, "vera_getCurrentRecordProof", proof(), 4096)
        .await
        .expect_err("no answer within the deadline");
    assert!(started.elapsed() >= deadline);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(matches!(
        &elapsed,
        vera::ProviderError::Client(ClientError::Transport {
            retryable: true,
            ..
        })
    ));
    let vera::ProviderError::Client(cause) = &elapsed else {
        panic!("expected the transport's client error");
    };
    assert!(cause.retryable());
    assert_eq!(
        elapsed.to_string(),
        "transport: vera_getCurrentRecordProof: no answer from the embedded Vera node within 100ms"
    );

    // The same call under a deadline the node meets keeps the node's answer.
    let patient = EmbeddedTransport::new(node.rpc().clone(), Duration::from_secs(5), &edge);
    let busy = RpcTransport::call(&patient, "vera_getCurrentRecordProof", proof(), 4096)
        .await
        .expect_err("the height is not reached");
    let vera::ProviderError::Client(cause) = busy else {
        panic!("expected the node's client error");
    };
    assert!(matches!(cause, ClientError::Rpc { code: -32002, .. }));
    assert!(cause.retryable());

    node.stop().await.expect("stop");
}
