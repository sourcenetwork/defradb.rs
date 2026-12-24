//! A document policy exchanged between two nodes: the bundle one sends, and
//! what the other takes in, refuses or keeps waiting.

use acp::OperationState;
use db::access::exchange::PolicyBundle;
use db::access::relationships::ActionBody;
use defra_core::RequestContext;

use super::policy_store::{key, signed_by};
use super::relationships::{create, document, node, node_with, op, reads, state_of, tuple, Node};

const GROWN: &str = r#"
name: shared
resources:
  - name: doc
    relations:
      - name: reader
        types: [actor]
      - name: viewer
        types: [actor]
      - name: admin
        types: [actor]
        manages: [reader]
    permissions:
      - name: read
        expr: reader + admin + viewer
      - name: share
        expr: reader + admin + viewer
      - name: decrypt
        expr: reader + admin + viewer
      - name: finalize
      - name: update
        expr: admin
      - name: delete
"#;

/// The creator's document on `node`, its create and a grant of `reader`
/// to key 2 received there; the DocID.
async fn shared(node: &Node) -> String {
    let doc = document(node, 1, 1).await;
    let (c, created) = op(node, 1, create(node, &doc), &[]);
    let (_, granted) = op(node, 1, ActionBody::Grant(tuple(&doc, "reader", 2)), &[c]);
    node.db
        .receive_relationship_operations(&node.policy, vec![created, granted])
        .await
        .unwrap();
    doc
}

#[test]
#[mantra_macros::req_test("defra.acp.exchange.bundle")]
fn a_peer_takes_a_policys_log_and_judges_it_as_its_sender_does() {
    workers::block_on(async {
        let sender = node().await;
        let doc = shared(&sender).await;
        let receiver = node_with(db::DbOptions::default()).await;
        let bundle = sender
            .db
            .policy_bundle(&sender.policy, &[])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bundle.operations.len(), 2);
        assert_eq!(
            bundle.first_blocks.len(),
            1,
            "the create travels with its block"
        );
        let bundle = PolicyBundle::decode(&bundle.encode().unwrap()).unwrap();
        let received = receiver.db.receive_policy_bundle(bundle).await.unwrap();
        assert_eq!(received.operations_stored.len(), 2, "{received:?}");
        assert_eq!(received.created, std::slice::from_ref(&doc));
        assert!(received.rejected.is_empty(), "{received:?}");
        assert!(
            reads(&receiver, 1, &doc).await,
            "the creator owns it there too"
        );
        assert!(reads(&receiver, 2, &doc).await);
        assert!(!reads(&receiver, 3, &doc).await);

        let heads = receiver
            .db
            .policy_log_heads(&receiver.policy)
            .await
            .unwrap();
        let again = sender
            .db
            .policy_bundle(&sender.policy, &heads)
            .await
            .unwrap()
            .unwrap();
        assert!(
            again.operations.is_empty(),
            "the receiver's heads reach everything"
        );
    })
    .unwrap()
}

/// A node that signs for a caller whose key it does not hold attests the
/// caller's records; a peer takes none of them.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.attested")]
fn a_peer_refuses_an_attested_revision() {
    workers::block_on(async {
        let identity =
            identity::RawIdentity::from_bytes(crypto::KeyType::Secp256k1, &[9; 32]).unwrap();
        let sender = node_with(db::DbOptions::default().with_node_identity(identity)).await;
        let caller = RequestContext::default().with_identity(Some(key(3).1));
        let attested = sender
            .db
            .add_dac_policy_as(&caller, GROWN)
            .await
            .unwrap();
        let bundle = sender
            .db
            .policy_bundle(&attested, &[])
            .await
            .unwrap()
            .unwrap();
        let receiver = node().await;
        let received = receiver.db.receive_policy_bundle(bundle).await.unwrap();
        assert!(!received.policy_arrived);
        assert!(received.revisions_stored.is_empty());
        assert_eq!(received.rejected.len(), 1);
        let reason = &received.rejected[0].1;
        assert!(
            reason.contains(&format!(
                "is refused: it names {} as its owner but is signed by {}, and a peer takes only records their owner signed",
                key(3).1,
                key(9).1
            )),
            "{reason}"
        );
    })
    .unwrap()
}

