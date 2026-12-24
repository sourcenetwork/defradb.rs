//! A block a node writes pins at least what each of its parents pins: an
//! operation the node attested, pinned by the attested block beneath, and an
//! operation the node refused, pinned by a peer's block beneath.

use std::sync::Arc;

use db::access::relationships::{ActionBody, CreateBody, SubjectBody, TupleBody};
use db::{DbTransactionRegistry, DocRelationship, DocumentRelationships};
use defra_core::RequestContext;

use super::documents::{admin, authority, owned_document, peer};
use super::policy_store::signed_by;
use super::relationships::{did, op};

fn reader(doc: &str, byte: u8) -> TupleBody {
    TupleBody {
        object: doc.to_owned(),
        relation: "reader".to_owned(),
        subject: SubjectBody::Actor(did(byte)),
    }
}

/// A local authority (key 9) owns a document; an admin it attests for (key
/// 2) grants a reader and writes, and the same admin's block arrives from a
/// peer beside it. The authority's stamp on both heads pins the attested
/// grant the attested block pinned, so it is written and counts.
#[test]
#[mantra_macros::req_test("defra.acp.documents.pin_covers_parents")]
fn an_authority_stamps_beside_a_block_it_attested() {
    workers::block_on(async {
        let peer = authority().await;
        let node = &peer.node;
        let (first, first_bytes) = peer.block(9, "created", 1, &[], None).await;
        let doc = db::block::builder::derive_doc_id(&first);
        let (c, created) = op(
            node,
            9,
            ActionBody::Create(CreateBody {
                object: doc.clone(),
                collection: node.collection.clone(),
                links: vec![],
            }),
            &[],
        );
        let (g, granted) = op(node, 9, ActionBody::Grant(admin(&doc, 2)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![created, granted])
            .await
            .unwrap();
        assert!(peer.merge(&first, &first_bytes, &doc, 9).await.is_merged());
        node.db.drain_document_judgements().await.unwrap();
        node.db.drain_auto_stamps().await.unwrap();
        // The admin, whose key the node does not hold, grants a reader here:
        // the node attests the grant.
        DocumentRelationships::new(
            Arc::new(DbTransactionRegistry::new(node.db.clone())),
            node.acp.clone(),
        )
        .add_as(
            &RequestContext::default().with_identity(Some(did(2))),
            &did(2),
            DocRelationship {
                collection: "Users",
                doc_id: &doc,
                relation: "reader",
                target: &did(6),
            },
        )
        .await
        .unwrap();
        let a = node.db.policy_log_heads(&node.policy).await.unwrap();
        assert_ne!(a, vec![g], "the attested grant is a head");

        let (local, local_bytes) = peer
            .block_attesting(9, Some(2), "attested", 2, &[first], Some(&a))
            .await;
        let outcome = peer.merge(&local, &local_bytes, &doc, 2).await;
        assert!(outcome.is_merged(), "{outcome:?}");
        let (remote, remote_bytes) = peer.block(2, "by peer", 2, &[first], Some(&[g])).await;
        assert!(peer
            .merge(&remote, &remote_bytes, &doc, 2)
            .await
            .is_merged());
        node.db.drain_auto_stamps().await.unwrap();

        let heads = peer.heads(&doc).await;
        assert_eq!(heads.len(), 1, "one stamp on every head: {heads:?}");
        let parents = peer.parents_of(&heads[0]).await;
        assert!(
            parents.contains(&local) && parents.contains(&remote),
            "{parents:?}"
        );
        assert_eq!(peer.state(&doc, &heads[0]).await.as_deref(), Some("valid"));
    })
    .unwrap()
}

/// A peer's admin block pins a grant this node refused (a grant by someone
/// who manages nothing). The owner's stamp on it pins that grant too, so it
/// is written.
#[test]
#[mantra_macros::req_test("defra.acp.documents.pin_covers_parents")]
fn the_owner_stamps_a_block_pinning_an_operation_the_node_refused() {
    workers::block_on(async {
        let peer = peer().await;
        let node = &peer.node;
        let (first, c, doc) = owned_document(&peer).await;
        let (g, granted) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
        let (r, refused) = op(node, 3, ActionBody::Grant(reader(&doc, 3)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![granted, refused])
            .await
            .unwrap();
        node.db.drain_document_judgements().await.unwrap();

        let (by_admin, admin_bytes) = peer.block(2, "by admin", 2, &[first], Some(&[g, r])).await;
        assert!(peer
            .merge(&by_admin, &admin_bytes, &doc, 2)
            .await
            .is_merged());

        let stamp = node
            .db
            .finalize_document(&signed_by(1), "Users", &doc)
            .await
            .unwrap();
        assert_eq!(peer.heads(&doc).await, vec![stamp]);
        assert_eq!(peer.name(&doc).await.as_deref(), Some("by admin"));
    })
    .unwrap()
}
