//! Stamping a document asks for `finalize`: a caller who does not hold it in
//! the log the node holds, a writer included, is refused and nothing is
//! written. A node stamping as a local authority leaves alone, quietly, a
//! document it does not finalize.

use db::access::documents::DocumentError;
use db::access::relationships::{ActionBody, CreateBody};

use super::documents::{admin, authority, owned_document, peer};
use super::policy_store::signed_by;
use super::relationships::{did, op};

fn refused_as(error: &db::Error, doc: &str, byte: u8) {
    match error {
        db::Error::DocumentAccess(refusal) => match refusal.as_ref() {
            DocumentError::NotFinalizer { doc_id, author } => {
                assert_eq!(doc_id, doc);
                assert_eq!(author, &did(byte));
            }
            other => panic!("refused for another reason: {other}"),
        },
        other => panic!("not a refusal: {other}"),
    }
    assert_eq!(
        error.to_string(),
        format!(
            "the stamp of document {doc} by {} is refused: its author does not finalize the document in the relationship log",
            did(byte)
        )
    );
}

/// The policy gives `update` to admins and says nothing of `finalize`, so
/// only the owner finalizes: an admin's stamp and a stranger's are refused
/// and leave the heads as they were; the owner's is written.
#[test]
#[mantra_macros::req_test("defra.acp.documents.finalize")]
fn a_caller_who_does_not_finalize_is_refused_a_writer_included() {
    workers::block_on(async {
        let peer = peer().await;
        let node = &peer.node;
        let (first, c, doc) = owned_document(&peer).await;
        let (_, granted) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![granted])
            .await
            .unwrap();
        node.db.drain_document_judgements().await.unwrap();

        for byte in [2, 3] {
            let error = node
                .db
                .finalize_document(&signed_by(byte), "Users", &doc)
                .await
                .unwrap_err();
            refused_as(&error, &doc, byte);
            assert_eq!(peer.heads(&doc).await, vec![first], "nothing written");
        }

        let stamp = node
            .db
            .finalize_document(&signed_by(1), "Users", &doc)
            .await
            .unwrap();
        assert_eq!(peer.heads(&doc).await, vec![stamp]);
    })
    .unwrap()
}

/// An authority that does not finalize a document it receives data for
/// writes no stamp and fails nothing: the drain succeeds and the received
/// block stays the only head.
#[test]
#[mantra_macros::req_test("defra.acp.documents.auto_finalize")]
fn an_authority_leaves_alone_a_document_it_does_not_finalize() {
    workers::block_on(async {
        let peer = authority().await;
        let node = &peer.node;
        let (first, first_bytes) = peer.block(1, "created", 1, &[], None).await;
        let doc = db::block::builder::derive_doc_id(&first);
        let (c, created) = op(
            node,
            1,
            ActionBody::Create(CreateBody {
                object: doc.clone(),
                collection: node.collection.clone(),
                links: vec![],
            }),
            &[],
        );
        let (g, granted) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![created, granted])
            .await
            .unwrap();
        assert!(peer.merge(&first, &first_bytes, &doc, 1).await.is_merged());
        node.db.drain_document_judgements().await.unwrap();

        let (by_admin, admin_bytes) = peer.block(2, "by admin", 2, &[first], Some(&[g])).await;
        assert!(peer
            .merge(&by_admin, &admin_bytes, &doc, 2)
            .await
            .is_merged());
        node.db.drain_auto_stamps().await.unwrap();
        assert_eq!(peer.heads(&doc).await, vec![by_admin], "no stamp");
        assert_eq!(peer.name(&doc).await.as_deref(), Some("by admin"));
    })
    .unwrap()
}
