//! The relationship collection of a document policy on one node: operations
//! taken in by their shape, waiting for their past, judged, kept when
//! refused, and the view the permission engine reads.

use std::sync::Arc;

use acp::{DocumentPermission, Identity, OperationState};
use cid::Cid;
use db::access::relationships::{
    body_cid, ActionBody, BlockBody, CreateBody, OperationBlock, OperationBlocks, OperationBody,
    OperationDocument, SubjectBody, TupleBody,
};
use db::access::signed::Signer;
use db::{DacPolicies, DB};
use defra_core::RequestContext;
use identity::Did;
use storage::RegolithStore;

use super::policy_store::{key, signed_by};

pub(super) const POLICY: &str = r#"
name: shared
resources:
  - name: doc
    relations:
      - name: reader
        types: [actor]
      - name: admin
        types: [actor]
        manages: [reader]
    permissions:
      - name: read
        expr: reader + admin
      - name: share
        expr: reader + admin
      - name: decrypt
        expr: reader + admin
      - name: finalize
      - name: update
        expr: admin
      - name: delete
"#;

pub(super) struct Node {
    pub(super) store: Arc<RegolithStore>,
    pub(super) db: Arc<DB<RegolithStore>>,
    pub(super) acp: Arc<dyn acp::DocumentACP>,
    pub(super) policy: String,
    pub(super) collection: String,
}

pub(super) async fn node() -> Node {
    node_with(db::DbOptions::default()).await
}

/// [`node`] on a database opened with `options`.
pub(super) async fn node_with(options: db::DbOptions) -> Node {
    node_defining(
        options,
        r#"type Users @policy(id: "{policy}", resource: "doc") { name: String }"#,
    )
    .await
}

/// [`node_with`] defining `sdl`, where `{policy}` stands for the policy's ID.
/// The node's collection is the first `sdl` defines.
pub(super) async fn node_defining(options: db::DbOptions, sdl: &str) -> Node {
    node_announcing(options, sdl, None).await
}

/// [`node_defining`], publishing the node's events on `bus` when given.
pub(super) async fn node_announcing(
    options: db::DbOptions,
    sdl: &str,
    bus: Option<Arc<dyn events::Bus>>,
) -> Node {
    node_on_policy(options, POLICY, sdl, bus).await
}

/// [`node_announcing`] under the policy `policy` the owner adds.
pub(super) async fn node_on_policy(
    options: db::DbOptions,
    policy: &str,
    sdl: &str,
    bus: Option<Arc<dyn events::Bus>>,
) -> Node {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let mut db = DB::from_arc_with_options(store.clone(), options).unwrap();
    if let Some(bus) = bus {
        db.set_event_bus(bus);
    }
    let db = Arc::new(db);
    let acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
        acp::PersistentZanzibarStore::from_store(store.clone()),
    )));
    db.set_document_acp(acp.clone());
    db.set_dac_policies(Arc::new(DacPolicies::local(Arc::new(
        acp::PersistentZanzibarStore::from_store(store.clone()),
    ))));
    assert!(db.relationships_logged());
    let policy = db.add_dac_policy_as(&signed_by(1), policy).await.unwrap();
    let sdl = sdl.replace("{policy}", &policy);
    let added = db.add_collection(&signed_by(1), &sdl).await.unwrap();
    let collection = added[0].collection_id.clone();
    Node {
        store,
        db,
        acp,
        policy,
        collection,
    }
}

pub(super) fn did(byte: u8) -> String {
    key(byte).1
}

/// An operation by the holder of key `byte`, having seen `parents`.
pub(super) fn op(
    node: &Node,
    byte: u8,
    action: ActionBody,
    parents: &[Cid],
) -> (Cid, OperationBlocks) {
    let signer = Signer::from_config(key(byte).0).unwrap();
    let body = OperationBody {
        policy: node.policy.clone(),
        author: did(byte),
        action,
    };
    let operation = body_cid(&body).unwrap();
    let document = OperationDocument::sign(body, &signer).unwrap();
    let mut parents = parents.to_vec();
    parents.sort();
    let block = OperationBlock::sign(
        BlockBody {
            policy: node.policy.clone(),
            operation,
            parents,
        },
        &signer,
    )
    .unwrap();
    let (cid, block) = block.block().unwrap();
    let (_, document) = document.block().unwrap();
    (cid, OperationBlocks { block, document })
}

