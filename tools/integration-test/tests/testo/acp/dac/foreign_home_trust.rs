//! A guest's node decides a policy another deployment owns against that
//! deployment's home, verified under the home's ML-DSA-65 committees from
//! the trust root its host gives (`defra.acp.foreign_home_trust`).

use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use acp::{DocumentACP as _, DocumentPermission, Identity};
use defra_node::{
    EmbeddedVeraActor, EmbeddedVeraConfig, EmbeddedVeraDeployment, EmbeddedVeraDevice, ForeignHome,
    ForeignHomeTrust, Node, QueryRequest,
};
use integration_test::test_case::State;
use serde::Serialize;
use testo::prelude::*;

const PATIENCE: Duration = Duration::from_secs(120);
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

/// A node that runs a Vera deployment of its own, `chain_id`, alone; its
/// JSON-RPC methods are served on loopback when `serves`.
async fn start(directory: &Path, chain_id: u64, actor: u8, serves: bool) -> Node {
    let keyring: Arc<dyn keyring::Keyring> = Arc::new(
        keyring::FileKeyring::open(directory.join("keys"), b"test-password").expect("keyring"),
    );
    integration_test::node_builder()
        .with_embedded_vera(EmbeddedVeraConfig {
            transport: Default::default(),
            data_dir: directory.join("vera"),
            deployment: EmbeddedVeraDeployment {
                blocks_per_epoch: None,
                sealed_bulletin: false,
                chain_id,
                threshold: 1,
                operator_keys: vec![ACCOUNT_KEY.to_owned()],
                created: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .expect("clock")
                    .as_secs(),
                policies: Vec::new(),
                devices: Vec::new(),
            },
            device: EmbeddedVeraDevice::Alone,
            listen: edge::testing::reserved_loopback(),
            dialable: None,
            start_deadline: PATIENCE,
            stop_deadline: Duration::from_secs(30),
            actor: EmbeddedVeraActor::Secp256k1Key(vec![actor; 32].into()),
            rpc_listen: serves.then(edge::testing::reserved_loopback),
            worker_dir: directory.join("worker"),
            keyring,
            tuning: vera::AcpTuning::default(),
        })
        .build()
        .await
        .expect("node")
}

fn did(node: &Node) -> identity::Did {
    identity::Did::new(node.vera_acp().unwrap().self_did().unwrap()).unwrap()
}

/// The owner's node, its policy and a document its owner created under it.
struct Owner {
    node: Node,
    did: identity::Did,
    policy: String,
    doc: String,
}

