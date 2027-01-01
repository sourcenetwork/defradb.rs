//! Policy IDs that vera.rs derives from the definition, the creator and a
//! nonce, against a Vera node hosted in the test process.

use defra_core::thread_bounds::MaybeBoxFuture;
use regolith::sync::{bounded, BoundedSender};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use vera::vera_rs::RpcTransport;
use vera_embedded::EmbeddedTransport;

use vera::vera_rs::{DelegationSigner, Ed25519Signer, NativeWorker, P256Signer, VeraRsProvider};
use vera::{AcpTuning, PolicyNonce, VeraProvider};
use vera_client::PolicyMarshalingType;
use vera_embedded::{Deployment, HostConfig, HostedNode, SeededPolicy};

const DEPLOYMENT: u64 = 9406;
const ACCOUNT_KEY: &str = "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798";
const POLICY: &str = "\
name: ids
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

async fn start(directory: &Path, policies: Vec<SeededPolicy>) -> HostedNode {
    let config = HostConfig {
        transport: Default::default(),
        data_dir: directory.join("vera"),
        deployment: Deployment {
            sealed_bulletin: false,
            chain_id: DEPLOYMENT,
            threshold: 1,
            operator_keys: vec![ACCOUNT_KEY.to_string()],
            created: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_secs(),
            policies,
            devices: Vec::new(),
        },
        device: vera_embedded::HostDevice::Alone,
        listen: edge::testing::reserved_loopback(),
        dialable: None,
        start_deadline: Duration::from_secs(60),
        stop_deadline: Duration::from_secs(30),
    };
    HostedNode::start(config, &edge::testing::edge())
        .await
        .expect("hosted node")
}

/// A provider acting as `signer`'s actor, with a worker journal of its own
/// under `name`.
async fn provider(
    node: &HostedNode,
    directory: &Path,
    name: &str,
    signer: Arc<dyn DelegationSigner>,
) -> VeraRsProvider {
    connect(node, directory, name, signer, None).await
}

fn journal(directory: &Path, name: &str) -> NativeWorker {
    let keyring = keyring::FileKeyring::open(directory.join(name).join("keys"), b"test-password")
        .expect("keyring");
    NativeWorker::open(&directory.join(name).join("worker"), &keyring, DEPLOYMENT).expect("worker")
}

struct WithholdReceipt {
    inner: Arc<EmbeddedTransport>,
    ready: BoundedSender<()>,
}

impl RpcTransport for WithholdReceipt {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'a, vera::Result<Value>> {
        Box::pin(async move {
            let response = self.inner.call(method, params, max_bytes).await?;
            if method == "vera_getReceiptProof" && !response.is_null() {
                self.ready.try_send(()).unwrap();
                return std::future::pending().await;
            }
            Ok(response)
        })
    }
}

async fn connect(
    node: &HostedNode,
    directory: &Path,
    name: &str,
    signer: Arc<dyn DelegationSigner>,
    ready: Option<BoundedSender<()>>,
) -> VeraRsProvider {
    let tuning = AcpTuning::default();
    let transport = Arc::new(node.transport(tuning.request_timeout));
    let worker = journal(directory, name);
    let rpc: Arc<dyn RpcTransport> = match ready {
        None => transport.clone(),
        Some(sender) => Arc::new(WithholdReceipt {
            inner: transport.clone(),
            ready: sender,
        }),
    };
    VeraRsProvider::with_transition(
        rpc,
        transport,
        node.home_trust().expect("home trust"),
        signer,
        worker,
        &tuning,
        None,
        &edge::testing::edge(),
    )
    .await
    .expect("provider")
}

fn ed25519(seed: u8) -> Arc<dyn DelegationSigner> {
    Arc::new(Ed25519Signer::from_slice(&[seed; 32]).expect("key"))
}

async fn stored(provider: &VeraRsProvider, id: &str) -> Option<String> {
    provider
        .query_policy(id)
        .await
        .expect("policy read")
        .and_then(|policy| policy.raw_policy)
}

