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

const POLICY: &str = r#"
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
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc_with_options(store.clone(), options).unwrap());
    let acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
        acp::PersistentZanzibarStore::from_store(store.clone()),
    )));
    db.set_document_acp(acp.clone());
    db.set_dac_policies(Arc::new(DacPolicies::local(Arc::new(
        acp::PersistentZanzibarStore::from_store(store.clone()),
    ))));
    assert!(db.relationships_logged());
    let policy = db.add_dac_policy_as(&signed_by(1), POLICY).await.unwrap();
    let sdl = format!(r#"type Users @policy(id: "{policy}", resource: "doc") {{ name: String }}"#);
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

fn create(node: &Node, doc: &str) -> ActionBody {
    ActionBody::Create(CreateBody {
        object: doc.to_owned(),
        collection: node.collection.clone(),
        links: vec![],
    })
}

fn tuple(doc: &str, relation: &str, byte: u8) -> TupleBody {
    TupleBody {
        object: doc.to_owned(),
        relation: relation.to_owned(),
        subject: SubjectBody::Actor(did(byte)),
    }
}

async fn reads(node: &Node, byte: u8, doc: &str) -> bool {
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

async fn state_of(node: &Node, cid: &Cid) -> OperationState {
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
        let (c, created) = op(&node, 1, create(&node, "D"), &[]);
        let (g, granted) = op(&node, 1, ActionBody::Grant(tuple("D", "reader", 2)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![created, granted])
            .await
            .unwrap();
        assert!(reads(&node, 1, "D").await, "the creator owns the document");
        assert!(reads(&node, 2, "D").await);
        assert!(!reads(&node, 3, "D").await);
        assert_eq!(node.db.relationship_heads(&node.policy).await.unwrap(), [g]);

        let (_, revoked) = op(&node, 1, ActionBody::Revoke(tuple("D", "reader", 2)), &[g]);
        node.db
            .receive_relationship_operations(&node.policy, vec![revoked])
            .await
            .unwrap();
        assert!(!reads(&node, 2, "D").await);
    })
    .unwrap()
}

#[test]
fn an_operation_waits_for_its_past_and_is_released_when_it_arrives() {
    workers::block_on(async {
        let node = node().await;
        let (c, created) = op(&node, 1, create(&node, "D"), &[]);
        let (g, granted) = op(&node, 1, ActionBody::Grant(tuple("D", "reader", 2)), &[c]);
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
            .is_doc_registered(&node.policy, "doc", "D")
            .await
            .unwrap());

        let late = node
            .db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap();
        assert_eq!(late.stored, [c, g]);
        assert!(reads(&node, 2, "D").await);
    })
    .unwrap()
}

#[test]
fn a_refused_operation_is_kept_and_what_builds_on_it_is_judged_on_its_own() {
    workers::block_on(async {
        let node = node().await;
        let (c, created) = op(&node, 1, create(&node, "D"), &[]);
        let (x, intruder) = op(&node, 3, ActionBody::Grant(tuple("D", "reader", 3)), &[c]);
        let (g, granted) = op(&node, 1, ActionBody::Grant(tuple("D", "reader", 2)), &[x]);
        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![created, intruder, granted])
            .await
            .unwrap();
        assert_eq!(received.refused, [x]);
        assert_eq!(state_of(&node, &x).await, OperationState::Refused);
        assert_eq!(state_of(&node, &g).await, OperationState::Valid);
        assert!(!reads(&node, 3, "D").await);
        assert!(reads(&node, 2, "D").await);
    })
    .unwrap()
}

#[test]
fn a_create_by_anyone_but_the_creator_is_refused() {
    workers::block_on(async {
        let node = node().await;
        let (c, created) = op(&node, 1, create(&node, "D"), &[]);
        let (_, other) = op(&node, 2, create(&node, "D"), &[]);
        node.db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap();
        // Binding to the creator comes from the document's first block; the
        // node holding none, the creates by one author bind it, so a second
        // author's create leaves the object to nobody until it is bound.
        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![other])
            .await
            .unwrap();
        assert_eq!(received.refused.len(), 1);
        assert_eq!(state_of(&node, &c).await, OperationState::Refused);
        assert!(!reads(&node, 2, "D").await);
        assert!(!reads(&node, 1, "D").await);
        assert!(
            node.acp
                .is_doc_registered(&node.policy, "doc", "D")
                .await
                .unwrap(),
            "an object the log creates stays under access control while nobody owns it"
        );
    })
    .unwrap()
}

#[test]
fn a_revoked_managers_unseen_grant_is_void() {
    workers::block_on(async {
        let node = node().await;
        let (c, created) = op(&node, 1, create(&node, "D"), &[]);
        let (a, admin) = op(&node, 1, ActionBody::Grant(tuple("D", "admin", 2)), &[c]);
        let (m, managed) = op(&node, 2, ActionBody::Grant(tuple("D", "reader", 3)), &[a]);
        node.db
            .receive_relationship_operations(&node.policy, vec![created, admin, managed])
            .await
            .unwrap();
        assert!(reads(&node, 3, "D").await);
        let (_, revoked) = op(&node, 1, ActionBody::Revoke(tuple("D", "admin", 2)), &[a]);
        node.db
            .receive_relationship_operations(&node.policy, vec![revoked])
            .await
            .unwrap();
        assert_eq!(state_of(&node, &m).await, OperationState::Void);
        assert!(!reads(&node, 3, "D").await);
        assert!(!reads(&node, 2, "D").await);
    })
    .unwrap()
}

#[test]
fn blocks_signed_by_two_keys_are_refused_and_nothing_is_stored() {
    workers::block_on(async {
        let node = node().await;
        let (_, mut created) = op(&node, 1, create(&node, "D"), &[]);
        let (_, other) = op(&node, 2, create(&node, "D"), &[]);
        created.document = other.document;
        let error = node
            .db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("is refused"), "{error}");
        assert!(states(&node).await.is_empty());
    })
    .unwrap()
}

#[test]
fn an_operation_signed_by_another_than_its_author_is_refused() {
    workers::block_on(async {
        let node = node().await;
        let signer = Signer::from_config(key(2).0).unwrap();
        let body = OperationBody {
            policy: node.policy.clone(),
            author: did(1),
            action: create(&node, "D"),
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
        let error = node
            .db
            .receive_relationship_operations(
                &node.policy,
                vec![OperationBlocks { block, document }],
            )
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("who is not its author"),
            "{error}"
        );
    })
    .unwrap()
}

#[test]
fn a_node_does_not_build_on_an_operation_it_refused() {
    workers::block_on(async {
        let node = node().await;
        let (c, created) = op(&node, 1, create(&node, "D"), &[]);
        let (x, intruder) = op(&node, 3, ActionBody::Grant(tuple("D", "reader", 3)), &[c]);
        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![created, intruder])
            .await
            .unwrap();
        assert_eq!(received.refused, [x]);
        assert_eq!(
            node.db.relationship_heads(&node.policy).await.unwrap(),
            [c],
            "the refused operation is held but not built on"
        );
    })
    .unwrap()
}
