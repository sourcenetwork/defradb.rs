//! Two nodes of one account share a Vera deployment: a laptop, active, and
//! a phone, its backup. Both hold the deployment's key material, as a host
//! keeps it in a keystore, so neither directory holds a key file.
//!
//! The phone verifies reads against its own Vera node. The laptop hands the
//! active role to the phone and follows it, and a document the laptop then
//! creates owes its registration: a backup refuses submissions, and one in
//! flight when the laptop follows gets no answer. The phone settles its own
//! documents from its first create after the switch on. The phone
//! stops without a handover, the laptop takes the deployment over through
//! the node, which sends what it owes, and the registration settles.
//!
//! The deployment's genesis lists both devices, so the two of them approve
//! the handover. The laptop, left alone, cannot approve the take-over by
//! itself: the account key approves it.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use defra_node::vera_embedded::{
    Device, DeviceKey, Error, HostError, SoloDeployment, Switching, TermCertificate, TermChange,
    TermError, TermRefusal,
};
use defra_node::{
    EmbeddedVeraActor, EmbeddedVeraConfig, EmbeddedVeraDeployment, EmbeddedVeraDevice, Node,
};

use vera_client::term::approve_term;

use super::{
    chain_reads, create_user, created, now, reads_doc, users, ACCOUNT_KEY, POLICY, STRANGER,
};

/// How long a switch, a catch-up or a settlement may take before the test fails.
pub(super) const PATIENCE: Duration = Duration::from_secs(150);

/// How long a create may take on a backup, which refuses its registration
/// at once instead of asking a node that takes no submission again.
const BACKUP_CREATE: Duration = Duration::from_secs(5);

/// How a submission says that a switch stopped the Vera node under it.
const STOPPED: &str = "the embedded Vera node has stopped";

/// The laptop's wait between two asks for a receipt when no header comes:
/// longer than any run lasts, so the laptop asks again only at a header.
/// The handover holds the laptop's blocks, so the registration in flight is
/// asked for again only at the phone's first block after the switch, which
/// the laptop's new node serves: never in the moment of the follow when no
/// node is behind the link. Its wait still ends, because the node it is
/// sent to has stopped.
const ASKS_APART: Duration = Duration::from_secs(24 * 60 * 60);

/// A loopback address whose port the system picks when the node binds it.
/// A node handed it holds the port it chose from the moment it binds it, so
/// no test can take it in between.
pub(super) const PICKED: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);

/// An address no test binds, for a device whose node has not started or no
/// longer runs.
pub(super) const NOBODY: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 1);

/// Where `node` bound its consensus listener: the address the account's
/// other devices dial.
pub(super) fn bound(node: &Node) -> SocketAddr {
    node.embedded_vera_consensus_addr()
        .expect("a consensus listener")
}

/// One device of the account, as the host configures it.
#[derive(Clone)]
pub(super) struct Paired {
    pub(super) key: DeviceKey,
    /// Where its node bound its consensus listener: [`PICKED`] until the
    /// node starts.
    pub(super) listen: SocketAddr,
    /// The account's other device, where its node bound.
    other: Device,
}

impl Paired {
    pub(super) fn switching(&self) -> Option<Switching> {
        Some(Switching::new(self.key.clone(), vec![self.other.clone()]))
    }

    fn listed(&self) -> Device {
        Device {
            key: self.key.public_key(),
            address: self.listen,
        }
    }
}

pub(super) fn pair() -> [Paired; 2] {
    let keys = [
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    ];
    std::array::from_fn(|this| Paired {
        key: keys[this].clone(),
        listen: PICKED,
        other: Device {
            key: keys[1 - this].public_key(),
            address: NOBODY,
        },
    })
}