/// With its own nonce a caller knows the ID before the policy exists: the
/// one vera.rs's own derivation gives for the definition, nonce and actor.
#[nuclei::test]
async fn a_supplied_nonce_gives_the_id_known_beforehand() {
    let directory = tempfile::tempdir().unwrap();
    let node = start(directory.path(), Vec::new()).await;
    let nonce = PolicyNonce([3; 32]);

    let owner = provider(&node, directory.path(), "ed25519", ed25519(42)).await;
    let expected = vera_client::predict_policy_id(
        POLICY,
        PolicyMarshalingType::ShortYaml,
        &vera_client::PolicyNonce(nonce.0),
        &owner.self_did().expect("actor DID"),
    )
    .unwrap();
    assert_eq!(owner.predict_policy_id(POLICY, nonce).unwrap(), expected);
    let id = owner.create_policy(POLICY, Some(nonce)).await.unwrap();
    assert_eq!(id, expected);
    assert_eq!(stored(&owner, &id).await.as_deref(), Some(POLICY));

    // A P-256 actor is recorded under the one spelling vera.rs takes; the
    // ID known beforehand is the one it gets all the same.
    let signer: Arc<dyn DelegationSigner> =
        Arc::new(P256Signer::from_slice(&[43; 32]).expect("key"));
    let p256 = provider(&node, directory.path(), "p256", signer).await;
    let known = p256.predict_policy_id(POLICY, nonce).unwrap();
    assert_eq!(
        p256.create_policy(POLICY, Some(nonce)).await.unwrap(),
        known
    );
    node.stop().await.expect("stop");
}

/// One actor creating one definition twice under two nonces makes two
/// policies, and so does a caller that leaves the nonce to the provider.
#[nuclei::test]
async fn two_creates_with_two_nonces_make_two_policies() {
    let directory = tempfile::tempdir().unwrap();
    let node = start(directory.path(), Vec::new()).await;
    let owner = provider(&node, directory.path(), "owner", ed25519(42)).await;

    let first = owner
        .create_policy(POLICY, Some(PolicyNonce([1; 32])))
        .await
        .unwrap();
    let second = owner
        .create_policy(POLICY, Some(PolicyNonce([2; 32])))
        .await
        .unwrap();
    assert_ne!(first, second);
    let drawn = owner.create_policy(POLICY, None).await.unwrap();
    let drawn_again = owner.create_policy(POLICY, None).await.unwrap();
    assert_ne!(drawn, drawn_again);
    for id in [&first, &second, &drawn, &drawn_again] {
        assert_eq!(stored(&owner, id).await.as_deref(), Some(POLICY), "{id}");
    }
    node.stop().await.expect("stop");
}

/// A create sent again with its nonce, as after an answer that was lost,
/// returns the policy the first one made and makes no second one.
#[nuclei::test]
async fn a_create_sent_again_with_its_nonce_returns_the_same_policy() {
    let directory = tempfile::tempdir().unwrap();
    let node = start(directory.path(), Vec::new()).await;
    let owner = provider(&node, directory.path(), "owner", ed25519(42)).await;
    let nonce = PolicyNonce([9; 32]);

    let first = owner.create_policy(POLICY, Some(nonce)).await.unwrap();
    let again = owner.create_policy(POLICY, Some(nonce)).await.unwrap();
    assert_eq!(again, first);
    assert_eq!(stored(&owner, &first).await.as_deref(), Some(POLICY));
    node.stop().await.expect("stop");
}

/// The creator is part of the ID: two actors creating one definition under
/// one nonce get two policies, and neither blocks the other.
#[nuclei::test]
async fn one_definition_by_two_creators_gets_two_ids() {
    let directory = tempfile::tempdir().unwrap();
    let node = start(directory.path(), Vec::new()).await;
    let alice = provider(&node, directory.path(), "alice", ed25519(42)).await;
    let bob = provider(&node, directory.path(), "bob", ed25519(43)).await;
    let nonce = PolicyNonce::default();

    let hers = alice.create_policy(POLICY, Some(nonce)).await.unwrap();
    let his = bob.create_policy(POLICY, Some(nonce)).await.unwrap();
    assert_ne!(hers, his);
    assert_eq!(stored(&alice, &hers).await.as_deref(), Some(POLICY));
    assert_eq!(stored(&bob, &his).await.as_deref(), Some(POLICY));
    node.stop().await.expect("stop");
}

