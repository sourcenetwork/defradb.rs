//! A registration owed on an embedded Vera backup whose first drain after
//! `Node::take_over_embedded_vera` fails transiently still lands via automatic
//! bounded-backoff retry without a restart (`defra.acp.owed_drain_retry`).

use std::future::Future;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use acp::{DocumentACP as _, DocumentPermission, Identity, OwedCount};
use defra_node::vera_embedded::{
    Device, DeviceKey, Error, Switching, TermCertificate, TermChange, TermRefusal,
};
use defra_node::{
    EmbeddedVeraActor, EmbeddedVeraConfig, EmbeddedVeraDeployment, EmbeddedVeraDevice, Node,
    QueryRequest,
};
use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;
use vera_client::term::approve_term;

const PATIENCE: Duration = Duration::from_secs(150);
const ACCOUNT_KEY: &str = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const STRANGER: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";
const POLICY: &str = "\
name: users-policy
resources:
  - name: users
    permissions:
      - name: read
        expr: reader
      - name: update
        expr: updater
      - name: delete
        expr: deleter
    relations:
      - name: reader
        types:
          - actor
      - name: updater
        types:
          - actor
      - name: deleter
        types:
          - actor
";

struct Paired {
    listen: SocketAddr,
    key: DeviceKey,
    other: Device,
}

impl Paired {
    fn switching(&self) -> Option<Switching> {
        Some(Switching::new(self.key.clone(), vec![self.other.clone()]))
    }
}

fn pair() -> [Paired; 2] {
    let keys = [
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    ];
    // Hold both listeners open until both addresses are assigned so the OS
    // cannot hand the same ephemeral port to both peers.
    let listeners = [
        std::net::TcpListener::bind("127.0.0.1:0").expect("free port"),
        std::net::TcpListener::bind("127.0.0.1:0").expect("free port"),
    ];
    let listens = [
        listeners[0].local_addr().expect("local addr"),
        listeners[1].local_addr().expect("local addr"),
    ];
    drop(listeners);
    std::array::from_fn(|this| Paired {
        key: keys[this].clone(),
        listen: listens[this],
        other: Device {
            key: keys[1 - this].public_key(),
            address: listens[1 - this],
        },
    })
}

fn deployment_config() -> EmbeddedVeraDeployment {
    EmbeddedVeraDeployment {
        chain_id: 9_472,
        threshold: 1,
        operator_keys: vec![ACCOUNT_KEY.to_owned()],
        created: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
        policies: Vec::new(),
        devices: Vec::new(),
    }
}

fn certify(change: TermChange) -> TermCertificate {
    let mut secret = [0u8; 32];
    secret[31] = 1;
    let key = vera_client::Secp256k1SigningKey::from_bytes((&secret).into()).unwrap();
    TermCertificate::by_operators(change, vec![approve_term(&change, 0, &key).unwrap()])
}

async fn start_device(
    directory: &Path,
    actor: u8,
    listen: SocketAddr,
    device: EmbeddedVeraDevice,
) -> Node {
    let keyring: Arc<dyn keyring::Keyring> = Arc::new(
        keyring::FileKeyring::open(directory.join("keys"), b"test-password").expect("keyring"),
    );
    Node::builder()
        .with_embedded_vera(EmbeddedVeraConfig {
            data_dir: directory.join("vera"),
            deployment: deployment_config(),
            device,
            listen,
            dialable: None,
            start_deadline: PATIENCE,
            stop_deadline: Duration::from_secs(30),
            actor: EmbeddedVeraActor::Secp256k1Key(vec![actor; 32].into()),
            rpc_listen: None,
            worker_dir: directory.join("worker"),
            keyring,
            tuning: vera::AcpTuning::default(),
        })
        .build()
        .await
        .expect("node")
}

/// A call retried until the provider settles it, starting a fresh attempt
/// each time (`until_settled`).
trait SettlementAttempt<T, Fut>: FnMut() -> Fut
where
    Fut: Future<Output = defra_node::vera_embedded::Result<T>>,
{
}

impl<T, Fut, Attempt> SettlementAttempt<T, Fut> for Attempt
where
    Fut: Future<Output = defra_node::vera_embedded::Result<T>>,
    Attempt: FnMut() -> Fut + ?Sized,
{
}

async fn until_settled<T, F, Fut>(mut attempt: F) -> T
where
    F: SettlementAttempt<T, Fut>,
    Fut: Future<Output = defra_node::vera_embedded::Result<T>>,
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
                edge::testing::edge()
                    .sleep(Duration::from_millis(250))
                    .await;
            }
            Err(error) => panic!("{error}"),
        }
    }
}

/// A condition polled until it holds (`eventually`).
trait EventuallyCondition<Fut>: FnMut() -> Fut
where
    Fut: Future<Output = bool>,
{
}

impl<Fut, Condition> EventuallyCondition<Fut> for Condition
where
    Fut: Future<Output = bool>,
    Condition: FnMut() -> Fut + ?Sized,
{
}