/// The laptop, active, and the phone, its backup, of `deployment`. Each
/// node binds a port the system picks and reports it, so neither is handed
/// a port another test can take before the node binds it. The laptop admits
/// the phone by its key before the phone starts, and both then hold the
/// other's bound address: what a switch between them dials.
pub(super) async fn paired_devices(
    [laptop_dir, phone_dir]: [&Path; 2],
    devices: &mut [Paired; 2],
    deployment: &SoloDeployment,
    tuning: vera::AcpTuning,
) -> [Node; 2] {
    let laptop = tuned(
        laptop_dir,
        42,
        EmbeddedVeraDevice::Active {
            deployment: Box::new(deployment.clone()),
            switching: Some(Switching::new(
                devices[0].key.clone(),
                vec![Device {
                    key: devices[1].key.public_key(),
                    address: NOBODY,
                }],
            )),
        },
        tuning,
    )
    .await;
    devices[0].listen = bound(&laptop);
    let phone = device(
        phone_dir,
        43,
        EmbeddedVeraDevice::Backup {
            record: deployment.record().to_vec(),
            active: devices[0].listen,
            switching: Some(Switching::new(
                devices[1].key.clone(),
                vec![devices[0].listed()],
            )),
        },
    )
    .await;
    devices[1].listen = bound(&phone);
    devices[0].other = devices[1].listed();
    devices[1].other = devices[0].listed();
    laptop
        .set_embedded_vera_devices(vec![devices[1].listed()])
        .await
        .expect("the laptop reaches the phone where it bound");
    [laptop, phone]
}

pub(super) async fn device(directory: &Path, actor: u8, device: EmbeddedVeraDevice) -> Node {
    tuned(directory, actor, device, vera::AcpTuning::default()).await
}

async fn tuned(
    directory: &Path,
    actor: u8,
    device: EmbeddedVeraDevice,
    tuning: vera::AcpTuning,
) -> Node {
    let keyring: Arc<dyn keyring::Keyring> = Arc::new(
        keyring::FileKeyring::open(directory.join("keys"), b"test-password").expect("keyring"),
    );
    Node::builder()
        .with_embedded_vera(EmbeddedVeraConfig {
            data_dir: directory.join("vera"),
            deployment: identity(),
            device,
            listen: PICKED,
            dialable: None,
            start_deadline: PATIENCE,
            stop_deadline: Duration::from_secs(30),
            actor: EmbeddedVeraActor::Secp256k1Key(vec![actor; 32].into()),
            rpc_listen: None,
            worker_dir: directory.join("worker"),
            keyring,
            tuning,
        })
        .build()
        .await
        .expect("node")
}

pub(super) fn identity() -> EmbeddedVeraDeployment {
    EmbeddedVeraDeployment {
        chain_id: 9_471,
        threshold: 1,
        operator_keys: vec![ACCOUNT_KEY.to_string()],
        created: now(),
        policies: Vec::new(),
        devices: Vec::new(),
    }
}

/// [`identity`] with `devices` as the devices its genesis lists.
pub(super) fn listing(devices: &[&DeviceKey]) -> EmbeddedVeraDeployment {
    EmbeddedVeraDeployment {
        devices: devices.iter().map(|key| key.public_key()).collect(),
        ..identity()
    }
}

/// The account key: the deployment's only operator, whose secret key is 1.
pub(super) fn account() -> vera_client::Secp256k1SigningKey {
    let mut secret = [0u8; 32];
    secret[31] = 1;
    vera_client::Secp256k1SigningKey::from_bytes((&secret).into()).unwrap()
}

/// `change` approved by the account key.
pub(super) fn certify(change: TermChange) -> TermCertificate {
    TermCertificate::by_operators(change, vec![approve_term(&change, 0, &account()).unwrap()])
}

/// `change` approved by the devices `nodes` run, each with its transport key.
pub(super) async fn approved_by(change: TermChange, nodes: &[&Node]) -> TermCertificate {
    let mut approvals = Vec::new();
    for node in nodes {
        approvals.push(vera(node).approve_term(&change).await.expect("approval"));
    }
    TermCertificate::by_devices(change, approvals)
}

