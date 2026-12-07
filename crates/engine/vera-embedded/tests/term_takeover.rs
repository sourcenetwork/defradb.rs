//! A provider that follows its deployment when a second device takes it over.
//!
//! Two devices of one account run the deployment: a laptop, active, and a
//! phone, its backup. While the phone is away, the laptop rotates the worker
//! key, drops the reply, and confirms an access grant and registration after
//! the worker reopens. The phone takes over at a cut before the rotation.
//! The provider follows the certified term, replays the rotation and both
//! access changes, and uses the replacement key on the new term. A provider
//! without the genesis identifier refuses the new term and reads nothing.
//!
//! `HostedNode` hosts one device and cannot switch, so both devices are
//! `vera_node::EmbeddedNode`s driven here; the provider is the one a
//! DefraDB node builds, over in-process transports.

use std::net::SocketAddr;
use std::num::NonZeroU64;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, Instant};

use alloy_primitives::B256;
use alloy_sol_types::SolCall as _;
use defra_core::thread_bounds::MaybeBoxFuture;
use events::Bus as _;
use futures::future::BoxFuture;
use regolith::sync::{ArrayQueue, Atom};
use serde_json::Value;
use vera::vera_rs::{
    AcpTransport, GenesisSource, HeaderStream, NativeWorker, RpcTransport, TransportError,
    VeraRsClient, VeraRsProvider,
};
use vera::{AcpTuning, VeraProvider};
use vera_client::administration::{
    approve_administration, AdministrativeCommand, AdministrativeRequest, CommandKeyChange,
    SignedAdministrativeRequest,
};
use vera_client::term::{approve_term, TermCertificate, TermChange};
use vera_domain::NativeRequest;
use vera_embedded::EmbeddedTransport;
use vera_modules::vera::abi::IVera;
use vera_node::{
    Device, DeviceKey, EmbedError, EmbeddedConfig, EmbeddedNode, SoloDeployment, SoloGenesis,
    Switching, TermRefusal,
};

const CHAIN_ID: u64 = 9_461;
const ACCOUNT_KEY: &str = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const POLICY: &str = "\
name: takeover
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
const READER: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";

/// The in-process channel to whichever device the test points it at.
struct Following {
    current: Atom<EmbeddedTransport>,
    proof_gate: ArrayQueue<ProofGate>,
    drop_submission_reply: AtomicBool,
    accepted_submission: Mutex<Option<B256>>,
    native_submissions: AtomicUsize,
    record_proofs: AtomicUsize,
}

struct ProofGate {
    started: futures::channel::oneshot::Sender<()>,
    release: futures::channel::oneshot::Receiver<()>,
}

impl Following {
    fn new(node: &EmbeddedNode, edge: &edge::Edge) -> Self {
        Self {
            current: Atom::new(EmbeddedTransport::new(node.rpc().clone(), timeout(), edge)),
            proof_gate: ArrayQueue::new(1),
            drop_submission_reply: AtomicBool::new(false),
            accepted_submission: Mutex::new(None),
            native_submissions: AtomicUsize::new(0),
            record_proofs: AtomicUsize::new(0),
        }
    }

    fn to(&self, node: &EmbeddedNode, edge: &edge::Edge) {
        self.current
            .store(EmbeddedTransport::new(node.rpc().clone(), timeout(), edge));
    }
}

impl RpcTransport for Following {
    fn call<'request>(
        &'request self,
        method: &'request str,
        params: Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'request, vera::Result<Value>> {
        let current = self.current.load_clone();
        Box::pin(async move {
            if method == "vera_sendNativeTx" {
                self.native_submissions.fetch_add(1, Ordering::Relaxed);
            }
            let answer = RpcTransport::call(&current, method, params, max_bytes).await?;
            if method == "vera_sendNativeTx"
                && self.drop_submission_reply.swap(false, Ordering::Relaxed)
            {
                *self.accepted_submission.lock().unwrap() =
                    Some(serde_json::from_value(answer).unwrap());
                return Err(vera::ProviderError::Unavailable(
                    "submission reply lost".into(),
                ));
            }
            Ok(answer)
        })
    }
}

