//! A delegation bound to one request, as the Vera node itself takes it.
//!
//! DefraDB checks the binding before it sends anything. Here the provider is
//! handed the token directly, behind that check, so the answer is the
//! chain's own: it executes exactly the command the token names, for the
//! deployment it names, and a second submission of it changes nothing. The
//! deployment's genesis identity comes from the provider's reported audience,
//! and the chain's own answer agrees with it.

use std::time::Duration;

use base64::Engine as _;
use vera::vera_rs::{
    caller_delegation, request_delegation, request_digest, DelegationSigner, Ed25519Signer,
    RequestBinding,
};
use vera::{PolicyAction, PolicyCommand, PolicySubject, ProviderError, SubjectRef, VeraProvider};

use super::embedded::{self, Embedded};

const READER: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";
const LIFETIME: Duration = Duration::from_secs(120);
const POLICY: &str = "\
name: request bound
resources:
  - name: users
    permissions:
      - name: read
        expr: reader
      - name: update
      - name: delete
    relations:
      - name: reader
        types:
          - actor
";

/// An Ed25519 signer named in base64url, as a host may name it.
struct Respelled {
    inner: Ed25519Signer,
    did: String,
}

impl DelegationSigner for Respelled {
    fn did(&self) -> &str {
        &self.did
    }

    fn algorithm(&self) -> vera::vera_rs::DelegationAlgorithm {
        self.inner.algorithm()
    }

    fn sign<'input>(
        &'input self,
        signing_input: &'input [u8],
    ) -> defra_core::thread_bounds::MaybeBoxFuture<'input, vera::vera_rs::DelegationResult<Vec<u8>>>
    {
        self.inner.sign(signing_input)
    }
}

/// `did`, a base58btc `did:key`, with its multibase rewritten in base64url.
fn base64url(did: &str) -> String {
    let bytes = bs58::decode(&did["did:key:z".len()..])
        .into_vec()
        .expect("base58btc");
    format!(
        "did:key:u{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    )
}

/// The deployment's genesis identity as the chain's JSON-RPC answers it,
/// unverified: the parent of its first block.
async fn genesis_on_chain(rpc_url: &str) -> [u8; 32] {
    let answer: serde_json::Value = net::http::Client::builder(edge::testing::edge())
        .no_proxy()
        .timeout(Duration::from_secs(30))
        .build()
        .expect("client")
        .post(rpc_url)
        .json(&serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "vera_getLightBlock", "params": ["0x1"]
        }))
        .send()
        .await
        .expect("answer")
        .json()
        .await
        .expect("JSON");
    let parent = answer["result"]["parent_hash"]
        .as_str()
        .unwrap_or_else(|| panic!("no first block: {answer}"));
    hex::decode(parent.trim_start_matches("0x"))
        .expect("hexadecimal")
        .try_into()
        .expect("32 bytes")
}

#[nuclei::test]
#[serial_test::serial]
#[mantra_macros::req_test("defra.acp.vera_issuer_spelling")]
async fn the_chain_executes_a_request_bound_delegation_for_its_command_only() {
    edge::compat(async {
        let node = Embedded::start().await;
        let root = tempfile::tempdir().unwrap();
        let provider = node
            .in_process(embedded::worker(root.path()))
            .await
            .expect("provider");
        let policy = provider.create_policy(POLICY, None).await.expect("policy");
        let audience = provider.delegation_audience().expect("audience");
        let genesis = audience
            .genesis_id
            .expect("the provider knows its genesis identity");
        assert_eq!(genesis, genesis_on_chain(&node.rpc_url()).await);
        let inner = Ed25519Signer::from_slice(&[9; 32]).expect("key");
        let canonical = inner.did().to_owned();
        let user = Respelled {
            did: base64url(&canonical),
            inner,
        };
        let reader = SubjectRef::Actor(READER.to_string());
        let on = |object_id, action| PolicyCommand {
            policy_id: &policy,
            resource: "users",
            object_id,
            action,
        };
        let bound = |command: PolicyCommand<'_>, genesis_id: [u8; 32], nonce: u8| {
            let digest = request_digest(&command).expect("digest");
            let (user, audience) = (&user, &audience);
            async move {
                request_delegation(
                    user,
                    audience,
                    &RequestBinding {
                        digest,
                        genesis_id,
                        nonce: [nonce; 24],
                    },
                    LIFETIME,
                )
                .await
                .expect("delegation")
            }
        };
        let owner = |object: &'static str| {
            let (provider, policy) = (&provider, &policy);
            async move {
                provider
                    .query_object_owner(policy, "users", object)
                    .await
                    .expect("owner")
            }
        };
        let reads = || async {
            provider
                .verify_access(&policy, "users", "first", "read", READER)
                .await
                .expect("decision")
        };

        // Bound to the registration of one document and sent with another.
        let registering = bound(on("first", PolicyAction::RegisterObject), genesis, 1).await;
        assert!(matches!(
            provider
                .register_object(&registering, &policy, "users", "second", &[])
                .await,
            Err(ProviderError::Transaction(_))
        ));
        assert!(!owner("second").await.0);
        // The node's own check says the same before anything is sent.
        assert!(matches!(
            provider.caller_of_request_delegation(
                &registering,
                &on("second", PolicyAction::RegisterObject)
            ),
            Some(Err(_))
        ));
        assert_eq!(
            provider
                .caller_of_request_delegation(
                    &registering,
                    &on("first", PolicyAction::RegisterObject)
                )
                .expect("bound to a request")
                .expect("its request"),
            canonical
        );

        // Bound to the right command on another deployment's genesis: the
        // node's own check refuses it, and so does the chain.
        let elsewhere = bound(on("first", PolicyAction::RegisterObject), [7; 32], 2).await;
        assert!(matches!(
            provider.caller_of_request_delegation(
                &elsewhere,
                &on("first", PolicyAction::RegisterObject)
            ),
            Some(Err(_))
        ));
        assert!(matches!(
            provider
                .register_object(&elsewhere, &policy, "users", "first", &[])
                .await,
            Err(ProviderError::Transaction(_))
        ));
        assert!(!owner("first").await.0);

        provider
            .register_object(&registering, &policy, "users", "first", &[])
            .await
            .expect("registration");
        let (registered, registrant) = owner("first").await;
        assert!(registered);
        assert_eq!(registrant, canonical);

        // A grant under its own delegation, then revoked under a plain one.
        let grant = PolicyAction::SetRelationship {
            relation: "reader",
            subject: PolicySubject::Actor(&reader),
        };
        let granting = bound(on("first", grant), genesis, 3).await;
        // The registration's delegation does not grant.
        assert!(matches!(
            provider
                .set_relationship(&registering, &policy, "users", "first", "reader", &reader)
                .await,
            Err(ProviderError::Transaction(_))
        ));
        assert!(!reads().await);
        provider
            .set_relationship(&granting, &policy, "users", "first", "reader", &reader)
            .await
            .expect("grant");
        assert!(reads().await);
        let plain = caller_delegation(&user, &audience, LIFETIME)
            .await
            .expect("delegation");
        provider
            .delete_relationship(&plain, &policy, "users", "first", "reader", &reader)
            .await
            .expect("revocation");
        assert!(!reads().await);

        // Sent again, the grant's delegation is answered with what it did
        // the first time and does nothing: the revocation stands.
        provider
            .set_relationship(&granting, &policy, "users", "first", "reader", &reader)
            .await
            .expect("the recorded outcome");
        assert!(!reads().await);

        node.stop().await;
    })
    .await;
}