pub(super) fn vera(node: &Node) -> &defra_node::EmbeddedVeraNode {
    node.embedded_vera().expect("embedded Vera node")
}

fn owner(node: &Node) -> identity::Did {
    identity::Did::new(node.vera_acp().unwrap().self_did().unwrap()).unwrap()
}

pub(super) trait SettlingAttempt<Fut>: FnMut() -> Fut {}

impl<F, Fut> SettlingAttempt<Fut> for F where F: FnMut() -> Fut {}

/// Asks `attempt` again while the node's term refuses it with a refusal
/// that passes, for at most [`PATIENCE`].
pub(super) async fn until_settled<T, F, Fut>(mut attempt: F) -> T
where
    F: SettlingAttempt<Fut>,
    Fut: std::future::Future<Output = defra_node::vera_embedded::Result<T>>,
{
    let deadline = Instant::now() + PATIENCE;
    loop {
        match attempt().await {
            Ok(value) => return value,
            Err(Error::Host(error))
                if Instant::now() < deadline
                    && matches!(
                        error.term_refusal(),
                        Some(
                            TermRefusal::Unsettled
                                | TermRefusal::SuccessorNotCurrent { .. }
                                | TermRefusal::NotAtCut { .. }
                        )
                    ) =>
            {
                pause().await;
            }
            Err(error) => panic!("{error}"),
        }
    }
}

/// Retries `check` until it holds, for at most [`PATIENCE`].
pub(super) async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: SettlingAttempt<Fut>,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + PATIENCE;
    while !check().await {
        assert!(Instant::now() < deadline, "{what}");
        pause().await;
    }
}

pub(super) async fn pause() {
    edge::testing::edge()
        .sleep(Duration::from_millis(250))
        .await;
}

async fn owed(node: &Node, actor: &identity::Did) -> Vec<acp::OwedEntry> {
    node.with_identity(actor.clone())
        .owed_acp(actor.as_str())
        .await
        .expect("what is owed")
}

struct ActiveTermRelay(Arc<Node>);

