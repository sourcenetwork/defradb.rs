//! The node's own operations for a request that requires node access control
//! (`RequestContext::with_node_acp_required`), which comes from a peer.

use std::time::Duration;

use crypto::Key as _;
use defra_core::{RequestContext, P2P_MANAGEMENT_REFUSED};
use identity::{Identity as _, RawIdentity};

use crate::{Node, SignerCredential};

fn acting(did: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(did.to_owned()))
}

/// The DID of a fresh key the node acts as and signs with.
fn node_key() -> String {
    let key = crypto::generate_ed25519().unwrap();
    let identity = RawIdentity::from_ed25519(key.clone()).unwrap();
    let did = identity.did().unwrap().to_string();
    let public = identity.public_key_bytes();
    defra_core::signing::store_identity(
        &did,
        defra_core::signing::SigningConfig {
            key_type: defra_core::signing::SigningKeyType::Ed25519,
            private_key_bytes: key.raw().to_vec(),
            public_key_hex: hex::encode(&public),
            public_key_bytes: public,
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .unwrap();
    did
}

fn refused<T>(operation: &str, result: crate::Result<T>) {
    match result {
        Ok(_) => panic!("{operation} was served while node access control was off"),
        Err(error) => assert_eq!(error.to_string(), P2P_MANAGEMENT_REFUSED, "{operation}"),
    }
}

#[test]
fn the_nodes_operations_refuse_while_it_is_off() {
    workers::block_on(async {
        let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
        let did = node_key();
        let node = Node::builder()
            .with_node_identity_did(&did)
            .build()
            .await
            .unwrap();
        let core = node.core();
        let entry = acp::OwedRef::Change { seq: 1 };
        let none = SignerCredential::None;
        for asked in [acting(&did), RequestContext::default()] {
            let context = &asked.with_node_acp_required();
            refused("begin", core.begin(context, false).await.map(|_| ()));
            refused(
                "add_collection",
                core.add_collection(context, "type Note { body: String }")
                    .await,
            );
            refused(
                "verified_block_signer_did",
                core.verified_block_signer_did(context, "bafy").await,
            );
            refused("owed_acp", core.owed_acp(context, &did).await);
            refused("send_owed_acp", core.send_owed_acp(context, &did).await);
            refused(
                "await_owed_acp",
                core.await_owed_acp(
                    context,
                    defra_core::TxnId { start: 0, route: 1 },
                    Duration::ZERO,
                )
                .await,
            );
            refused(
                "reauthorize_owed_acp",
                core.reauthorize_owed_acp(context, &entry, none.clone())
                    .await,
            );
            refused(
                "abandon_owed_acp_change",
                core.abandon_owed_acp_change(context, 1).await,
            );
        }
        node.shutdown().await.unwrap();
    })
    .unwrap()
}

/// In Go's in-process client a caller without an identity acts as the node.
/// A peer without one is nobody: outside a transaction, in its own, and in one
/// the node opened, it gets nothing the node's identity would.
#[test]
fn a_peer_without_an_identity_never_acts_as_the_node() {
    workers::block_on(async {
        let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
        let did = node_key();
        let node = Node::builder()
            .with_node_identity_did(&did)
            .with_node_acp_owner(&did)
            .build()
            .await
            .unwrap();
        let core = node.core();
        let local = RequestContext::default();
        let peer = &RequestContext::default().with_node_acp_required();
        let sdl = "type Note { body: String }";

        let denied = core.add_collection(peer, sdl).await.unwrap_err();
        assert!(denied.to_string().starts_with("not authorized"), "{denied}");

        let own = core.begin(peer, false).await.unwrap();
        let inside = peer.clone().with_txn(Some(own.id));
        let denied = core.add_collection(&inside, sdl).await.unwrap_err();
        assert!(denied.to_string().starts_with("not authorized"), "{denied}");
        core.discard_begun(own).await.unwrap();

        let nodes = core.begin(&local, false).await.unwrap();
        let inside = peer.clone().with_txn(Some(nodes.id));
        assert!(core.add_collection(&inside, sdl).await.is_err());
        assert!(core.commit(peer, nodes.id).await.is_err());
        let as_node = local.with_txn(Some(nodes.id));
        core.add_collection(&as_node, sdl).await.unwrap();
        core.commit_begun(nodes).await.unwrap();
        node.shutdown().await.unwrap();
    })
    .unwrap()
}
