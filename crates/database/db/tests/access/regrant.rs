//! A writer revoked and granted again. The owner makes key 2 an admin (g1),
//! key 2 writes b1 pinning g1, the owner revokes key 2 (r1) and, having seen
//! the revocation, makes key 2 an admin again (g2). A node that holds g2
//! before b1 counts b1 on arrival; one that judged b1 void before g2 arrived
//! must judge it again when g2 is stored, so both read the same document.

use cid::Cid;
use db::access::relationships::{ActionBody, OperationBlocks, SubjectBody, TupleBody};
use defra_core::merge::MergeOutcome;
use defra_core::RequestContext;
use serde_json::{json, Value};

use super::documents::{admin, owned_document, peer, Peer};
use super::relationships::{did, op, Node};

/// The operations of the history, built once; every node gets the same
/// bytes.
struct History {
    doc: String,
    first: Cid,
    g1: (Cid, OperationBlocks),
    r1: (Cid, OperationBlocks),
    g2: (Cid, OperationBlocks),
}

async fn history(peer: &Peer) -> History {
    let (first, c, doc) = owned_document(peer).await;
    let node = &peer.node;
    let g1 = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
    let r1 = op(node, 1, ActionBody::Revoke(admin(&doc, 2)), &[g1.0]);
    let g2 = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[r1.0]);
    History {
        doc,
        first,
        g1,
        r1,
        g2,
    }
}

/// Store `operation` as a peer sends it, and release what waited on it.
async fn receive(peer: &Peer, operation: &(Cid, OperationBlocks)) -> Vec<Cid> {
    let node = &peer.node;
    let received = node
        .db
        .receive_relationship_operations(&node.policy, vec![operation.1.clone()])
        .await
        .unwrap();
    peer.handler
        .release_access(&received.stored, &[], &[])
        .await;
    received.stored
}

/// The writer's block b1 on the first block, pinning g1.
async fn writers_block(peer: &Peer, history: &History) -> (Cid, Vec<u8>) {
    peer.block(
        2,
        "by the writer",
        2,
        &[history.first],
        Some(&[history.g1.0]),
    )
    .await
}

/// The owner's stamp on b1, pinning r1: it does not vouch for b1, whose
/// writer is revoked in what it pins.
async fn owners_stamp(peer: &Peer, history: &History, b1: &Cid) -> (Cid, Vec<u8>) {
    peer.empty_block(1, 3, &[*b1], &[history.r1.0]).await
}

pub(super) async fn merge(peer: &Peer, cid: &Cid, bytes: &[u8], doc: &str, byte: u8) {
    match peer.merge(cid, bytes, doc, byte).await {
        MergeOutcome::Skipped { .. } => {}
        merged => assert!(merged.is_merged(), "{merged:?}"),
    }
}

/// What a node shows of the log and the document.
pub(super) async fn shown(peer: &Peer, doc: &str) -> Value {
    let node = &peer.node;
    let ambient = RequestContext::default();
    let mut operations: Vec<Value> = node
        .db
        .relationship_operations_as(&ambient, &node.policy)
        .await
        .unwrap()
        .into_iter()
        .map(|info| json!([info.cid, info.state, info.is_final]))
        .collect();
    operations.sort_by_key(|one| one.to_string());
    let mut blocks: Vec<Value> = node
        .db
        .explain_document(&node.policy, doc)
        .await
        .unwrap()
        .blocks
        .iter()
        .map(|block| json!([block.cid, block.state, block.stamp]))
        .collect();
    blocks.sort_by_key(|one| one.to_string());
    let held: Vec<String> = peer
        .handler
        .held_back()
        .await
        .into_iter()
        .map(|held| held.cid)
        .collect();
    json!({
        "operations": operations,
        "blocks": blocks,
        "heads": peer.heads(doc).await,
        "held back": held,
        "text": peer.name(doc).await,
    })
}

