//! The device of [`super::backup_owed`], with its provider reaching the
//! laptop's Vera node over JSON-RPC, as a DefraDB node configured with the
//! node's URL does, instead of through the host's in-process transport.
//!
//! The laptop's node serves its RPC listener at one address across every
//! start and switch. Once it follows the phone it answers a submission with
//! vera.rs's backup refusal (`-32002`, data `{"retryable": true, "role":
//! "backup"}`); the provider tells it as the embedded transport tells the
//! same refusal, so the registration the term voided stays owed, reads of
//! another policy are verified, and the registration is sent once when the
//! same node is active again.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use events::Bus as _;
use vera::vera_rs::{NativeWorker, VeraRsProvider};
use vera::{AcpTuning, VeraProvider};
use vera_node::{Device, DeviceKey, EmbeddedNode, SoloGenesis, SoloPacing, Switching};

use super::backup_owed::{certify, eventually, height, takeover_from, PATIENCE};
use super::{now, ACCOUNT_KEY, DEPLOYMENT, POLICY};

/// The provider a DefraDB node builds from the laptop node's URL, with the
/// worker in `directory`.
async fn provider(
    url: &str,
    node: &EmbeddedNode,
    directory: &Path,
    bus: Arc<dyn events::Bus>,
    edge: &edge::Edge,
) -> VeraRsProvider {
    let keyring = keyring::FileKeyring::open(directory.join("keys"), b"test-password").unwrap();
    let worker = NativeWorker::open(&directory.join("worker"), &keyring, DEPLOYMENT).unwrap();
    // Match HostedNode::home_trust: the local node verified the terms
    // that authorize each committee signer before this client connected.
    let trust = vera_embedded::home_trust(&node.record().unwrap(), node.genesis_id().0)
        .unwrap()
        .with_home_terms(node.accepted_home_terms().unwrap());
    VeraRsProvider::new_with_trust(
        url.to_owned(),
        trust,
        Arc::new(vera::vera_rs::Secp256k1Signer::from_slice(&[42; 32]).unwrap()),
        worker,
        &AcpTuning::default(),
        Some(bus),
        edge,
    )
    .await
    .expect("provider")
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
async fn a_provider_over_rpc_keeps_what_the_switch_voided_owed_while_its_node_is_a_backup() {
    let edge = edge::testing::edge();
    let laptop_dir = tempfile::tempdir().unwrap();
    let phone_dir = tempfile::tempdir().unwrap();
    let keys = [
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    ];
    let [laptop_addr, phone_addr, rpc_addr] = [
        edge::testing::reserved_loopback(),
        edge::testing::reserved_loopback(),
        edge::testing::reserved_loopback(),
    ];
    let identity = SoloGenesis {
        blocks_per_epoch: super::support::BLOCKS_PER_EPOCH,
        sealed_bulletin: false,
        chain_id: DEPLOYMENT,
        operators: serde_json::from_value(serde_json::json!({
            "threshold": 1,
            "keys": [ACCOUNT_KEY],
        }))
        .unwrap(),
        timestamp: now(),
        policies: Vec::new(),
        devices: keys.iter().map(DeviceKey::public_key).collect(),
    };
    let record = super::support::home(&identity, &[laptop_dir.path(), phone_dir.path()]);
    let paired = |directory: &Path, listen, this: usize, other_addr| {
        let mut config = super::support::validating(directory, &record, listen);
        config.switching = Some(Switching::new(
            keys[this].clone(),
            vec![Device {
                key: keys[1 - this].public_key(),
                address: other_addr,
            }],
        ));
        // Supply finalized headers to the WebSocket client, at a rate it
        // can verify while the laptop catches up after a role change.
        config.pacing = Some(SoloPacing {
            idle: Duration::from_millis(250),
            batch: SoloPacing::BATCH,
            settled: SoloPacing::SETTLED,
        });
        config.worker_threads = Some(1);
        config.verification_threads = 2;
        config
    };
    // The laptop asks the other device where it stands before it builds on
    // a block older than a second, as a device waking after a while does.
    let mut laptop_active = paired(laptop_dir.path(), laptop_addr, 0, phone_addr);
    let freshness = Duration::from_secs(1);
    if let Some(switching) = laptop_active.switching.as_mut() {
        switching.freshness = freshness;
    }
    laptop_active.rpc_listen = Some(rpc_addr);
    let phone_backup = paired(phone_dir.path(), phone_addr, 1, laptop_addr)
        .following(&keys[0].public_key())
        .unwrap();

    let laptop = EmbeddedNode::start(laptop_active.clone()).await.unwrap();
    assert_eq!(laptop.rpc_addr(), Some(rpc_addr));
    let url = format!("http://{rpc_addr}");
    let phone = EmbeddedNode::start(phone_backup.clone()).await.unwrap();
    let bus = Arc::new(events::ChannelBus::default());
    let worker_dir = laptop_dir.path().join("defra");
    let acp = provider(&url, &laptop, &worker_dir, bus.clone(), &edge).await;
    let owner = acp.self_did().unwrap();
    let delegation = acp.create_bearer_token(&owner).await.unwrap();
    let kept_policy = acp.create_policy(POLICY, None).await.unwrap();
    let policy = acp.create_policy(POLICY, None).await.unwrap();
    acp.register_object(&delegation, &kept_policy, "document", "kept", &[])
        .await
        .unwrap();
    let reached = height(&laptop).await;
    eventually("the phone holds everything so far", || async {
        height(&phone).await >= reached
    })
    .await;

    // The phone is away while the laptop registers a document; then the
    // laptop stops without handing over.
    phone.stop().await.unwrap();
    acp.register_object(&delegation, &policy, "document", "voided", &[])
        .await
        .unwrap();
    drop(acp);
    laptop.stop().await.unwrap();
    let stopped = now();

    // The phone takes the deployment over from its own newest block: the
    // registration is void.
    let mut phone = EmbeddedNode::start(phone_backup.clone()).await.unwrap();
    let change = takeover_from(&phone).await;
    phone.take_over(certify(change)).await.unwrap();

    // The laptop wakes, learns of the term from the phone and follows it:
    // its node, at the same URL, is now a backup.
    eventually(
        "the laptop's newest block is older than its freshness",
        || async { now() > stopped + freshness.as_secs() },
    )
    .await;
    let mut laptop = EmbeddedNode::start(laptop_active.clone()).await.unwrap();
    let certificate = nuclei::time::timeout(PATIENCE, laptop.demoted())
        .await
        .expect("the laptop learns of the term");
    assert_eq!(certificate.change().term, 1);
    let discarded = laptop.follow(certificate).await.expect("follow");
    assert!(!discarded.is_empty(), "the registration was voided");
    assert_eq!(laptop.rpc_addr(), Some(rpc_addr));
    // Reconnect only after the new holder has certified a successor committee.
    // A genesis-only schedule cannot authenticate its term-one signature.
    let epoch_length = super::support::BLOCKS_PER_EPOCH;
    let epoch = height(&phone).await / epoch_length;
    eventually("the backup follows into the next epoch", || async {
        height(&laptop).await / epoch_length > epoch
    })
    .await;
    verify_handoff_authority(&laptop, epoch + 1, &edge).await;
    let mut reports = bus.subscribe(&[events::EventName::AcpTakeoverReconciled]);
    let acp = provider(&url, &laptop, &worker_dir, bus.clone(), &edge).await;
    eventually("the backup verifies a document the switch kept", || async {
        acp.query_object_owner(&kept_policy, "document", "kept")
            .await
            .is_ok_and(|found| found == (true, owner.clone()))
    })
    .await;
    eventually("the voided registration is owed", || async {
        acp.acp_light_client_status()
            .is_ok_and(|status| status.owed_replays == 1)
    })
    .await;
    match acp.query_object_owner(&policy, "document", "voided").await {
        Err(vera::ProviderError::Unavailable(reason)) => {
            assert!(reason.contains("backup"), "{reason}");
        }
        other => panic!("a read of the voided document waits: {other:?}"),
    }
    assert!(
        reports.try_recv().is_err(),
        "nothing is reported before the term is checked"
    );

    // The phone stops; the laptop's node takes the deployment over again,
    // at the same URL, and the registration is sent once.
    phone.stop().await.unwrap();
    let change = takeover_from(&laptop).await;
    assert_eq!(change.term, 2);
    laptop
        .take_over(certify(change))
        .await
        .expect("the laptop takes over");
    eventually("the owed registration is sent", || async {
        acp.query_object_owner(&policy, "document", "voided")
            .await
            .is_ok_and(|found| found == (true, owner.clone()))
    })
    .await;
    assert_eq!(acp.acp_light_client_status().unwrap().owed_replays, 0);
    let report = nuclei::time::timeout(PATIENCE, reports.recv())
        .await
        .expect("a takeover report")
        .expect("the subscription")
        .as_acp_takeover_reconciled()
        .expect("a takeover report")
        .clone();
    let applied: Vec<(&str, &str)> = report
        .applied_again
        .iter()
        .map(|item| (item.kind.as_str(), item.object.as_str()))
        .collect();
    assert_eq!(applied, [("registration", "voided")], "sent once");
    assert!(report.owed_again.is_empty() && report.unrestorable.is_empty());
    laptop.stop().await.unwrap();
}

struct WithoutTermHistory(vera_embedded::EmbeddedTransport);

impl vera::vera_rs::AcpTransport for WithoutTermHistory {
    fn call(
        &self,
        method: &'static str,
        params: serde_json::Value,
        max_bytes: usize,
    ) -> futures::future::BoxFuture<'_, Result<serde_json::Value, vera::vera_rs::TransportError>>
    {
        if method == "vera_getTermHistory" {
            return Box::pin(async { Ok(serde_json::Value::Null) });
        }
        self.0.call(method, params, max_bytes)
    }

    fn subscribe_headers(
        &self,
    ) -> futures::future::BoxFuture<
        '_,
        Result<vera::vera_rs::HeaderStream, vera::vera_rs::TransportError>,
    > {
        self.0.subscribe_headers()
    }
}

/// A client needs either the verified history or a previously verified handoff.
async fn verify_handoff_authority(node: &EmbeddedNode, epoch: u64, edge: &edge::Edge) {
    use vera_domain::FinalityTrust as _;
    let genesis = vera_embedded::home_trust(&node.record().unwrap(), node.genesis_id().0).unwrap();
    let transport = vera_embedded::EmbeddedTransport::new(node.rpc().clone(), PATIENCE, edge);
    let recovered = acp_light_client::FollowedSchedule::new(genesis.clone(), Arc::new(transport));
    assert!(recovered.refresh_through(epoch).await.unwrap());
    assert_eq!(
        recovered.home_terms().unwrap().newest(),
        node.accepted_home_terms().unwrap().newest()
    );
    let transport = vera_embedded::EmbeddedTransport::new(node.rpc().clone(), PATIENCE, edge);
    let schedule =
        acp_light_client::FollowedSchedule::new(genesis, Arc::new(WithoutTermHistory(transport)));
    let refusal = schedule.refresh_through(epoch).await.unwrap_err();
    assert!(
        matches!(
            refusal,
            acp_light_client::FollowError::Unverified {
                source: vera_permission::mldsa65::EvidenceError::Finalization(
                    vera_domain::LightBlockError::TermNotCertified {
                        term: 1,
                        certified: 0,
                    }
                ),
                ..
            }
        ),
        "{refusal:?}"
    );
    assert!(schedule.latest_epoch() < epoch);
    for change in node.accepted_home_terms().unwrap().changes() {
        schedule.hold_term(*change);
    }
    assert!(schedule.refresh_through(epoch).await.unwrap());
    assert_eq!(schedule.latest_epoch(), epoch);
}