/// A document whose signed first block, by the holder of key `byte`, the
/// node received bare, as it comes with its create from a peer: the node
/// binds the document to that signer. `salt` tells documents apart.
pub(super) async fn document(node: &Node, byte: u8, salt: u64) -> String {
    document_in(node, "Users", byte, salt).await
}

/// [`document`] in the collection named `collection`.
pub(super) async fn document_in(node: &Node, collection: &str, byte: u8, salt: u64) -> String {
    use defra_core::block::{Block, CompositeDeltaPayload, CrdtDelta};
    let version = node
        .db
        .get_collection(collection)
        .unwrap()
        .unwrap()
        .version_id()
        .to_owned();
    let mut composite = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: version,
            priority: salt,
            status: 1,
        }),
        vec![],
        vec![],
    );
    let (sig_cid, signature) = db::block::builder::compute_signature(&composite, &key(byte).0)
        .unwrap()
        .unwrap();
    composite.signature = Some(sig_cid);
    let cid = composite.generate_cid().unwrap();
    node.db
        .receive_policy_bundle(db::access::exchange::PolicyBundle {
            policy_id: node.policy.clone(),
            first_blocks: vec![db::access::relationships::FirstBlock {
                composite: composite.to_dag_cbor().unwrap(),
                signature: signature.to_vec(),
            }],
            ..Default::default()
        })
        .await
        .unwrap();
    db::block::builder::derive_doc_id(&cid)
}

pub(super) fn create(node: &Node, doc: &str) -> ActionBody {
    ActionBody::Create(CreateBody {
        object: doc.to_owned(),
        collection: node.collection.clone(),
        links: vec![],
    })
}

pub(super) fn tuple(doc: &str, relation: &str, byte: u8) -> TupleBody {
    TupleBody {
        object: doc.to_owned(),
        relation: relation.to_owned(),
        subject: SubjectBody::Actor(did(byte)),
    }
}

pub(super) async fn reads(node: &Node, byte: u8, doc: &str) -> bool {
    node.acp
        .check_doc_access(
            &Identity::Authenticated(Did::new(did(byte)).unwrap()),
            DocumentPermission::Read,
            &node.policy,
            "doc",
            doc,
        )
        .await
        .unwrap()
}

async fn states(node: &Node) -> Vec<(String, OperationState)> {
    node.db
        .relationship_operations_as(&RequestContext::default(), &node.policy)
        .await
        .unwrap()
        .into_iter()
        .map(|info| (info.cid, info.state))
        .collect()
}

pub(super) async fn state_of(node: &Node, cid: &Cid) -> OperationState {
    states(node)
        .await
        .into_iter()
        .find(|(id, _)| *id == cid.to_string())
        .map(|(_, state)| state)
        .expect("held")
}

