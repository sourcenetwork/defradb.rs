//! A hosted device that was active, was stopped without a handover, and
//! starts again as a backup of the device that took over.
//!
//! The laptop hosts the deployment's active device and its document ACP
//! provider; the phone is its backup. The phone is away while the provider
//! registers a document on the laptop; then the laptop stops without handing
//! over, and the phone takes the deployment over from its own newest block,
//! which voids the registration. The laptop starts again as the phone's
//! backup, with the same worker. Its own node takes no submission, so the
//! registration the term voided stays owed: the provider is built, it
//! verifies reads of another policy, and a read of the voided document's
//! policy waits. Once the laptop takes the deployment over again, the
//! registration is sent once and the document is its owner's again.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use defra_core::thread_bounds::MaybeBoxFuture;
use events::Bus as _;
use vera::vera_rs::{NativeWorker, RpcTransport, VeraRsProvider};
use vera::{AcpTuning, VeraProvider};
use vera_client::term::{approve_term, TermCertificate, TermChange};
use vera_embedded::{EmbeddedTransport, HostConfig, HostDevice, HostedNode};
use vera_node::{Device, DeviceKey, EmbedError, EmbeddedNode, SoloGenesis, Switching, TermRefusal};

use super::{config, now, ACCOUNT_KEY, DEPLOYMENT, POLICY};

/// How long a catch-up, a switch or a settlement may take.
pub(super) const PATIENCE: Duration = Duration::from_secs(120);

pub(super) fn free_address() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("free port")
}

/// `change` approved by the deployment's only operator, whose secret key is 1.
pub(super) fn certify(change: TermChange) -> TermCertificate {
    let mut secret = [0u8; 32];
    secret[31] = 1;
    let key = vera_client::Secp256k1SigningKey::from_bytes((&secret).into()).unwrap();
    TermCertificate::by_operators(change, vec![approve_term(&change, 0, &key).unwrap()])
}

/// The laptop as its host configures it, in `role`.
fn laptop_config(directory: &Path, listen: SocketAddr, role: HostDevice) -> HostConfig {
    HostConfig {
        device: role,
        listen,
        start_deadline: PATIENCE,
        ..config(&directory.join("vera"))
    }
}

/// The provider a DefraDB node builds over the laptop's transports, with
/// the worker in `directory`.
async fn provider(
    node: &HostedNode,
    directory: &Path,
    bus: Arc<dyn events::Bus>,
    edge: &edge::Edge,
) -> VeraRsProvider {
    let tuning = AcpTuning::default();
    let transport = Arc::new(node.transport(tuning.request_timeout));
    let worker = open_worker(directory);
    VeraRsProvider::with_transition(
        transport.clone(),
        transport,
        node.home_trust().expect("home trust"),
        std::sync::Arc::new(
            vera::vera_rs::Secp256k1Signer::from_slice(&[42; 32]).expect("actor key"),
        ),
        worker,
        &tuning,
        Some(bus),
        edge,
    )
    .await
    .expect("provider")
}

fn open_worker(directory: &Path) -> NativeWorker {
    let keyring = keyring::FileKeyring::open(directory.join("keys"), b"test-password").unwrap();
    NativeWorker::open_with_keyring(&directory.join("worker"), Arc::new(keyring), DEPLOYMENT)
        .unwrap()
}

/// Observe submission attempts while reads go to the active successor.
struct NoReplaySends(Arc<EmbeddedTransport>);

impl RpcTransport for NoReplaySends {
    fn call<'request>(
        &'request self,
        method: &'request str,
        params: serde_json::Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'request, vera::Result<serde_json::Value>> {
        assert_ne!(
            method, "vera_sendNativeTx",
            "an unbound replay must stay local"
        );
        self.0.call(method, params, max_bytes)
    }
}

async fn hosted_height(node: &HostedNode) -> u64 {
    let status = node
        .transport(Duration::from_secs(10))
        .call("vera_nodeStatus", serde_json::json!([]), 1 << 20)
        .await
        .expect("node status");
    status["finalizedHeight"].as_u64().unwrap_or(0)
}

pub(super) async fn height(node: &EmbeddedNode) -> u64 {
    let status: vera_jsonrpc::NodeStatus = node.rpc().call_empty("vera_nodeStatus").await.unwrap();
    status.finalized_height.unwrap_or(0)
}

pub(super) trait Attempt<Fut>: FnMut() -> Fut {}

impl<F, Fut> Attempt<Fut> for F where F: FnMut() -> Fut {}