/// A node that held g2 before b1 and one that judged b1 void before g2
/// arrived count b1 alike once g2's owed judgement ran: same verdicts,
/// same text.
#[test]
#[mantra_macros::req_test("defra.acp.documents.judged_again")]
fn a_regrant_learnt_after_the_block_makes_the_node_judge_it_again() {
    workers::block_on(async {
        let early = peer().await;
        let h = history(&early).await;
        for operation in [&h.g1, &h.r1, &h.g2] {
            receive(&early, operation).await;
        }
        let (b1, bytes) = writers_block(&early, &h).await;
        merge(&early, &b1, &bytes, &h.doc, 2).await;
        early.node.db.drain_document_judgements().await.unwrap();
        assert_eq!(early.state(&h.doc, &b1).await.as_deref(), Some("valid"));
        assert_eq!(early.name(&h.doc).await.as_deref(), Some("by the writer"));

        let late = peer().await;
        history(&late).await;
        for operation in [&h.g1, &h.r1] {
            receive(&late, operation).await;
        }
        let (b1, bytes) = writers_block(&late, &h).await;
        merge(&late, &b1, &bytes, &h.doc, 2).await;
        late.node.db.drain_document_judgements().await.unwrap();
        assert_eq!(late.state(&h.doc, &b1).await.as_deref(), Some("void"));
        assert_eq!(late.name(&h.doc).await.as_deref(), Some("created"));

        receive(&late, &h.g2).await;
        assert_eq!(
            late.node
                .db
                .documents_owed_judgement("Users")
                .await
                .unwrap(),
            1,
            "the re-grant owes the document a judgement"
        );
        late.node.db.drain_document_judgements().await.unwrap();
        assert_eq!(late.state(&h.doc, &b1).await.as_deref(), Some("valid"));
        assert_eq!(late.name(&h.doc).await.as_deref(), Some("by the writer"));
        assert_eq!(shown(&late, &h.doc).await, shown(&early, &h.doc).await);
    })
    .unwrap()
}

/// What a node takes in after the document, in some order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    G1,
    R1,
    G2,
    /// The writer's block.
    B1,
    /// The owner's stamp on the writer's block, which a sync carries with
    /// the block beneath it.
    Stamp,
}

const ALL: [Arrival; 5] = [
    Arrival::G1,
    Arrival::R1,
    Arrival::G2,
    Arrival::B1,
    Arrival::Stamp,
];

/// What a fresh node shows once `arrivals` came in that order, judging what
/// is owed after each when `eager`, and in any case at the end.
async fn after(h: &History, arrivals: &[Arrival], eager: bool) -> Value {
    let peer = peer().await;
    history(&peer).await;
    for arrival in arrivals {
        match arrival {
            Arrival::G1 => drop(receive(&peer, &h.g1).await),
            Arrival::R1 => drop(receive(&peer, &h.r1).await),
            Arrival::G2 => drop(receive(&peer, &h.g2).await),
            Arrival::B1 => {
                let (b1, bytes) = writers_block(&peer, h).await;
                merge(&peer, &b1, &bytes, &h.doc, 2).await;
            }
            Arrival::Stamp => {
                let (b1, _) = writers_block(&peer, h).await;
                let (stamp, bytes) = owners_stamp(&peer, h, &b1).await;
                merge(&peer, &stamp, &bytes, &h.doc, 1).await;
            }
        }
        if eager {
            peer.node.db.drain_document_judgements().await.unwrap();
        }
    }
    peer.node.db.drain_document_judgements().await.unwrap();
    shown(&peer, &h.doc).await
}

fn permutations(items: &[Arrival]) -> Vec<Vec<Arrival>> {
    if items.len() <= 1 {
        return vec![items.to_vec()];
    }
    let mut all = Vec::new();
    for (at, item) in items.iter().enumerate() {
        let mut rest = items.to_vec();
        rest.remove(at);
        for mut tail in permutations(&rest) {
            tail.insert(0, *item);
            all.push(tail);
        }
    }
    all
}