#[test]
fn a_grant_and_a_revoke_drive_the_permission_check() {
    workers::block_on(async {
        let node = node().await;
        let doc = document(&node, 1, 1).await;
        let d = doc.as_str();
        let (c, created) = op(&node, 1, create(&node, d), &[]);
        let (g, granted) = op(&node, 1, ActionBody::Grant(tuple(d, "reader", 2)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![created, granted])
            .await
            .unwrap();
        assert!(reads(&node, 1, d).await, "the creator owns the document");
        assert!(reads(&node, 2, d).await);
        assert!(!reads(&node, 3, d).await);
        assert_eq!(
            node.db
                .relationship_heads(&node.policy, false)
                .await
                .unwrap(),
            [g]
        );

        let (_, revoked) = op(&node, 1, ActionBody::Revoke(tuple(d, "reader", 2)), &[g]);
        node.db
            .receive_relationship_operations(&node.policy, vec![revoked])
            .await
            .unwrap();
        assert!(!reads(&node, 2, d).await);
    })
    .unwrap()
}

#[test]
fn an_operation_waits_for_its_past_and_is_released_when_it_arrives() {
    workers::block_on(async {
        let node = node().await;
        let doc = document(&node, 1, 1).await;
        let d = doc.as_str();
        let (c, created) = op(&node, 1, create(&node, d), &[]);
        let (g, granted) = op(&node, 1, ActionBody::Grant(tuple(d, "reader", 2)), &[c]);
        let early = node
            .db
            .receive_relationship_operations(&node.policy, vec![granted])
            .await
            .unwrap();
        assert_eq!(early.waiting, [g]);
        assert!(early.stored.is_empty());
        assert!(states(&node).await.is_empty());
        assert!(!node
            .acp
            .is_doc_registered(&node.policy, "doc", d)
            .await
            .unwrap());

        let late = node
            .db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap();
        assert_eq!(late.stored, [c, g]);
        assert!(reads(&node, 2, d).await);
    })
    .unwrap()
}

#[test]
fn an_operation_given_again_with_its_past_stops_waiting() {
    workers::block_on(async {
        let node = node().await;
        let doc = document(&node, 1, 1).await;
        let d = doc.as_str();
        let (c, created) = op(&node, 1, create(&node, d), &[]);
        let (g, granted) = op(&node, 1, ActionBody::Grant(tuple(d, "reader", 2)), &[c]);
        let early = node
            .db
            .receive_relationship_operations(&node.policy, vec![granted.clone()])
            .await
            .unwrap();
        assert_eq!(early.waiting, [g]);

        let late = node
            .db
            .receive_relationship_operations(&node.policy, vec![created, granted])
            .await
            .unwrap();
        assert_eq!(late.stored, [c, g]);
        assert!(late.waiting.is_empty());
        assert!(node
            .db
            .waiting_relationship_operations_as(&RequestContext::default(), &node.policy)
            .await
            .unwrap()
            .is_empty());
        assert!(reads(&node, 2, d).await);
    })
    .unwrap()
}

#[test]
fn a_refused_operation_is_kept_and_what_builds_on_it_is_judged_on_its_own() {
    workers::block_on(async {
        let node = node().await;
        let doc = document(&node, 1, 1).await;
        let d = doc.as_str();
        let (c, created) = op(&node, 1, create(&node, d), &[]);
        let (x, intruder) = op(&node, 3, ActionBody::Grant(tuple(d, "reader", 3)), &[c]);
        let (g, granted) = op(&node, 1, ActionBody::Grant(tuple(d, "reader", 2)), &[x]);
        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![created, intruder, granted])
            .await
            .unwrap();
        assert_eq!(received.refused, [x]);
        assert_eq!(state_of(&node, &x).await, OperationState::Refused);
        assert_eq!(state_of(&node, &g).await, OperationState::Valid);
        assert!(!reads(&node, 3, d).await);
        assert!(reads(&node, 2, d).await);
    })
    .unwrap()
}

#[test]
fn a_create_by_anyone_but_the_creator_is_refused() {
    workers::block_on(async {
        let node = node().await;
        let doc = document(&node, 1, 1).await;
        let d = doc.as_str();
        // The squatter's create arrives first; the document is bound to the
        // signer of its first block, so it gives the squatter nothing and
        // takes nothing from the creator's create that follows.
        let (x, squatter) = op(&node, 2, create(&node, d), &[]);
        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![squatter])
            .await
            .unwrap();
        assert_eq!(received.refused, [x]);
        let (c, created) = op(&node, 1, create(&node, d), &[]);
        node.db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap();
        assert_eq!(state_of(&node, &x).await, OperationState::Refused);
        assert_eq!(state_of(&node, &c).await, OperationState::Valid);
        assert!(reads(&node, 1, d).await, "the creator owns the document");
        assert!(!reads(&node, 2, d).await);
    })
    .unwrap()
}

#[test]
fn a_received_create_waits_for_its_documents_first_block() {
    workers::block_on(async {
        let node = node().await;
        let (c, created) = op(&node, 1, create(&node, "D"), &[]);
        let (g, granted) = op(&node, 1, ActionBody::Grant(tuple("D", "reader", 2)), &[c]);
        let early = node
            .db
            .receive_relationship_operations(&node.policy, vec![created, granted])
            .await
            .unwrap();
        assert_eq!(early.waiting, [c, g], "nothing binds D to a creator yet");
        assert!(states(&node).await.is_empty());
    })
    .unwrap()
}

#[test]
fn a_squatters_create_that_waited_is_refused_once_the_first_block_arrives() {
    workers::block_on(async {
        let source = node().await;
        let node = node_with(db::DbOptions::default()).await;
        // The DocID of key 1's document, before its first block is held.
        let doc = document(&source, 1, 7).await;
        let d = doc.as_str();
        let (x, squatter) = op(&node, 2, create(&node, d), &[]);
        let (c, created) = op(&node, 1, create(&node, d), &[]);
        let early = node
            .db
            .receive_relationship_operations(&node.policy, vec![squatter, created])
            .await
            .unwrap();
        assert_eq!(early.waiting, [x, c]);
        assert_eq!(document(&node, 1, 7).await, doc);
        assert_eq!(state_of(&node, &x).await, OperationState::Refused);
        assert_eq!(state_of(&node, &c).await, OperationState::Valid);
        assert!(reads(&node, 1, d).await);
    })
    .unwrap()
}