impl Owner {
    async fn start(directory: &Path) -> Self {
        let node = start(directory, 9_491, 7, true).await;
        let did = did(&node);
        let policy = node
            .with_identity(did.clone())
            .add_dac_policy(POLICY, None)
            .await
            .expect("policy");
        node.add_collection(&format!(
            r#"type Users @policy(id: "{policy}", resource: "users") {{ name: String }}"#
        ))
        .await
        .expect("collection");
        let created = node
            .execute_request(
                QueryRequest::new(r#"mutation { add_Users(input: {name: "shared"}) { _docID } }"#)
                    .with_identity(Some(did.clone())),
            )
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let doc = created.data.expect("data")["add_Users"][0]["_docID"]
            .as_str()
            .expect("docID")
            .to_owned();
        Self {
            node,
            did,
            policy,
            doc,
        }
    }

    /// Where another account's node decides this owner's policy: its home's
    /// trust root and its JSON-RPC address.
    fn home(&self) -> ForeignHome {
        let trust = self
            .node
            .embedded_vera_trust()
            .expect("a hosted deployment");
        ForeignHome {
            trust: ForeignHomeTrust::from(&trust.home),
            rpc_address: format!(
                "http://{}",
                self.node
                    .embedded_vera_rpc_addr()
                    .expect("the owner serves")
            ),
        }
    }
}

/// An answer, asked again while the owner's home has not yet been proven.
trait Asked<T, Fut>: FnMut() -> Fut
where
    Fut: Future<Output = acp::Result<T>>,
{
}

impl<T, Fut, F> Asked<T, Fut> for F
where
    Fut: Future<Output = acp::Result<T>>,
    F: FnMut() -> Fut + ?Sized,
{
}

async fn answered<T, F, Fut>(what: &str, mut ask: F) -> T
where
    F: Asked<T, Fut>,
    Fut: Future<Output = acp::Result<T>>,
{
    let deadline = Instant::now() + PATIENCE;
    loop {
        match ask().await {
            Ok(value) => return value,
            Err(error)
                if error.to_string().contains("unavailable") && Instant::now() < deadline =>
            {
                edge::testing::edge()
                    .sleep(Duration::from_millis(250))
                    .await;
            }
            Err(error) => panic!("{what}: {error}"),
        }
    }
}

#[derive(Clone, Debug, Serialize)]
struct DecidedUnderTheHomesCommittee;

impl Action for DecidedUnderTheHomesCommittee {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(async {
            let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let owner = Owner::start(directories[0].path()).await;
            let guest = start(directories[1].path(), 9_492, 8, false).await;

            guest
                .add_foreign_policy(&owner.policy, &owner.home())
                .await
                .expect("the owner's home is routed");
            let acp = guest.vera_acp().expect("vera acp");
            let (policy, doc) = (&owner.policy, &owner.doc);

            let found = answered("the owner of the owner's document", || {
                acp.get_doc_owner(policy, "users", doc)
            })
            .await;
            assert_eq!(
                found.as_ref().map(|did| did.as_str()),
                Some(owner.did.as_str())
            );
            let owner_identity = Identity::Authenticated(owner.did.clone());
            let reads = answered("the owner's read", || {
                acp.check_doc_access(
                    &owner_identity,
                    DocumentPermission::Read,
                    policy,
                    "users",
                    doc,
                )
            })
            .await;
            assert!(reads, "the owner's home grants its owner");
            let stranger = Identity::Authenticated(identity::Did::new(STRANGER).unwrap());
            let denied = answered("a stranger's read", || {
                acp.check_doc_access(&stranger, DocumentPermission::Read, policy, "users", doc)
            })
            .await;
            assert!(!denied, "the owner's home grants no stranger");

            guest.shutdown().await.expect("guest shutdown");
            owner.node.shutdown().await.expect("owner shutdown");
        });
    }
}

#[derive(Clone, Debug, Serialize)]
struct UnverifiedTrustRefused;

impl Action for UnverifiedTrustRefused {
    type TState = State;

    fn execute(&self, state: &mut State) {
        state.block_on(async {
            let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
            let owner = Owner::start(directories[0].path()).await;
            let guest = start(directories[1].path(), 9_493, 8, false).await;

            let mut home = owner.home();
            home.trust.activation_commitment[0] ^= 1;
            let error = guest
                .add_foreign_policy(&owner.policy, &home)
                .await
                .expect_err("a trust root that does not verify is refused");
            let message = error.to_string();
            assert!(
                message.contains(&format!(
                    "the foreign home's trust does not verify against its genesis 0x{}: ",
                    hex::encode(home.trust.genesis)
                )),
                "{message}"
            );
            assert!(
                message.ends_with("take the home's trust root from its genesis record again"),
                "{message}"
            );
            assert!(
                !guest.remove_foreign_policy(&owner.policy),
                "a refused add routes nothing"
            );

            guest.shutdown().await.expect("guest shutdown");
            owner.node.shutdown().await.expect("owner shutdown");
        });
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.foreign_home_trust")]
fn a_guests_node_decides_the_owners_policy_under_the_owners_home_committee() {
    testo::action::execute::<State, DecidedUnderTheHomesCommittee, DecidedUnderTheHomesCommittee>(
        State::default(),
        &[ActionInstance::Sync(DecidedUnderTheHomesCommittee)],
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.foreign_home_trust")]
fn a_foreign_home_whose_trust_does_not_verify_is_refused_and_routes_nothing() {
    testo::action::execute::<State, UnverifiedTrustRefused, UnverifiedTrustRefused>(
        State::default(),
        &[ActionInstance::Sync(UnverifiedTrustRefused)],
    );
}