/// A later revision, the version record a bump names and the bump reach a
/// peer, which moves the collection as the sender did. The bump waits until
/// the record it names is held.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.bundle")]
#[mantra_macros::req_test("defra.acp.exchange.waiting")]
fn a_revision_and_a_bump_reach_a_peer_and_the_bump_waits_for_its_version() {
    workers::block_on(async {
        let sender = node().await;
        let doc = shared(&sender).await;
        let owner = signed_by(1);
        sender
            .db
            .publish_dac_policy_revision_as(&owner, &sender.policy, None, GROWN)
            .await
            .unwrap();
        let bumped = sender
            .db
            .bump_collection_as(&owner, "Users", None)
            .await
            .unwrap();
        let full = sender
            .db
            .policy_bundle(&sender.policy, &[])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(full.revisions.len(), 2);

        let receiver = node_with(db::DbOptions::default()).await;
        let without_records = PolicyBundle {
            revisions: Vec::new(),
            versions: Vec::new(),
            ..full.clone()
        };
        let early = receiver
            .db
            .receive_policy_bundle(without_records)
            .await
            .unwrap();
        assert_eq!(early.operations_stored.len(), 2, "{early:?}");
        let late = receiver.db.receive_policy_bundle(full).await.unwrap();
        assert_eq!(late.revisions_stored.len(), 1, "{late:?}");
        assert_eq!(late.versions_stored.len(), 1, "{late:?}");
        assert_eq!(late.operations_stored.len(), 1, "the bump is released");
        let bump = late.operations_stored[0];
        assert_eq!(bump.to_string(), bumped.operation, "{bumped:?}");
        assert_eq!(state_of(&receiver, &bump).await, OperationState::Valid);
        assert!(reads(&receiver, 2, &doc).await);
        let chain = receiver
            .db
            .policy_chain(&receiver.policy)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(chain.revisions.len(), 2);
    })
    .unwrap()
}

/// Two revisions following the same one, from two nodes, are both kept by a
/// peer that receives them; the fork rule settles them there as anywhere.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.fork")]
fn both_sides_of_a_revision_fork_are_kept_and_settled() {
    workers::block_on(async {
        let left = node().await;
        let right = node_with(db::DbOptions::default()).await;
        let owner = signed_by(1);
        left.db
            .publish_dac_policy_revision_as(&owner, &left.policy, None, GROWN)
            .await
            .unwrap();
        right
            .db
            .publish_dac_policy_revision_as(
                &owner,
                &right.policy,
                None,
                &GROWN.replace("viewer", "watcher"),
            )
            .await
            .unwrap();
        let bundle = right
            .db
            .policy_bundle(&right.policy, &[])
            .await
            .unwrap()
            .unwrap();
        let received = left.db.receive_policy_bundle(bundle).await.unwrap();
        assert_eq!(received.revisions_stored.len(), 1, "{received:?}");
        let chain = left.db.policy_chain(&left.policy).await.unwrap().unwrap();
        assert_eq!(chain.revisions.len(), 3);
        assert_eq!(chain.chain.void().len(), 1, "one side lost the fork");
        let states: Vec<acp::RevisionState> =
            chain.revisions.keys().map(|cid| chain.state(cid)).collect();
        assert!(states.contains(&acp::RevisionState::Void));
    })
    .unwrap()
}

/// A document's first block that another node signed for its caller binds
/// nothing on a peer: it is refused, and the create that names the caller
/// waits for a first block the caller signed.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.attested")]
#[mantra_macros::req_test("defra.acp.exchange.creator")]
fn an_attested_first_block_binds_nothing_on_a_peer() {
    use defra_core::block::{Block, CompositeDeltaPayload, CrdtDelta};
    workers::block_on(async {
        let receiver = node().await;
        let version = receiver
            .db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .version_id()
            .to_owned();
        let mut composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: version,
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![],
        );
        composite.attested = Some(key(1).1);
        let (sig_cid, signature) = db::block::builder::compute_signature(&composite, &key(9).0)
            .unwrap()
            .unwrap();
        composite.signature = Some(sig_cid);
        let cid = composite.generate_cid().unwrap();
        let doc = db::block::builder::derive_doc_id(&cid);
        let received = receiver
            .db
            .receive_policy_bundle(PolicyBundle {
                policy_id: receiver.policy.clone(),
                first_blocks: vec![db::access::relationships::FirstBlock {
                    composite: composite.to_dag_cbor().unwrap(),
                    signature: signature.to_vec(),
                }],
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(received.rejected.len(), 1, "{received:?}");
        let expected = format!(
            "block {cid} of document {doc} is refused: it names {} as its author, but only the node that signed it, {}, could attest that, and that is not this node",
            key(1).1,
            key(9).1
        );
        assert_eq!(received.rejected[0].1, expected);

        let (_, created) = op(&receiver, 1, create(&receiver, &doc), &[]);
        let recorded = receiver
            .db
            .receive_relationship_operations(&receiver.policy, vec![created])
            .await
            .unwrap();
        assert_eq!(
            recorded.waiting.len(),
            1,
            "the create waits for a first block its author signed: {recorded:?}"
        );
    })
    .unwrap()
}
