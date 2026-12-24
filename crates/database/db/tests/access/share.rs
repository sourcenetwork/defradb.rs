//! Who a document under a policy may be sent to: the nodes that hold
//! `share` on it in the sender's log (`defra.acp.exchange.share`).

use db::access::relationships::{ActionBody, SubjectBody, TupleBody};

use super::documents::{owned_document, peer_on_policy};
use super::relationships::{did, op};

/// Notes read by `reader` and sent to `reader` and `relay`.
const RELAYED: &str = r#"
name: relayed
resources:
  - name: doc
    relations:
      - name: reader
        types: [actor]
      - name: relay
        types: [actor]
    permissions:
      - name: read
        expr: reader
      - name: decrypt
        expr: reader
      - name: finalize
      - name: update
      - name: share
        expr: reader + relay
      - name: delete
"#;

const SDL: &str = r#"type Users @policy(id: "{policy}", resource: "doc") { name: String }"#;

fn tuple(doc: &str, relation: &str, byte: u8) -> TupleBody {
    TupleBody {
        object: doc.to_owned(),
        relation: relation.to_owned(),
        subject: SubjectBody::Actor(did(byte)),
    }
}

/// The owner (key 1) and its readers and relays are sent the document; a
/// stranger and a peer that proves no identity are not. A reader the owner
/// revokes is still sent it while it is a relay.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.share")]
fn a_peer_without_share_is_not_served_the_documents_blocks() {
    workers::block_on(async {
        let peer = peer_on_policy(RELAYED, SDL).await;
        let node = &peer.node;
        let (_, c, doc) = owned_document(&peer).await;
        let (g, reader) = op(node, 1, ActionBody::Grant(tuple(&doc, "reader", 3)), &[c]);
        let (g2, relay) = op(node, 1, ActionBody::Grant(tuple(&doc, "relay", 4)), &[g]);
        let (g3, both) = op(node, 1, ActionBody::Grant(tuple(&doc, "reader", 4)), &[g2]);
        node.db
            .receive_relationship_operations(&node.policy, vec![reader, relay, both])
            .await
            .unwrap();
        let shared = |byte: Option<u8>| {
            let peer = byte.map(did);
            let db = node.db.clone();
            let (policy, doc) = (node.policy.clone(), doc.clone());
            async move { db.may_share(&policy, &doc, peer.as_deref()).await.unwrap() }
        };
        assert!(shared(Some(1)).await, "the owner");
        assert!(shared(Some(3)).await, "a reader");
        assert!(shared(Some(4)).await, "a reader and relay");
        assert!(!shared(Some(5)).await, "a stranger");
        assert!(!shared(None).await, "no identity");

        let (_, revoked) = op(node, 1, ActionBody::Revoke(tuple(&doc, "reader", 4)), &[g3]);
        node.db
            .receive_relationship_operations(&node.policy, vec![revoked])
            .await
            .unwrap();
        assert!(shared(Some(4)).await, "a relay that lost read");
        let holders = node
            .db
            .explain_document(&node.policy, &doc)
            .await
            .unwrap()
            .holders;
        assert!(!holders.read.contains(&did(4)));
        assert!(holders.share.contains(&did(4)));
    })
    .unwrap()
}

/// A document whose create the node does not hold is sent to nobody, not
/// even its creator, and the read rule reads it as nobody's: it treated
/// such a document as public before.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.share")]
#[mantra_macros::req_test("defra.acp.documents.unknown_unread")]
fn a_document_whose_create_the_sender_does_not_hold_is_not_served() {
    workers::block_on(async {
        let peer = peer_on_policy(RELAYED, SDL).await;
        let node = &peer.node;
        let (first, first_bytes) = peer.block(1, "created", 1, &[], None).await;
        let doc = db::block::builder::derive_doc_id(&first);
        assert!(peer.merge(&first, &first_bytes, &doc, 1).await.is_merged());

        for byte in [Some(1), Some(5), None] {
            let peer = byte.map(did);
            assert!(
                !node
                    .db
                    .may_share(&node.policy, &doc, peer.as_deref())
                    .await
                    .unwrap(),
                "{peer:?}"
            );
        }
        let stranger = acp::Identity::Authenticated(identity::Did::new(did(5)).unwrap());
        let checker = acp::read_access::DirectChecker {
            acp: node.acp.as_ref(),
            identity: &stranger,
        };
        let public = acp::read_access::check_doc_read_access(
            &checker,
            &node.policy,
            "doc",
            &node.collection,
            false,
            &doc,
        )
        .await
        .unwrap();
        assert!(
            !public,
            "the read rule serves it to nobody: the log does not know it yet"
        );
    })
    .unwrap()
}
