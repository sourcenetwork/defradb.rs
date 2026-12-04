use std::sync::Arc;
use std::time::Duration;

use acp::{DocumentACP as _, DocumentPermission, Identity};
use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;
use vera::vera_rs::{NativeWorker, VeraRsProvider};
use vera::{AcpTuning, VeraDocumentACP, VeraProvider};
use vera_embedded::{Deployment, HostConfig, HostDevice, HostedNode};

const DEPLOYMENT: u64 = 9408;
const ACCOUNT_KEY: &str = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const POLICY: &str = "\
name: stopped
resources:
  - name: users
    permissions:
      - name: read
        expr: writer + reader
      - name: update
        expr: writer
      - name: delete
        expr: writer
    relations:
      - name: writer
        types:
          - actor
      - name: reader
        types:
          - actor
";

#[derive(Clone, Debug, Serialize)]
struct StopVera;

impl Action for StopVera {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(check_expiry());
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_trust_period")]
fn cached_permissions_expire_when_vera_stops() {
    testo::action::execute::<State, StopVera, StopVera>(
        State::default(),
        &[ActionInstance::Sync(StopVera)],
    );
}

async fn check_expiry() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let node = HostedNode::start(
        HostConfig {
            data_dir: directory.path().join("vera"),
            deployment: Deployment {
                chain_id: DEPLOYMENT,
                threshold: 1,
                operator_keys: vec![ACCOUNT_KEY.to_owned()],
                created: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_secs(),
                policies: Vec::new(),
            },
            device: HostDevice::Alone,
            listen: "127.0.0.1:0".parse().unwrap(),
            dialable: None,
            start_deadline: Duration::from_secs(60),
            stop_deadline: Duration::from_secs(30),
        },
        &edge,
    )
    .await
    .expect("hosted node");
    let tuning = AcpTuning {
        trust_period: Duration::from_secs(15),
        ..AcpTuning::default()
    };
    let transport = Arc::new(node.transport(tuning.request_timeout));
    let keyring = keyring::FileKeyring::open(directory.path().join("keys"), b"test-password")
        .expect("keyring");
    let worker =
        NativeWorker::open(&directory.path().join("worker"), &keyring, DEPLOYMENT).expect("worker");
    let provider = Arc::new(
        VeraRsProvider::with_transport(
            transport.clone(),
            transport,
            node.consensus_key(),
            vera::vera_rs::GenesisSource::Hosted,
            &[42; 32],
            worker,
            &tuning,
            None,
            &edge,
        )
        .await
        .expect("provider"),
    );
    let owner = provider.self_did().expect("actor DID");
    let policy = provider.create_policy(POLICY, None).await.expect("policy");
    let delegation = provider
        .create_bearer_token(&owner)
        .await
        .expect("delegation");
    for document in ["asked", "never-asked"] {
        provider
            .register_object(&delegation, &policy, "users", document, &[])
            .await
            .expect("registration");
    }

    let document_acp =
        VeraDocumentACP::new(provider.clone()).on_network(&edge, tuning.request_timeout);
    let identity = Identity::authenticated(identity::Did::new(&owner).unwrap());
    let reads = |document: &'static str| {
        document_acp.check_doc_access(
            &identity,
            DocumentPermission::Read,
            &policy,
            "users",
            document,
        )
    };
    assert!(reads("asked").await.expect("decision while the node runs"));

    node.stop().await.expect("stop");
    let stopped = std::time::Instant::now();

    assert!(
        provider.decision_state().is_some(),
        "the last revision is fresh"
    );
    assert!(reads("asked")
        .await
        .expect("cached decision after shutdown"));
    assert!(reads("never-asked").await.is_err());

    edge.sleep(tuning.trust_period.saturating_sub(stopped.elapsed()))
        .await;
    assert!(
        provider.decision_state().is_none(),
        "the last revision expired"
    );
    let late = reads("asked").await;
    assert!(
        matches!(&late, Err(error) if {
            let error = error.to_string();
            error.contains("verified revision is stale") || error.contains("no answer within")
        }),
        "a decision repeated past the freshness limit: {late:?}"
    );
}