/// Every order of the grant, the revocation, the re-grant, the writer's
/// block and the owner's stamp on it, judging owed work after each or only
/// at the end, shows what a node that took everything in at once shows: the
/// writer's block counts, the stamp counts and is the one head, and the
/// document reads the writer's text.
#[test]
#[mantra_macros::req_test("defra.acp.documents.judged_again")]
#[mantra_macros::req_test("defra.acp.documents.order")]
fn every_arrival_order_of_a_regrant_gives_one_state() {
    workers::block_on(async {
        let scratch = peer().await;
        let h = history(&scratch).await;
        let at_once = after(&h, &ALL, false).await;
        assert_eq!(at_once["text"], json!("by the writer"), "{at_once:#}");
        assert_eq!(at_once["held back"], json!([]), "{at_once:#}");
        let states: Vec<&Value> = at_once["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|block| &block[1])
            .collect();
        assert_eq!(states, [&json!("valid"); 3], "{at_once:#}");
        assert_eq!(at_once["heads"].as_array().unwrap().len(), 1, "{at_once:#}");
        for order in permutations(&ALL) {
            for eager in [false, true] {
                let shown = after(&h, &order, eager).await;
                assert_eq!(shown, at_once, "{order:?}, eager: {eager}");
            }
        }
    })
    .unwrap()
}

/// A re-grant that waited for its past is stored when the last of it
/// arrives, an operation on another document that owes this one nothing:
/// the re-grant released then owes the document its judgement.
#[test]
#[mantra_macros::req_test("defra.acp.documents.judged_again")]
fn a_regrant_released_from_waiting_makes_the_node_judge_the_block_again() {
    workers::block_on(async {
        let peer = peer().await;
        let h = history(&peer).await;
        let node = &peer.node;
        let other = super::relationships::document(node, 1, 7).await;
        let c2 = op(node, 1, super::relationships::create(node, &other), &[]);
        let x = op(
            node,
            1,
            ActionBody::Grant(super::relationships::tuple(&other, "reader", 5)),
            &[c2.0],
        );
        let g2 = op(node, 1, ActionBody::Grant(admin(&h.doc, 2)), &[h.r1.0, x.0]);
        for operation in [&h.g1, &h.r1, &c2] {
            receive(&peer, operation).await;
        }
        let (b1, bytes) = writers_block(&peer, &h).await;
        merge(&peer, &b1, &bytes, &h.doc, 2).await;
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(peer.state(&h.doc, &b1).await.as_deref(), Some("void"));

        assert!(receive(&peer, &g2).await.is_empty(), "the re-grant waits");
        let stored = receive(&peer, &x).await;
        assert_eq!(stored, [x.0, g2.0], "the re-grant is released");
        assert_eq!(
            node.db.documents_owed_judgement("Users").await.unwrap(),
            1,
            "the released re-grant owes the document a judgement"
        );
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(peer.state(&h.doc, &b1).await.as_deref(), Some("valid"));
        assert_eq!(peer.name(&h.doc).await.as_deref(), Some("by the writer"));
    })
    .unwrap()
}

/// A plain grant on a document owes that document a judgement and no other
/// document of the policy the node holds blocks of.
#[test]
#[mantra_macros::req_test("defra.acp.documents.judged_again")]
fn a_plain_grant_owes_only_the_document_it_names() {
    workers::block_on(async {
        let peer = peer().await;
        let (_, c, doc) = owned_document(&peer).await;
        let node = &peer.node;
        let (other_first, other_bytes) = peer.block(1, "another", 1, &[], None).await;
        let other = db::block::builder::derive_doc_id(&other_first);
        merge(&peer, &other_first, &other_bytes, &other, 1).await;
        receive(
            &peer,
            &op(node, 1, super::relationships::create(node, &other), &[c]),
        )
        .await;
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(node.db.documents_owed_judgement("Users").await.unwrap(), 0);

        let (g, granted) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
        receive(&peer, &(g, granted)).await;
        assert_eq!(
            node.db.documents_owed_judgement("Users").await.unwrap(),
            1,
            "only the document the grant names is owed a judgement"
        );
    })
    .unwrap()
}

const GROUPS: &str = r#"
name: groups
resources:
  - name: group
    relations:
      - name: member
        types: [actor]
    permissions:
      - name: read
        expr: member
      - name: share
        expr: member
      - name: decrypt
        expr: member
      - name: finalize
      - name: update
      - name: delete
  - name: doc
    relations:
      - name: writer
        types: [actor, group->member]
    permissions:
      - name: read
        expr: writer
      - name: share
        expr: writer
      - name: decrypt
        expr: writer
      - name: finalize
      - name: update
        expr: writer
      - name: delete
"#;

/// A node whose policy lets a group's members write `Users` documents.
async fn group_peer() -> Peer {
    super::documents::peer_on_policy(
        GROUPS,
        r#"
        type Users @policy(id: "{policy}", resource: "doc") { name: String }
        type Groups @policy(id: "{policy}", resource: "group") { name: String }
        "#,
    )
    .await
}

/// The owner's group: its first block, as a peer sends it with its create,
/// and the create.
async fn group(node: &Node) -> (String, (Cid, OperationBlocks)) {
    let group = super::relationships::document_in(node, "Groups", 1, 11).await;
    let collection = node
        .db
        .get_collection("Groups")
        .unwrap()
        .unwrap()
        .collection_id()
        .to_owned();
    let create = op(
        node,
        1,
        ActionBody::Create(db::access::relationships::CreateBody {
            object: group.clone(),
            collection,
            links: vec![],
        }),
        &[],
    );
    (group, create)
}

fn member(group: &str, byte: u8) -> TupleBody {
    TupleBody {
        object: group.to_owned(),
        relation: "member".to_owned(),
        subject: SubjectBody::Actor(did(byte)),
    }
}

/// The document takes writers from the group; the owner makes key 2 a
/// member (m1), key 2 writes b1 pinning m1, the owner takes key 2 out (r1)
/// and puts it back (m2). The membership names the group, not the
/// document, yet the node that judged b1 void before m2 arrived judges the
/// document again and reads b1 as one that held m2 first.
#[test]
#[mantra_macros::req_test("defra.acp.documents.judged_again")]
fn a_group_membership_regrant_judges_the_documents_that_take_members_from_the_group() {
    workers::block_on(async {
        let mut shown_by = Vec::new();
        for late in [false, true] {
            let peer = group_peer().await;
            let node = &peer.node;
            let (first, c, doc) = owned_document(&peer).await;
            let (group, group_create) = group(node).await;
            let writers = op(
                node,
                1,
                ActionBody::Grant(TupleBody {
                    object: doc.clone(),
                    relation: "writer".to_owned(),
                    subject: SubjectBody::Userset {
                        object: group.clone(),
                        relation: "member".to_owned(),
                    },
                }),
                &[c, group_create.0],
            );
            let m1 = op(node, 1, ActionBody::Grant(member(&group, 2)), &[writers.0]);
            let r1 = op(node, 1, ActionBody::Revoke(member(&group, 2)), &[m1.0]);
            let m2 = op(node, 1, ActionBody::Grant(member(&group, 2)), &[r1.0]);
            for operation in [&group_create, &writers, &m1, &r1] {
                receive(&peer, operation).await;
            }
            if !late {
                receive(&peer, &m2).await;
            }
            let (b1, bytes) = peer
                .block(2, "by a member", 2, &[first], Some(&[m1.0]))
                .await;
            merge(&peer, &b1, &bytes, &doc, 2).await;
            node.db.drain_document_judgements().await.unwrap();
            if late {
                assert_eq!(peer.state(&doc, &b1).await.as_deref(), Some("void"));
                receive(&peer, &m2).await;
                assert_eq!(
                    node.db.documents_owed_judgement("Users").await.unwrap(),
                    1,
                    "the membership owes the document that takes the group's members"
                );
                node.db.drain_document_judgements().await.unwrap();
            }
            assert_eq!(peer.state(&doc, &b1).await.as_deref(), Some("valid"));
            assert_eq!(peer.name(&doc).await.as_deref(), Some("by a member"));
            shown_by.push(shown(&peer, &doc).await);
        }
        assert_eq!(shown_by[0], shown_by[1]);
    })
    .unwrap()
}