impl AcpTransport for Following {
    fn call(
        &self,
        method: &'static str,
        params: Value,
        max_bytes: usize,
    ) -> BoxFuture<'_, Result<Value, TransportError>> {
        let current = self.current.load_clone();
        if method == "vera_getCurrentRecordProof" {
            self.record_proofs.fetch_add(1, Ordering::Relaxed);
        }
        let gate = if method == "vera_getCurrentPolicyPrefixProof" {
            self.proof_gate.pop()
        } else {
            None
        };
        Box::pin(async move {
            let result = AcpTransport::call(&current, method, params, max_bytes).await;
            if let Some(gate) = gate.filter(|_| result.is_ok()) {
                let _ = gate.started.send(());
                let _ = gate.release.await;
            }
            result
        })
    }

    fn subscribe_headers(&self) -> BoxFuture<'_, Result<HeaderStream, TransportError>> {
        let current = self.current.load_clone();
        Box::pin(async move { current.subscribe_headers().await })
    }
}

fn timeout() -> Duration {
    AcpTuning::default().request_timeout
}

fn free_address() -> SocketAddr {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// One device's settings as the active device and as the other's backup.
struct Paired {
    key: DeviceKey,
    active: EmbeddedConfig,
    backup: EmbeddedConfig,
}

/// The devices of `deployment` with transport keys `keys`, which its
/// genesis lists: a handover names a listed successor.
fn pair(directories: [&Path; 2], deployment: &SoloDeployment, keys: [DeviceKey; 2]) -> [Paired; 2] {
    let addresses = [free_address(), free_address()];
    std::array::from_fn(|this| {
        let other = 1 - this;
        let mut active =
            EmbeddedConfig::adopt(directories[this], deployment.clone(), addresses[this]).unwrap();
        active.switching = Some(Switching::new(
            keys[this].clone(),
            vec![Device {
                key: keys[other].public_key(),
                address: addresses[other],
            }],
        ));
        active.pacing = None;
        active.worker_threads = Some(1);
        active.verification_threads = 2;
        let backup = active.following(&keys[other].public_key()).unwrap();
        Paired {
            key: keys[this].clone(),
            active,
            backup,
        }
    })
}

fn operator_key() -> vera_client::Secp256k1SigningKey {
    let mut secret = [0u8; 32];
    secret[31] = 1;
    vera_client::Secp256k1SigningKey::from_bytes((&secret).into()).unwrap()
}

/// `change` approved by the deployment's only operator, whose secret key is 1.
fn certify(change: TermChange) -> TermCertificate {
    TermCertificate::by_operators(
        change,
        vec![approve_term(&change, 0, &operator_key()).unwrap()],
    )
}

async fn enroll_worker(node: &EmbeddedNode, transport: Arc<Following>, change: CommandKeyChange) {
    let request = AdministrativeRequest {
        genesis_id: node.genesis_id().0,
        sequence: 0,
        expires_at: now() + 300,
        command: AdministrativeCommand::EnrollHybridCommandKey(change.encode()),
    };
    let signed = SignedAdministrativeRequest {
        approvals: vec![approve_administration(&request, 0, &operator_key()).unwrap()],
        request,
    };
    let calldata = IVera::applyAdministrationCall {
        request: serde_json::to_vec(&signed).unwrap().into(),
    }
    .abi_encode();
    let wire = vera_client::BlsSigner::random(CHAIN_ID)
        .unwrap()
        .sign_native_tx(vera_client::VERA_ADDRESS, calldata.into())
        .unwrap();
    let client = VeraRsClient::with_transport(transport);
    let id = client.send(&wire).await.unwrap();
    wait_success(node, &client, id).await;
}

async fn wait_success(node: &EmbeddedNode, client: &VeraRsClient, id: B256) {
    eventually(Duration::from_secs(60), || async {
        let response = client
            .receipt(id, node.consensus_key())
            .await
            .unwrap()
            .ok_or("receipt pending")?;
        let receipt = response.verify(id, node.consensus_key()).unwrap();
        assert!(receipt.success(), "{receipt:?}");
        Ok::<_, &str>(())
    })
    .await;
}

async fn height(node: &EmbeddedNode) -> u64 {
    let status: vera_jsonrpc::NodeStatus = node.rpc().call_empty("vera_nodeStatus").await.unwrap();
    status.finalized_height.unwrap_or(0)
}

async fn run_until(node: &EmbeddedNode, reached: u64) {
    let deadline = Instant::now() + Duration::from_secs(120);
    while height(node).await < reached {
        assert!(Instant::now() < deadline, "stalled below {reached}");
        nuclei::time::sleep(Duration::from_millis(50)).await;
    }
}

trait RetryAttempt<Fut>: FnMut() -> Fut {}

impl<F, Fut> RetryAttempt<Fut> for F where F: FnMut() -> Fut {}

/// Retries `attempt` while it fails, for at most `patience`.
async fn eventually<T, E, F, Fut>(patience: Duration, mut attempt: F) -> T
where
    E: std::fmt::Debug,
    F: RetryAttempt<Fut>,
    Fut: std::future::Future<Output = Result<T, E>>,
{
    let deadline = Instant::now() + patience;
    loop {
        match attempt().await {
            Ok(value) => return value,
            Err(error) => {
                assert!(Instant::now() < deadline, "still failing: {error:?}");
                nuclei::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

/// The submission the provider's worker journaled as confirmed under `sequence`.
fn journal_entry(root: &Path, sequence: u64) -> Value {
    let entry = std::fs::read(root.join(format!("worker/confirmed/{sequence:020}.entry"))).unwrap();
    serde_json::from_slice::<Value>(&entry).unwrap()
}

fn journaled(root: &Path, sequence: u64) -> Value {
    journal_entry(root, sequence)["submission"].clone()
}

/// Whether `node` serves a receipt for `submission`.
async fn holds(node: &EmbeddedNode, submission: &Value) -> bool {
    let receipt: Option<Value> = node
        .rpc()
        .request("vera_getReceiptProof", vec![submission.clone()])
        .await
        .unwrap();
    receipt.is_some()
}

/// Whether `READER` holds `reader` on "kept", as `owner` observes it.
async fn observe(
    provider: &VeraRsProvider,
    owner: &str,
    policy: &str,
) -> Result<bool, vera::ProviderError> {
    provider
        .query_actor_relationship(vera::ActorRelationshipQuery {
            requester: owner,
            actor: READER,
            policy,
            resource: "document",
            object: "kept",
            relation: "reader",
        })
        .await
}

async fn provider(
    transport: Arc<Following>,
    consensus_key: &str,
    genesis: GenesisSource,
    root: &Path,
    edge: &edge::Edge,
    bus: Option<std::sync::Arc<dyn events::Bus>>,
) -> VeraRsProvider {
    let keyring =
        Arc::new(keyring::FileKeyring::open(root.join("keys"), b"test-password").unwrap());
    let worker = NativeWorker::open_with_keyring(&root.join("worker"), keyring, CHAIN_ID).unwrap();
    VeraRsProvider::with_transport(
        transport.clone(),
        transport,
        consensus_key,
        genesis,
        &[42; 32],
        worker,
        &AcpTuning::default(),
        bus,
        edge,
    )
    .await
    .expect("provider")
}

// Duplicate the fixture's staging state before either branch chooses a replacement.
fn copy_worker_for_competing_rotation(source: &Path, target: &Path) {
    std::fs::create_dir_all(target.join("worker")).unwrap();
    std::fs::copy(
        source.join("worker/state.json"),
        target.join("worker/state.json"),
    )
    .unwrap();
    let confirmed = target.join("worker/confirmed");
    std::fs::create_dir(&confirmed).unwrap();
    for entry in std::fs::read_dir(source.join("worker/confirmed")).unwrap() {
        let entry = entry.unwrap();
        std::fs::copy(entry.path(), confirmed.join(entry.file_name())).unwrap();
    }
    let original = keyring::FileKeyring::open(source.join("keys"), b"test-password").unwrap();
    let copy = keyring::FileKeyring::open(target.join("keys"), b"test-password").unwrap();
    use keyring::Keyring as _;
    for name in original.list().unwrap() {
        copy.create(&name, &original.get(&name).unwrap()).unwrap();
    }
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_takeover_report")]
async fn a_provider_follows_a_confirmed_takeover_and_sends_again_what_it_voided() {
    rotated_takeover(false).await;
}

#[nuclei::test]
async fn a_competing_hybrid_rotation_blocks_replay_before_submission() {
    rotated_takeover(true).await;
}

async fn rotated_takeover(competing_rotation: bool) {
    let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let root = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let keys = [
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    ];
    let identity = SoloGenesis {
        sealed_bulletin: false,
        chain_id: CHAIN_ID,
        operators: serde_json::from_value(serde_json::json!({
            "threshold": 1,
            "keys": [ACCOUNT_KEY],
        }))
        .unwrap(),
        timestamp: now(),
        policies: Vec::new(),
        devices: keys.iter().map(DeviceKey::public_key).collect(),
    };
    let deployment = SoloDeployment::create(&identity, free_address()).unwrap();
    let [laptop_device, phone_device] = pair(
        [directories[0].path(), directories[1].path()],
        &deployment,
        keys,
    );
    let laptop = EmbeddedNode::start(laptop_device.active.clone())
        .await
        .unwrap();
    let phone = EmbeddedNode::start(phone_device.backup.clone())
        .await
        .unwrap();
    let consensus_key = hex::encode(commonware_codec::Encode::encode(laptop.consensus_key()));

    let transport = Arc::new(Following::new(&laptop, &edge));
    let bus = Arc::new(events::ChannelBus::default());
    let mut takeover_reports = bus.subscribe(&[events::EventName::AcpTakeoverReconciled]);
    let named_root = root.path().join("named");
    let genesis = GenesisSource::Hosted(laptop.genesis_id().0);
    let named = provider(
        transport.clone(),
        &consensus_key,
        genesis,
        &named_root,
        &edge,
        Some(bus.clone()),
    )
    .await;
    let unnamed = provider(
        transport.clone(),
        &consensus_key,
        GenesisSource::Unnamed,
        &root.path().join("unnamed"),
        &edge,
        None,
    )
    .await;
    let owner = named.self_did().unwrap();
    let delegation = named.create_bearer_token(&owner).await.unwrap();
    let policy = named.create_policy(POLICY, None).await.unwrap();
    named
        .register_object(&delegation, &policy, "document", "kept", &[])
        .await
        .unwrap();
    let initial_key = named.stage_hybrid_worker().await.unwrap();
    enroll_worker(&laptop, transport.clone(), initial_key).await;
    drop(named);
    let rival_root = root.path().join("competing");
    if competing_rotation {
        copy_worker_for_competing_rotation(&named_root, &rival_root);
    }
    let named = provider(
        transport.clone(),
        &consensus_key,
        genesis,
        &named_root,
        &edge,
        Some(bus.clone()),
    )
    .await;

    // The phone holds everything so far.
    run_until(&phone, height(&laptop).await).await;

    // The phone is away while the laptop finalizes a grant and a
    // registration. The laptop first holds its proposals, so no block is on
    // its way to the phone when it stops.
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match laptop.hand_over(&phone_device.key.public_key()).await {
            Ok(_) => break,
            Err(EmbedError::Term(
                TermRefusal::Unsettled | TermRefusal::SuccessorNotCurrent { .. },
            )) if Instant::now() < deadline => nuclei::time::sleep(Duration::from_secs(1)).await,
            Err(error) => panic!("{error}"),
        }
    }
    phone.stop().await.unwrap();
    laptop.resume().await.unwrap();
    let rotation = named
        .stage_hybrid_worker_rotation(NonZeroU64::MIN)
        .await
        .unwrap();
    transport
        .drop_submission_reply
        .store(true, Ordering::Relaxed);
    assert!(matches!(named.rotate_hybrid_worker(&rotation).await,
        Err(vera::ProviderError::Unavailable(reason)) if reason.contains("submission reply lost")));
    let accepted = transport.accepted_submission.lock().unwrap().unwrap();
    wait_success(
        &laptop,
        &VeraRsClient::with_transport(transport.clone()),
        accepted,
    )
    .await;
    drop(named);
    let named = provider(
        transport.clone(),
        &consensus_key,
        genesis,
        &named_root,
        &edge,
        Some(bus.clone()),
    )
    .await;
    let rotation_entry = journal_entry(&named_root, 2);
    let wire = hex::decode(rotation_entry["wire"].as_str().unwrap()).unwrap();
    assert!(
        matches!(NativeRequest::decode_wire(&wire).unwrap(), NativeRequest::Hybrid(tx) if tx.generation() == 1)
    );
    let reader = vera::SubjectRef::Actor(READER.into());
    named
        .set_relationship(&delegation, &policy, "document", "kept", "reader", &reader)
        .await
        .unwrap();
    named
        .register_object(&delegation, &policy, "document", "lost", &[])
        .await
        .unwrap();
    assert!(named
        .verify_access(&policy, "document", "kept", "read", READER)
        .await
        .unwrap());
    let query = vera::AssignmentQuery {
        policy: &policy,
        resource: "document",
        relation: "reader",
        subject: READER,
        issuer: &owner,
        not_before: None,
    };
    let before = named.read_certified_assignments(query).await.unwrap();
    assert_eq!(before.object_ids, ["kept"]);
    assert_eq!(before.position.term, 0);
    let (started, started_rx) = futures::channel::oneshot::channel();
    let (release, release_rx) = futures::channel::oneshot::channel();
    assert!(transport
        .proof_gate
        .push(ProofGate {
            started,
            release: release_rx,
        })
        .is_ok());
    let in_flight = named.read_certified_assignments(query);
    futures::pin_mut!(in_flight);
    match futures::future::select(in_flight.as_mut(), started_rx).await {
        futures::future::Either::Left((answer, _)) => {
            panic!("assignment read completed before takeover: {answer:?}")
        }
        futures::future::Either::Right((started, _)) => started.unwrap(),
    }
    let laptop_head = height(&laptop).await;
    laptop.stop().await.unwrap();

    // The user confirms the takeover on the phone; its cut is its own newest
    // block, below the grant.
    let mut phone = EmbeddedNode::start(phone_device.backup.clone())
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let change = loop {
        match phone.takeover_change().await {
            Ok(change) => break change,
            // Still executing blocks it holds; each call waits for that up
            // to the device's answer timeout.
            Err(EmbedError::Term(TermRefusal::NotAtCut { head, cut })) => {
                assert!(
                    Instant::now() < deadline,
                    "the phone stayed at block {cut} below finalized block {head}"
                );
                nuclei::time::sleep(Duration::from_millis(200)).await;
            }
            Err(error) => panic!("{error}"),
        }
    };
    assert!(change.cut.height < laptop_head);
    phone
        .take_over(deployment.keys().clone(), certify(change))
        .await
        .unwrap();
    assert_eq!(phone.term(), 1);
    let [kept, rotated, granted, lost] =
        [1, 2, 3, 4].map(|sequence| journaled(&named_root, sequence));
    assert_eq!(rotated, serde_json::to_value(accepted).unwrap());
    assert!(holds(&phone, &kept).await);
    assert!(!holds(&phone, &rotated).await);
    assert!(!holds(&phone, &granted).await && !holds(&phone, &lost).await);
    if competing_rotation {
        let rival_transport = Arc::new(Following::new(&phone, &edge));
        let rival = provider(
            rival_transport,
            &consensus_key,
            genesis,
            &rival_root,
            &edge,
            None,
        )
        .await;
        let competing = rival
            .stage_hybrid_worker_rotation(NonZeroU64::MIN)
            .await
            .unwrap();
        assert_eq!(competing.signer, rotation.signer);
        assert_ne!(competing.public_key, rotation.public_key);
        rival.rotate_hybrid_worker(&competing).await.unwrap();
        let submissions = transport.native_submissions.load(Ordering::Relaxed);
        let proofs = transport.record_proofs.load(Ordering::Relaxed);
        transport.to(&phone, &edge);
        eventually(Duration::from_secs(120), || async {
            match named
                .verify_access(&policy, "document", "kept", "read", READER)
                .await
            {
                Err(vera::ProviderError::Unavailable(reason)) if reason.contains("term 1") => {
                    Ok(())
                }
                result => Err(result),
            }
        })
        .await;
        assert_eq!(
            transport.native_submissions.load(Ordering::Relaxed),
            submissions
        );
        assert!(transport.record_proofs.load(Ordering::Relaxed) > proofs);
        assert!(!holds(&phone, &rotated).await);
        assert!(!holds(&phone, &granted).await);
        assert!(!holds(&phone, &lost).await);
        phone.stop().await.unwrap();
        return;
    }
    transport.to(&phone, &edge);

    // The provider takes the new term under its certificate and sends the
    // grant and the registration again; then it decides from the new term.
    let followed = Duration::from_secs(120);
    assert!(
        eventually(followed, || named
            .verify_access(&policy, "document", "kept", "read", READER))
        .await,
        "the grant the term voided holds again"
    );
    let (registered, registrant) = eventually(followed, || {
        named.query_object_owner(&policy, "document", "lost")
    })
    .await;
    assert!(registered, "the registration the term voided holds again");
    assert_eq!(registrant, owner);
    let report = nuclei::time::timeout(followed, takeover_reports.recv())
        .await
        .expect("takeover report deadline")
        .expect("takeover report subscription closed")
        .as_acp_takeover_reconciled()
        .expect("takeover report")
        .clone();
    assert_eq!(report.term, 1);
    assert_eq!(report.cut_height, change.cut.height);
    assert_eq!(
        report.cut_block,
        format!("0x{}", hex::encode(change.cut.block))
    );
    assert_eq!(report.closed, None);
    assert_eq!(report.owed_again.len(), 0);
    assert!(report.unrestorable.is_empty());
    let applied: Vec<(&str, &str)> = report
        .applied_again
        .iter()
        .map(|item| (item.kind.as_str(), item.object.as_str()))
        .collect();
    assert_eq!(
        applied,
        [("relationship", "kept"), ("registration", "lost")],
        "one event names both restored submissions"
    );
    assert!(report
        .applied_again
        .iter()
        .all(|item| item.policy_id == policy));
    assert!(report
        .applied_again
        .iter()
        .all(|item| item.resource == "document"));
    assert!(report
        .applied_again
        .iter()
        .all(|item| item.actor.as_deref() == Some(owner.as_str())));
    assert!(
        takeover_reports.try_recv().is_err(),
        "one report per takeover"
    );
    // They were sent again exactly as signed: the phone holds the same
    // submissions now.
    assert!(holds(&phone, &rotated).await);
    assert!(holds(&phone, &granted).await && holds(&phone, &lost).await);
    let status = named.acp_light_client_status().unwrap();
    assert!(status.height > change.cut.height);
    assert!(named.decision_state().unwrap().starts_with("1:"));

    // An exact relationship observation is answered from the new term too.
    assert!(
        observe(&named, &owner, &policy).await.unwrap(),
        "the observation follows the term"
    );

    let after = named.read_certified_assignments(query).await.unwrap();
    assert_eq!(after.object_ids, ["kept"]);
    assert_eq!(after.position.term, 1);
    assert_ne!(after.position.block_hash, before.position.block_hash);
    // The read admitted at term 0 and overtaken by the takeover is asked
    // once more, and answered only at the term the provider followed.
    release.send(()).unwrap();
    let overtaken = in_flight
        .await
        .expect("a read overtaken by the term change is answered at the new term");
    assert_eq!(overtaken.object_ids, ["kept"]);
    assert_eq!(
        overtaken.position.term, 1,
        "the overtaken read is not answered from the voided term"
    );
    assert_ne!(overtaken.position.block_hash, before.position.block_hash);
    assert!(overtaken.position.height > change.cut.height);
    assert!(unnamed.read_certified_assignments(query).await.is_err());

    assert!(named
        .delete_relationship(&delegation, &policy, "document", "kept", "reader", &reader)
        .await
        .unwrap());
    let empty = named
        .read_certified_assignments(vera::AssignmentQuery {
            not_before: Some(&after.position),
            ..query
        })
        .await
        .unwrap();
    assert!(empty.object_ids.is_empty());
    assert_eq!(empty.position.term, 1);
    assert!(empty.position.height > after.position.height);

    // Without the genesis identifier, the term above 0 is refused: no read,
    // and no observation, is answered from the new term.
    assert!(unnamed
        .verify_access(&policy, "document", "kept", "read", &owner)
        .await
        .is_err());
    assert!(
        observe(&unnamed, &owner, &policy).await.is_err(),
        "an observation is not answered from an unchecked term"
    );

    phone.stop().await.unwrap();
}

#[path = "term_takeover/bulletin_fence.rs"]
mod bulletin_fence;