async fn eventually<F, Fut>(what: &str, mut condition: F)
where
    F: EventuallyCondition<Fut>,
    Fut: Future<Output = bool>,
{
    let deadline = Instant::now() + PATIENCE;
    while !condition().await {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        edge::testing::edge()
            .sleep(Duration::from_millis(250))
            .await;
    }
}

#[derive(Clone, Debug, Serialize)]
struct TakeoverTransientRetryScenario;

impl Action for TakeoverTransientRetryScenario {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(async {
            let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let [laptop_device, phone_device] = pair();
            let deployment = deployment_config()
                .deal(laptop_device.listen)
                .expect("deployment");

            let laptop = start_device(
                directories[0].path(),
                7,
                laptop_device.listen,
                EmbeddedVeraDevice::Active {
                    deployment: Box::new(deployment.clone()),
                    switching: laptop_device.switching(),
                },
            )
            .await;
            let phone = start_device(
                directories[1].path(),
                8,
                phone_device.listen,
                EmbeddedVeraDevice::Backup {
                    record: deployment.record().to_vec(),
                    active: laptop_device.listen,
                    switching: phone_device.switching(),
                },
            )
            .await;

            let laptop_owner =
                identity::Did::new(laptop.vera_acp().unwrap().self_did().unwrap()).unwrap();
            let phone_owner =
                identity::Did::new(phone.vera_acp().unwrap().self_did().unwrap()).unwrap();
            let policy = laptop
                .with_identity(laptop_owner.clone())
                .add_dac_policy(POLICY, None)
                .await
                .expect("policy");
            let sdl = format!(
                r#"type Users @policy(id: "{policy}", resource: "users") {{ name: String }}"#
            );
            eventually("phone reads laptop's policy", || async {
                phone.add_collection(&sdl).await.is_ok()
            })
            .await;

            let created = phone
                .execute_request(
                    QueryRequest::new(
                        r#"mutation { add_Users(input: {name: "owed"}) { _docID } }"#,
                    )
                    .with_identity(Some(phone_owner.clone())),
                )
                .await;
            assert!(!created.has_errors(), "{:?}", created.errors);
            let doc = created.data.expect("data")["add_Users"][0]["_docID"]
                .as_str()
                .expect("docID")
                .to_owned();

            assert_eq!(
                phone.owed_acp_count().await.expect("owed count"),
                OwedCount {
                    retryable_registrations: 1,
                    parked_registrations: 0,
                    retryable_changes: 0,
                    parked_changes: 0,
                }
            );

            // Laptop stops; phone takes over while submissions fail
            // transiently. Holding the fault until after the intermediate
            // assertion avoids any race with the 1s drainer backoff under CI load.
            laptop.shutdown().await.expect("laptop shutdown");
            drop(laptop);
            let phone_vera = phone.embedded_vera().expect("phone embedded vera");
            let change = until_settled(|| phone_vera.takeover_change()).await;
            phone_vera.fail_submissions(true);
            phone
                .take_over_embedded_vera(deployment.keys().clone(), certify(change))
                .await
                .expect("take over");

            // Pass 1 failed transiently: the registration stays staged and visible.
            assert!(
                phone_vera.failed_submissions() >= 1,
                "first drain after takeover must have hit the transient failure"
            );
            assert_eq!(
                phone
                    .owed_acp_count()
                    .await
                    .expect("owed count after pass 1"),
                OwedCount {
                    retryable_registrations: 1,
                    parked_registrations: 0,
                    retryable_changes: 0,
                    parked_changes: 0,
                }
            );

            // Release the transient fault: without a restart, explicit redrive,
            // or acting on the object, the drainer retries after bounded backoff
            // and settles the registration.
            phone_vera.fail_submissions(false);
            eventually("owed registration settles on automatic retry", || async {
                phone.owed_acp_count().await.expect("owed count").total() == 0
            })
            .await;
            assert!(phone
                .with_identity(phone_owner.clone())
                .owed_acp(phone_owner.as_str())
                .await
                .expect("owed entries")
                .is_empty());

            let vera = phone.vera_acp().expect("vera acp");
            assert!(vera
                .is_doc_registered(&policy, "users", &doc)
                .await
                .expect("registered"));
            assert!(vera
                .check_doc_access(
                    &Identity::Authenticated(phone_owner),
                    DocumentPermission::Read,
                    &policy,
                    "users",
                    &doc,
                )
                .await
                .expect("creator reads"));
            let stranger = identity::Did::new(STRANGER).unwrap();
            assert!(!vera
                .check_doc_access(
                    &Identity::Authenticated(stranger),
                    DocumentPermission::Read,
                    &policy,
                    "users",
                    &doc,
                )
                .await
                .expect("stranger denied"));

            phone.shutdown().await.expect("phone shutdown");
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.owed_drain_retry")]
fn owed_registration_whose_first_takeover_drain_fails_once_lands_without_restart() {
    testo::action::execute::<State, TakeoverTransientRetryScenario, TakeoverTransientRetryScenario>(
        State::default(),
        &[ActionInstance::Sync(TakeoverTransientRetryScenario)],
    );
}
