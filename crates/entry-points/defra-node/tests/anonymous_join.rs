//! An anonymous caller never joins a collection as the node
//! (`defra.acp.branchable.join_existing`). A request that names no identity
//! runs as the node's principal inside a transaction and on the pool; a join
//! is verified for the identity that asks, so it is refused instead, even on
//! a node that signs as its identity with NAC enabled.

use crypto::Key;
use defra_core::signing::{SigningConfig, SigningKeyType};
use defra_core::CollectionRegistration;
use defra_node::Node;
use identity::{Did, Identity as _, RawIdentity};
use schema::IfExists;

const POLICY: &str = r#"
description: a test policy which marks a collection in a database as a resource
name: test
resources:
- name: ledger
  permissions:
  - name: delete
  - name: read
    expr: reader
  - name: update
  relations:
  - manages:
    - reader
    name: admin
    types:
    - actor
  - name: reader
    types:
    - actor
"#;

const NO_IDENTITY: &str = "joining an existing collection requires an identity";
const MISSING_OWNER: &str = "joining an existing collection requires the DID of its owner";
const WILDCARD_OWNER: &str =
    "joining an existing collection requires one owner DID, not a wildcard";

/// A fresh Ed25519 identity in the process-local signing registry, for the
/// node to sign and act as.
fn registered_node_identity() -> Did {
    let private_key = crypto::generate_ed25519().unwrap();
    let identity = RawIdentity::from_ed25519(private_key.clone()).unwrap();
    let did = identity.did().unwrap();
    let public_key_bytes = identity.public_key_bytes();
    defra_core::signing::store_identity(
        did.as_str(),
        SigningConfig {
            key_type: SigningKeyType::Ed25519,
            private_key_bytes: private_key.raw().to_vec(),
            public_key_bytes: public_key_bytes.clone(),
            public_key_hex: hex::encode(&public_key_bytes),
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .unwrap();
    did
}

#[test]
#[mantra_macros::req_test("defra.acp.branchable.join_existing")]
fn an_anonymous_join_is_refused_on_a_node_that_acts_as_its_identity() {
    workers::block_on(async {
        defra_core::signing::clear_identity_store();
        let node_did = registered_node_identity();
        let node = Node::builder()
            .with_node_identity_did(node_did.as_str())
            .with_node_acp_enabled()
            .build()
            .await
            .unwrap();
        let policy = node.add_dac_policy(POLICY, None).await.unwrap();
        let sdl = format!(
            r#"type Ledger @branchable @policy(id: "{policy}", resource: "ledger") {{ entry: String }}"#
        );
        // The node owns the collection object, so a join as the node passes:
        // an anonymous join that ran as the node would pass with it.
        node.add_collection(&sdl).await.unwrap();
        node.join_collections(&sdl, &node_did, IfExists::KeepSame)
            .await
            .expect("the node joins what it owns");

        let refused = node
            .anonymous()
            .join_collections(&sdl, &node_did, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), NO_IDENTITY);
        assert!(
            matches!(
                refused,
                defra_node::Error::AddCollection(db::AddCollectionError::Join(
                    db::JoinCollectionError::NoIdentity
                ))
            ),
            "{refused:?}"
        );

        // The owner is checked before the identity: an anonymous join that
        // names no owner, or every owner, reads the owner's refusal, and a
        // well-formed one only then the identity's.
        let joining = |owner: &str| CollectionRegistration::JoinExisting {
            expected_owner: owner.to_owned(),
        };
        let txn = node.new_txn(false).await.unwrap().detach();
        for (owner, text) in [
            ("", MISSING_OWNER),
            ("*", WILDCARD_OWNER),
            (node_did.as_str(), NO_IDENTITY),
        ] {
            let refused = node
                .anonymous()
                .add_collections_with_registration(&sdl, IfExists::KeepSame, joining(owner))
                .await
                .unwrap_err();
            assert_eq!(refused.to_string(), text, "autocommit, owner {owner:?}");
            let refused = node
                .anonymous()
                .with_transaction(txn)
                .add_collections_with_registration(&sdl, IfExists::KeepSame, joining(owner))
                .await
                .unwrap_err();
            assert_eq!(refused.to_string(), text, "in a transaction, owner {owner:?}");
        }
        node.with_transaction(txn).discard().await.unwrap();

        // In the node's own transaction, where a request that names nobody
        // otherwise runs as the transaction's owner.
        let txn = node.new_txn(false).await.unwrap().detach();
        let refused = node
            .anonymous()
            .with_transaction(txn)
            .join_collections(&sdl, &node_did, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), NO_IDENTITY);
        // The node itself still joins in that transaction.
        node.with_transaction(txn)
            .join_collections(&sdl, &node_did, IfExists::KeepSame)
            .await
            .expect("the node joins in its transaction");
        node.with_transaction(txn).discard().await.unwrap();

        // And in a transaction an anonymous caller began.
        let txn = node.anonymous().new_txn(false).await.unwrap().detach();
        let refused = node
            .anonymous()
            .with_transaction(txn)
            .join_collections(&sdl, &node_did, IfExists::KeepSame)
            .await
            .unwrap_err();
        assert_eq!(refused.to_string(), NO_IDENTITY);
        node.anonymous()
            .with_transaction(txn)
            .discard()
            .await
            .unwrap();

        node.shutdown().await.unwrap();
        defra_core::signing::clear_identity_store();
    })
    .unwrap()
}