#[test]
fn a_create_naming_another_collection_than_its_first_block_is_refused() {
    workers::block_on(async {
        let node = node().await;
        let doc = document(&node, 1, 1).await;
        let (_, created) = op(
            &node,
            1,
            ActionBody::Create(CreateBody {
                object: doc.clone(),
                collection: "bafy-another-collection".to_owned(),
                links: vec![],
            }),
            &[],
        );
        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap();
        assert!(received.stored.is_empty());
        assert_eq!(received.rejected.len(), 1);
        assert!(
            received.rejected[0]
                .1
                .contains("but the document's first block is in collection"),
            "{:?}",
            received.rejected
        );
    })
    .unwrap()
}

#[test]
fn a_revoked_managers_unseen_grant_is_void() {
    workers::block_on(async {
        let node = node().await;
        let doc = document(&node, 1, 1).await;
        let d = doc.as_str();
        let (c, created) = op(&node, 1, create(&node, d), &[]);
        let (a, admin) = op(&node, 1, ActionBody::Grant(tuple(d, "admin", 2)), &[c]);
        let (m, managed) = op(&node, 2, ActionBody::Grant(tuple(d, "reader", 3)), &[a]);
        node.db
            .receive_relationship_operations(&node.policy, vec![created, admin, managed])
            .await
            .unwrap();
        assert!(reads(&node, 3, d).await);
        let (_, revoked) = op(&node, 1, ActionBody::Revoke(tuple(d, "admin", 2)), &[a]);
        node.db
            .receive_relationship_operations(&node.policy, vec![revoked])
            .await
            .unwrap();
        assert_eq!(state_of(&node, &m).await, OperationState::Void);
        assert!(!reads(&node, 3, d).await);
        assert!(!reads(&node, 2, d).await);
    })
    .unwrap()
}

#[test]
fn blocks_signed_by_two_keys_are_refused_and_nothing_is_stored() {
    workers::block_on(async {
        let node = node().await;
        let doc = document(&node, 1, 1).await;
        let d = doc.as_str();
        let (_, mut created) = op(&node, 1, create(&node, d), &[]);
        let (_, other) = op(&node, 2, create(&node, d), &[]);
        created.document = other.document;
        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap();
        assert_eq!(received.rejected.len(), 1);
        assert!(
            received.rejected[0].1.contains("is refused"),
            "{:?}",
            received.rejected
        );
        assert!(states(&node).await.is_empty());
    })
    .unwrap()
}

#[test]
fn an_operation_signed_by_another_than_its_author_is_refused() {
    workers::block_on(async {
        let node = node().await;
        let doc = document(&node, 1, 1).await;
        let d = doc.as_str();
        let signer = Signer::from_config(key(2).0).unwrap();
        let body = OperationBody {
            policy: node.policy.clone(),
            author: did(1),
            action: create(&node, d),
        };
        let operation = body_cid(&body).unwrap();
        let (_, document) = OperationDocument::sign(body, &signer)
            .unwrap()
            .block()
            .unwrap();
        let (_, block) = OperationBlock::sign(
            BlockBody {
                policy: node.policy.clone(),
                operation,
                parents: vec![],
            },
            &signer,
        )
        .unwrap()
        .block()
        .unwrap();
        let received = node
            .db
            .receive_relationship_operations(
                &node.policy,
                vec![OperationBlocks { block, document }],
            )
            .await
            .unwrap();
        assert!(
            received.rejected[0].1.contains("who is not its author"),
            "{:?}",
            received.rejected
        );
    })
    .unwrap()
}

#[test]
fn a_node_does_not_build_on_an_operation_it_refused() {
    workers::block_on(async {
        let node = node().await;
        let doc = document(&node, 1, 1).await;
        let d = doc.as_str();
        let (c, created) = op(&node, 1, create(&node, d), &[]);
        let (x, intruder) = op(&node, 3, ActionBody::Grant(tuple(d, "reader", 3)), &[c]);
        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![created, intruder])
            .await
            .unwrap();
        assert_eq!(received.refused, [x]);
        assert_eq!(
            node.db
                .relationship_heads(&node.policy, false)
                .await
                .unwrap(),
            [c],
            "the refused operation is held but not built on"
        );
    })
    .unwrap()
}