impl defra_node::vera_embedded::SubmissionForwarder for ActiveTermRelay {
    fn forward(&self, wire: String) -> defra_node::vera_embedded::SubmissionForwardFuture<'_> {
        Box::pin(async move {
            vera(&self.0)
                .submit_forwarded(0, wire, Duration::from_secs(5))
                .await
        })
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_backup_forwarding")]
fn a_backup_settles_a_forwarded_registration_without_taking_over() {
    workers::block_on(async {
        let active_dir = tempfile::tempdir().unwrap();
        let backup_dir = tempfile::tempdir().unwrap();
        let mut pairing = pair();
        let deployment = listing(&[&pairing[0].key, &pairing[1].key])
            .deal(PICKED)
            .expect("deployment");
        let [active_node, backup_node] = paired_devices(
            [active_dir.path(), backup_dir.path()],
            &mut pairing,
            &deployment,
            vera::AcpTuning::default(),
        )
        .await;
        let active_node = Arc::new(active_node);
        assert!(vera(&backup_node)
            .set_submission_forwarder(Arc::new(ActiveTermRelay(active_node.clone()))));
        let author = owner(&backup_node);
        let policy = active_node
            .vera_acp()
            .unwrap()
            .add_policy(owner(&active_node).as_str(), POLICY, None)
            .await
            .unwrap();
        eventually("the backup verifies the policy", || async {
            backup_node.add_collection(&users(&policy)).await.is_ok()
        })
        .await;
        let doc = created(
            backup_node
                .execute_request(create_user("forwarded", &author))
                .await,
        );
        eventually(
            "the backup observes the forwarded registration receipt",
            || async { owed(&backup_node, &author).await.is_empty() },
        )
        .await;
        assert!(reads_doc(&active_node, &author, &policy, &doc).await);
        assert!(!vera(&backup_node).is_active().await);
        backup_node.shutdown().await.unwrap();
        active_node.shutdown().await.unwrap();
    })
    .expect("run embedded forwarding test");
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn two_devices_switch_the_active_role_and_settle_what_the_backup_owed() {
    workers::block_on(async {
        let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let mut pairing = pair();
        let deployment: SoloDeployment = listing(&[&pairing[0].key, &pairing[1].key])
            .deal(PICKED)
            .expect("deployment");
        let [laptop, phone] = paired_devices(
            [directories[0].path(), directories[1].path()],
            &mut pairing,
            &deployment,
            vera::AcpTuning {
                receipt_fallback: ASKS_APART,
                ..vera::AcpTuning::default()
            },
        )
        .await;
        for directory in &directories {
            let vera = directory.path().join("vera");
            assert!(!vera.join("validator.key").exists() && !vera.join("secrets.json").exists());
        }
        assert_eq!(
            vera(&phone).consensus_key(),
            vera(&laptop).consensus_key(),
            "both devices verify against the one deployment"
        );

        // The laptop creates a policy and a document; the phone reads them
        // from its own Vera node.
        let laptop_owner = owner(&laptop);
        let stranger = identity::Did::new(STRANGER).unwrap();
        let policy = laptop
            .vera_acp()
            .unwrap()
            .add_policy(laptop_owner.as_str(), POLICY, None)
            .await
            .expect("policy");
        laptop
            .add_collection(&users(&policy))
            .await
            .expect("collection");
        let first = created(
            laptop
                .execute_request(create_user("first", &laptop_owner))
                .await,
        );
        eventually("the phone reads the laptop's policy", || async {
            phone.add_collection(&users(&policy)).await.is_ok()
        })
        .await;
        eventually("the phone verifies the laptop's document", || async {
            reads_doc(&phone, &laptop_owner, &policy, &first).await
        })
        .await;
        assert!(!reads_doc(&phone, &stranger, &policy, &first).await);
        assert!(
            vera(&phone).export().await.is_err(),
            "a backup holds no keys"
        );

        // The laptop hands over to the phone and follows it. The handover
        // holds the laptop's proposals, so the registration of a document
        // the laptop creates from then on gets no answer: the create is
        // still waiting for one when the follow stops its Vera node, and the
        // registration stays owed. The switch starts once the create has
        // committed, which is when the node owes the registration.
        let successor = pairing[1].key.public_key();
        let change = until_settled(|| vera(&laptop).hand_over(&successor)).await;
        let certificate = approved_by(change, &[&laptop, &phone]).await;
        assert!(certificate.approvals.is_empty() && certificate.devices.len() == 2);
        let settled = owed(&laptop, &laptop_owner).await;
        assert!(settled.is_empty(), "{settled:?}");
        let (in_flight, discarded) = futures::join!(
            laptop.execute_request(create_user("in flight", &laptop_owner)),
            async {
                eventually("the laptop's create owes its registration", || async {
                    !owed(&laptop, &laptop_owner).await.is_empty()
                })
                .await;
                vera(&phone)
                    .take_over(deployment.keys().clone(), certificate.clone())
                    .await
                    .expect("take-over");
                vera(&laptop).follow(certificate).await.expect("follow")
            }
        );
        let in_flight = created(in_flight);
        assert!(discarded.is_empty(), "a handover voids nothing");
        assert_eq!(vera(&phone).term().await.unwrap(), 1);
        assert_eq!(vera(&laptop).term().await.unwrap(), 1);
        assert!(vera(&phone).is_active().await, "the phone took over");
        assert!(!vera(&laptop).is_active().await, "the laptop follows");
        let waiting = owed(&laptop, &laptop_owner).await;
        let unanswered = waiting
            .iter()
            .find(|entry| entry.object == in_flight)
            .unwrap_or_else(|| panic!("the registration in flight is owed: {waiting:?}"));
        assert_eq!(unanswered.what, acp::OwedWhat::Registration, "{waiting:?}");
        assert!(
            unanswered
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains(STOPPED) && !reason.contains("backup")),
            "the follow stopped the node under the registration; no backup refused it: {waiting:?}"
        );

        // The phone, now active, settles its own documents with the create,
        // the first one after the switch included, whose read may be what
        // tells its provider of the new term; the laptop, now a backup,
        // verifies them from its own Vera node.
        let phone_owner = owner(&phone);
        let second = created(
            phone
                .execute_request(create_user("second", &phone_owner))
                .await,
        );
        let left = owed(&phone, &phone_owner).await;
        assert!(
            left.is_empty(),
            "the active phone settles its own registration: {left:?}"
        );
        eventually("the laptop verifies the phone's document", || async {
            reads_doc(&laptop, &phone_owner, &policy, &second).await
        })
        .await;

        // A document created on the backup owes its registration.
        let creating = Instant::now();
        let third = created(
            laptop
                .execute_request(create_user("third", &laptop_owner))
                .await,
        );
        assert!(
            creating.elapsed() < BACKUP_CREATE,
            "a create on a backup took {:?}",
            creating.elapsed()
        );
        let waiting = owed(&laptop, &laptop_owner).await;
        assert_eq!(waiting.len(), 2, "{waiting:?}");
        let owed_third = waiting
            .iter()
            .find(|entry| entry.object == third)
            .unwrap_or_else(|| panic!("the backup's document is owed: {waiting:?}"));
        assert_eq!(owed_third.what, acp::OwedWhat::Registration, "{waiting:?}");
        assert!(
            owed_third
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("backup")),
            "the registration was refused as a backup: {waiting:?}"
        );
        assert!(reads_doc(&laptop, &laptop_owner, &policy, &third).await);
        let still = laptop
            .with_identity(laptop_owner.clone())
            .send_owed_acp(laptop_owner.as_str())
            .await
            .expect("a backup lists what it still owes");
        assert_eq!(still.len(), 2, "{still:?}");

        // The phone stops without handing over, and the laptop takes over
        // from its own newest block.
        phone.shutdown().await.expect("phone shutdown");
        drop(phone);
        let change = until_settled(|| vera(&laptop).takeover_change()).await;
        assert_eq!(change.term, 2);
        let alone = approved_by(change, &[&laptop]).await;
        match laptop
            .take_over_embedded_vera(deployment.keys().clone(), alone)
            .await
        {
            Err(defra_node::Error::EmbeddedVera(Error::Host(error))) => {
                assert!(
                    matches!(
                        error.term_refusal(),
                        Some(TermRefusal::Certificate(TermError::Devices { required: 2 }))
                    ),
                    "{error}"
                );
                assert!(
                    error.node_runs(),
                    "a refused certificate leaves the backup running"
                );
            }
            other => panic!("one device approved the take-over by itself: {other:?}"),
        }
        laptop
            .take_over_embedded_vera(deployment.keys().clone(), certify(change))
            .await
            .expect("take-over after the phone stopped");
        assert_eq!(vera(&laptop).term().await.unwrap(), 2);
        assert!(vera(&laptop).is_active().await);

        // What the laptop owed while it was a backup settled with the
        // take-over, without another call.
        let left = owed(&laptop, &laptop_owner).await;
        assert!(left.is_empty(), "{left:?}");
        assert!(chain_reads(&laptop, &laptop_owner, &policy, &in_flight).await);
        assert!(chain_reads(&laptop, &laptop_owner, &policy, &third).await);
        assert!(!chain_reads(&laptop, &stranger, &policy, &third).await);
        assert_eq!(
            laptop
                .document_acp()
                .get_doc_owner(&policy, "users", &third)
                .await
                .expect("owner"),
            Some(laptop_owner)
        );
        laptop.shutdown().await.expect("laptop shutdown");
        assert!(matches!(
            vera(&laptop).term().await,
            Err(Error::Host(HostError::NotRunning))
        ));
    })
    .unwrap();
}