/// A deployment seeded with a policy holds it under the ID the host computed
/// beforehand; its creator's own create under the same nonce returns it, and
/// another actor's create of the definition gets a policy of its own.
#[nuclei::test]
async fn a_seeded_policy_is_found_under_its_predicted_id() {
    let directory = tempfile::tempdir().unwrap();
    let home = ed25519(42);
    let seed = SeededPolicy {
        definition: POLICY.to_string(),
        nonce: PolicyNonce::default(),
        creator: home.did().to_owned(),
    };
    let seeded = seed.id().unwrap();
    let node = start(directory.path(), vec![seed.clone()]).await;
    let owner = provider(&node, directory.path(), "owner", home).await;

    assert_eq!(stored(&owner, &seeded).await.as_deref(), Some(POLICY));
    assert_eq!(
        owner.create_policy(POLICY, Some(seed.nonce)).await.unwrap(),
        seeded
    );
    let stranger = provider(&node, directory.path(), "stranger", ed25519(43)).await;
    let theirs = stranger
        .create_policy(POLICY, Some(seed.nonce))
        .await
        .unwrap();
    assert_ne!(theirs, seeded);
    node.stop().await.expect("stop");
}

/// The caller disappears after dispatch. Only the request survives the restart.
#[nuclei::test]
async fn recover_policy_after_lost_reply() {
    use alloy_primitives::Bytes;
    use alloy_sol_types::SolCall;
    use vera_modules::acp::{abi::IAcp, types::PolicyRecord};

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path();
    let nonce = PolicyNonce([7; 32]);
    let expected;
    {
        let node = start(path, Vec::new()).await;
        let (ready, receipt) = bounded(1);
        let owner = connect(&node, path, "owner", ed25519(42), Some(ready)).await;
        let reader = provider(&node, path, "reader", ed25519(43)).await;
        expected = owner.predict_policy_id(POLICY, nonce).unwrap();
        let create = owner.create_policy(POLICY, Some(nonce));
        match futures::future::select(Box::pin(receipt.recv_async()), create).await {
            futures::future::Either::Left((signal, pending)) => {
                signal.expect("receipt proof available");
                assert_eq!(stored(&reader, &expected).await.as_deref(), Some(POLICY));
                drop(pending);
            }
            futures::future::Either::Right((result, _)) => panic!("unexpected reply: {result:?}"),
        }
        node.stop().await.unwrap();
        assert!(reader.query_policy_current(&expected).await.is_err());
        assert!(owner.create_policy(POLICY, Some(nonce)).await.is_err());
    }
    {
        let worker = journal(path, "owner");
        assert!(worker.pending().is_some());
        assert_eq!(worker.next_sequence(), 0);
    }
    let node = start(path, Vec::new()).await;
    let reader = provider(&node, path, "reader", ed25519(43)).await;
    assert_eq!(stored(&reader, &expected).await.as_deref(), Some(POLICY));
    drop(provider(&node, path, "owner", ed25519(42)).await);
    {
        let worker = journal(path, "owner");
        assert!(worker.pending().is_none());
        assert_eq!(worker.next_sequence(), 1);
    }
    let owner = provider(&node, path, "owner", ed25519(42)).await;
    let recovered = owner.create_policy(POLICY, Some(nonce)).await.unwrap();
    assert_eq!(recovered, expected);

    assert_eq!(stored(&reader, &expected).await.as_deref(), Some(POLICY));

    // Count logical policies independently of how many submissions the worker made.
    let call = Bytes::from(IAcp::getPoliciesCall {}.abi_encode());
    let response = node
        .transport(AcpTuning::default().request_timeout)
        .call(
            "vera_call",
            serde_json::json!([vera_client::ACP_ADDRESS, call]),
            1024 * 1024,
        )
        .await
        .unwrap();
    let result: vera_domain::ViewCallResult = serde_json::from_value(response).unwrap();
    assert_eq!(result.refusal, None);
    let records = IAcp::getPoliciesCall::abi_decode_returns(&result.output).unwrap();
    let [policy]: [PolicyRecord; 1] = serde_json::from_slice(&records).unwrap();
    assert_eq!(policy.policy.id.as_str(), expected);
    assert_eq!(policy.metadata.owner_did, owner.self_did().unwrap());
    assert_eq!(policy.raw_policy, POLICY);
    assert_eq!(policy.nonce.0, nonce.0);
    node.stop().await.unwrap();
}