/// Asks `attempt` until it holds, for at most [`PATIENCE`].
pub(super) async fn eventually<F, Fut>(what: &str, mut attempt: F)
where
    F: Attempt<Fut>,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + PATIENCE;
    while !attempt().await {
        assert!(Instant::now() < deadline, "{what}");
        nuclei::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Whether a take-over asked now waits for the node to execute the blocks
/// it holds.
fn settling(refusal: Option<&TermRefusal>) -> bool {
    matches!(
        refusal,
        Some(TermRefusal::NotAtCut { .. } | TermRefusal::Unsettled)
    )
}

/// The change that takes the deployment over from `node`'s newest block.
pub(super) async fn takeover_from(node: &EmbeddedNode) -> TermChange {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match node.takeover_change().await {
            Ok(change) => return change,
            Err(EmbedError::Term(refusal))
                if Instant::now() < deadline && settling(Some(&refusal)) =>
            {
                nuclei::time::sleep(Duration::from_millis(250)).await;
            }
            Err(error) => panic!("{error}"),
        }
    }
}

/// The change that takes the deployment over from the hosted `node`'s
/// newest block.
async fn hosted_takeover_from(node: &HostedNode) -> TermChange {
    let deadline = Instant::now() + PATIENCE;
    loop {
        match node.takeover_change().await {
            Ok(change) => return change,
            Err(vera_embedded::Error::Host(error))
                if Instant::now() < deadline && settling(error.term_refusal()) =>
            {
                nuclei::time::sleep(Duration::from_millis(250)).await;
            }
            Err(error) => panic!("{error}"),
        }
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
async fn a_stopped_active_device_starts_as_a_backup_with_what_the_switch_voided_owed() {
    replay_after_switch(false).await;
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
async fn a_hybrid_replay_waits_when_the_certified_cut_removed_its_binding() {
    replay_after_switch(true).await;
}

async fn replay_after_switch(hybrid: bool) {
    let edge = edge::testing::edge();
    let laptop_dir = tempfile::tempdir().unwrap();
    let phone_dir = tempfile::tempdir().unwrap();
    let keys = [
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    ];
    let [laptop_addr, phone_addr] = [free_address(), free_address()];
    let identity = SoloGenesis {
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
    let laptop_vera = laptop_dir.path().join("vera");
    std::fs::create_dir_all(&laptop_vera).unwrap();
    let record = super::support::home(&identity, &[&laptop_vera, phone_dir.path()]);
    // The laptop asks the other device where it stands before it builds on
    // a block older than a second, as a device waking after a while does.
    let laptop_switching = Switching {
        freshness: Duration::from_secs(1),
        ..Switching::new(
            keys[0].clone(),
            vec![Device {
                key: keys[1].public_key(),
                address: phone_addr,
            }],
        )
    };
    let mut phone_active = super::support::validating(phone_dir.path(), &record, phone_addr);
    phone_active.switching = Some(Switching::new(
        keys[1].clone(),
        vec![Device {
            key: keys[0].public_key(),
            address: laptop_addr,
        }],
    ));
    phone_active.pacing = None;
    phone_active.worker_threads = Some(1);
    phone_active.verification_threads = 2;
    let phone_backup = phone_active.following(&keys[0].public_key()).unwrap();

    let laptop = HostedNode::start(
        laptop_config(
            laptop_dir.path(),
            laptop_addr,
            HostDevice::Active {
                record: Some(record.clone()),
                switching: Some(laptop_switching.clone()),
            },
        ),
        &edge,
    )
    .await
    .expect("the laptop");
    let phone = EmbeddedNode::start(phone_backup.clone()).await.unwrap();
    let bus = Arc::new(events::ChannelBus::default());
    let mut acp = provider(&laptop, laptop_dir.path(), bus.clone(), &edge).await;
    let owner = acp.self_did().unwrap();
    let delegation = acp.create_bearer_token(&owner).await.unwrap();
    let kept_policy = acp.create_policy(POLICY, None).await.unwrap();
    let policy = acp.create_policy(POLICY, None).await.unwrap();
    assert_ne!(kept_policy, policy, "each creation draws its own nonce");
    acp.register_object(&delegation, &kept_policy, "document", "kept", &[])
        .await
        .unwrap();
    let reached = hosted_height(&laptop).await;
    eventually("the phone holds everything so far", || async {
        height(&phone).await >= reached
    })
    .await;

    // The phone is away while the laptop registers a document; then the
    // laptop stops without handing over.
    phone.stop().await.unwrap();
    if hybrid {
        let document = vera::VeraDocumentACP::new(Arc::new(acp));
        let enrollment = document.stage_hybrid_worker().await.unwrap();
        drop(document);
        let request = laptop
            .hybrid_enrollment_request(enrollment, now() + 300)
            .await
            .unwrap();
        laptop.administer(&super::approved(request)).await.unwrap();
        acp = provider(&laptop, laptop_dir.path(), bus.clone(), &edge).await;
    }
    acp.register_object(&delegation, &policy, "document", "voided", &[])
        .await
        .unwrap();
    assert_eq!(
        acp.query_object_owner(&policy, "document", "voided")
            .await
            .unwrap(),
        (true, owner.clone())
    );
    drop(acp);
    laptop.stop().await.unwrap();
    drop(laptop);
    let stopped = now();

    // The phone takes the deployment over from its own newest block: the
    // registration is void.
    let mut phone = EmbeddedNode::start(phone_backup.clone()).await.unwrap();
    let change = takeover_from(&phone).await;
    phone.take_over(certify(change)).await.unwrap();
    assert_eq!(phone.term(), 1);

    if hybrid {
        // The provider reaches the active successor directly. Only the
        // certified absence of the replay signer's key can make it wait.
        let tuning = AcpTuning::default();
        let transport = Arc::new(EmbeddedTransport::new(
            phone.rpc().clone(),
            tuning.request_timeout,
            &edge,
        ));
        let worker = open_worker(laptop_dir.path());
        let acp = VeraRsProvider::with_transition(
            Arc::new(NoReplaySends(transport.clone())),
            transport,
            vera_embedded::home_trust(&record, phone.genesis_id().0).unwrap(),
            Arc::new(vera::vera_rs::Secp256k1Signer::from_slice(&[42; 32]).unwrap()),
            worker,
            &tuning,
            None,
            &edge,
        )
        .await
        .expect("provider after the switch");
        assert_eq!(acp.acp_light_client_status().unwrap().owed_replays, 1);
        assert!(matches!(
            acp.query_object_owner(&policy, "document", "voided").await,
            Err(vera::ProviderError::Unavailable(_))
        ));
        assert_eq!(
            acp.query_object_owner(&kept_policy, "document", "kept")
                .await
                .unwrap(),
            (true, owner)
        );
        phone.stop().await.unwrap();
        return;
    }

    // The laptop wakes as it stopped, learns of the term from the phone,
    // and follows it as its backup, as its host does: what it finalized
    // above the cut is void. It wakes once its newest block, from before it
    // stopped, is older than its freshness, so it asks the phone where it
    // stands before it builds. The provider is built with the registration
    // owed and not sent, and verifies what the registration does not change.
    let freshness = laptop_switching.freshness.as_secs();
    eventually(
        "the laptop's newest block is older than its freshness",
        || async { now() > stopped + freshness },
    )
    .await;
    let laptop = HostedNode::start(
        laptop_config(
            laptop_dir.path(),
            laptop_addr,
            HostDevice::Active {
                record: Some(record.clone()),
                switching: Some(laptop_switching.clone()),
            },
        ),
        &edge,
    )
    .await
    .expect("the laptop wakes");
    let certificate = nuclei::time::timeout(PATIENCE, laptop.demoted())
        .await
        .expect("the laptop learns of the term")
        .expect("a certificate");
    assert_eq!(certificate.change.term, 1);
    let discarded = laptop.follow(certificate).await.expect("follow");
    assert!(!discarded.is_empty(), "the registration was voided");
    assert!(!laptop.is_active().await);
    let mut reports = bus.subscribe(&[events::EventName::AcpTakeoverReconciled]);
    let acp = provider(&laptop, laptop_dir.path(), bus.clone(), &edge).await;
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
        matches!(
            acp.query_object_owner(&policy, "document", "kept").await,
            Err(vera::ProviderError::Unavailable(_))
        ),
        "so does any read of its policy"
    );
    assert!(
        reports.try_recv().is_err(),
        "nothing is reported before the term is checked"
    );

    // The phone stops; the laptop takes the deployment over again and the
    // registration is sent once.
    phone.stop().await.unwrap();
    let change = hosted_takeover_from(&laptop).await;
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
    assert_eq!(report.closed, None);
    assert!(
        reports.try_recv().is_err(),
        "one report for the check that sent it"
    );
    laptop.stop().await.unwrap();
}
