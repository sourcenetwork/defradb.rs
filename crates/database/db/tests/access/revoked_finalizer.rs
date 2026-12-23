//! A finalizer revoked. The owner makes key 2 a writer (gw) and key 3 a
//! finalizer (gf), then revokes key 2's write (rw) and key 3's finalize (rf).
//! Key 2's block b1 pins gw. Key 3 stamps b1 twice: `old` from before the
//! revocation, pinning gf, and `new` after it, pinning rf. The owner stamps
//! b1 beside `old`, pinning both revocations. `old` counts on its pin, and
//! keeps b1, whatever stamp the owner adds; `new` is no stamp.

use cid::Cid;
use db::access::relationships::{ActionBody, OperationBlocks, SubjectBody, TupleBody};
use serde_json::{json, Value};

use super::documents::{owned_document, peer_on_policy, Peer};
use super::finalize::refused_as;
use super::policy_store::signed_by;
use super::regrant::{merge, shown};
use super::relationships::{did, op};

const POLICY: &str = r#"
name: finalizers
resources:
  - name: doc
    relations:
      - name: writer
        types: [actor]
      - name: finalizer
        types: [actor]
    permissions:
      - name: read
        expr: writer + finalizer
      - name: share
        expr: writer + finalizer
      - name: decrypt
        expr: writer + finalizer
      - name: update
        expr: writer
      - name: finalize
        expr: finalizer
      - name: delete
"#;

const OWNER: u8 = 1;
const WRITER: u8 = 2;
const FINALIZER: u8 = 3;

async fn finalizer_peer() -> Peer {
    peer_on_policy(
        POLICY,
        r#"type Users @policy(id: "{policy}", resource: "doc") { name: String }"#,
    )
    .await
}

fn tuple(doc: &str, relation: &str, byte: u8) -> TupleBody {
    TupleBody {
        object: doc.to_owned(),
        relation: relation.to_owned(),
        subject: SubjectBody::Actor(did(byte)),
    }
}

/// The operations of the history, built once; every node gets the same
/// bytes. gw and rw arrive with the document; the rest as each order says.
struct History {
    doc: String,
    first: Cid,
    gw: (Cid, OperationBlocks),
    rw: (Cid, OperationBlocks),
    gf: (Cid, OperationBlocks),
    rf: (Cid, OperationBlocks),
}

async fn history(peer: &Peer) -> History {
    let (first, c, doc) = owned_document(peer).await;
    let node = &peer.node;
    let gw = op(
        node,
        OWNER,
        ActionBody::Grant(tuple(&doc, "writer", WRITER)),
        &[c],
    );
    let rw = op(
        node,
        OWNER,
        ActionBody::Revoke(tuple(&doc, "writer", WRITER)),
        &[gw.0],
    );
    let gf = op(
        node,
        OWNER,
        ActionBody::Grant(tuple(&doc, "finalizer", FINALIZER)),
        &[gw.0],
    );
    let rf = op(
        node,
        OWNER,
        ActionBody::Revoke(tuple(&doc, "finalizer", FINALIZER)),
        &[gf.0],
    );
    let history = History {
        doc,
        first,
        gw,
        rw,
        gf,
        rf,
    };
    receive(peer, &history.gw).await;
    receive(peer, &history.rw).await;
    history
}

async fn receive(peer: &Peer, operation: &(Cid, OperationBlocks)) {
    let node = &peer.node;
    let received = node
        .db
        .receive_relationship_operations(&node.policy, vec![operation.1.clone()])
        .await
        .unwrap();
    peer.handler
        .release_access(&received.stored, &[], &[])
        .await;
}

async fn writers_block(peer: &Peer, h: &History) -> (Cid, Vec<u8>) {
    peer.block(WRITER, "by the writer", 2, &[h.first], Some(&[h.gw.0]))
        .await
}

/// The finalizer's stamp on b1 from before its revocation.
async fn old_stamp(peer: &Peer, h: &History, b1: &Cid) -> (Cid, Vec<u8>) {
    peer.empty_block(FINALIZER, 3, &[*b1], &[h.gf.0]).await
}

/// The finalizer's empty block on b1 after its revocation: no stamp.
async fn new_stamp(peer: &Peer, h: &History, b1: &Cid) -> (Cid, Vec<u8>) {
    peer.empty_block(FINALIZER, 3, &[*b1], &[h.rf.0]).await
}

/// The owner's stamp on b1, beside `old`, having seen both revocations.
async fn owners_stamp(peer: &Peer, h: &History, b1: &Cid) -> (Cid, Vec<u8>) {
    peer.empty_block(OWNER, 3, &[*b1], &[h.rf.0, h.rw.0]).await
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    Gf,
    Rf,
    B1,
    Old,
    New,
    Owner,
}

const ALL: [Arrival; 6] = [
    Arrival::Gf,
    Arrival::Rf,
    Arrival::B1,
    Arrival::Old,
    Arrival::New,
    Arrival::Owner,
];

/// A fresh node once `arrivals` came in that order, judging what is owed
/// after each when `eager`, and in any case at the end.
async fn fed(h: &History, arrivals: &[Arrival], eager: bool) -> Peer {
    let peer = finalizer_peer().await;
    history(&peer).await;
    for &arrival in arrivals {
        arrive(&peer, h, arrival).await;
        if eager {
            peer.node.db.drain_document_judgements().await.unwrap();
        }
    }
    peer.node.db.drain_document_judgements().await.unwrap();
    settle(&peer, h, arrivals).await;
    peer.node.db.drain_document_judgements().await.unwrap();
    peer
}

/// Wait until every block that arrived is stored or held back. A release
/// re-drives what it frees, but a re-drive another task started (after a
/// judgement or a local commit) can take a freed block first and still be
/// merging it when the release returns.
async fn settle(peer: &Peer, h: &History, arrivals: &[Arrival]) {
    let (b1, _) = writers_block(peer, h).await;
    let mut sent = Vec::new();
    for arrival in arrivals {
        match arrival {
            Arrival::Gf | Arrival::Rf => {}
            Arrival::B1 => sent.push(b1),
            Arrival::Old => sent.push(old_stamp(peer, h, &b1).await.0),
            Arrival::New => sent.push(new_stamp(peer, h, &b1).await.0),
            Arrival::Owner => sent.push(owners_stamp(peer, h, &b1).await.0),
        }
    }
    workers::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let mut known = Vec::new();
            for cid in &sent {
                let stored = peer.state(&h.doc, cid).await.is_some();
                let held = peer
                    .handler
                    .held_back()
                    .await
                    .iter()
                    .any(|held| held.cid == cid.to_string());
                known.push(stored || held);
            }
            if known.iter().all(|known| *known) {
                return;
            }
            workers::sleep(std::time::Duration::from_millis(5))
                .unwrap()
                .await;
        }
    })
    .await
    .expect("a re-driven block never landed");
}

async fn after(h: &History, arrivals: &[Arrival], eager: bool) -> Value {
    let peer = fed(h, arrivals, eager).await;
    shown(&peer, &h.doc).await
}

/// One arrival on `peer`; a stamp's sync carries the block beneath it.
async fn arrive(peer: &Peer, h: &History, arrival: Arrival) {
    let (b1, b1_bytes) = writers_block(peer, h).await;
    let (cid, bytes, byte) = match arrival {
        Arrival::Gf => return receive(peer, &h.gf).await,
        Arrival::Rf => return receive(peer, &h.rf).await,
        Arrival::B1 => (b1, b1_bytes, WRITER),
        Arrival::Old => {
            let (cid, bytes) = old_stamp(peer, h, &b1).await;
            (cid, bytes, FINALIZER)
        }
        Arrival::New => {
            let (cid, bytes) = new_stamp(peer, h, &b1).await;
            (cid, bytes, FINALIZER)
        }
        Arrival::Owner => {
            let (cid, bytes) = owners_stamp(peer, h, &b1).await;
            (cid, bytes, OWNER)
        }
    };
    merge(peer, &cid, &bytes, &h.doc, byte).await;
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

/// Once the node holds the revocation, `finalize` by the revoked finalizer
/// is refused and writes nothing; before it, the same call stamps.
#[test]
#[mantra_macros::req_test("defra.acp.documents.finalize_revoked")]
fn a_revoked_finalizer_is_refused_once_the_node_holds_the_revocation() {
    workers::block_on(async {
        let peer = finalizer_peer().await;
        let h = history(&peer).await;
        receive(&peer, &h.gf).await;
        let node = &peer.node;
        let stamp = node
            .db
            .finalize_document(&signed_by(FINALIZER), "Users", &h.doc)
            .await
            .unwrap();
        assert_eq!(peer.heads(&h.doc).await, vec![stamp]);

        receive(&peer, &h.rf).await;
        node.db.drain_document_judgements().await.unwrap();
        let error = node
            .db
            .finalize_document(&signed_by(FINALIZER), "Users", &h.doc)
            .await
            .unwrap_err();
        refused_as(&error, &h.doc, FINALIZER);
        assert_eq!(peer.heads(&h.doc).await, vec![stamp], "nothing written");
    })
    .unwrap()
}

/// With everything held, the old stamp counts and keeps the revoked
/// writer's block, beside the owner's stamp that saw both revocations; the
/// new one is refused. A later stamp by the owner on every head changes
/// none of it.
#[test]
#[mantra_macros::req_test("defra.acp.documents.finalize_revoked")]
fn a_stamp_from_before_the_revocation_keeps_counting_beside_the_owners() {
    workers::block_on(async {
        let peer = finalizer_peer().await;
        let h = history(&peer).await;
        let shown = after(&h, &ALL, false).await;
        let (b1, _) = writers_block(&peer, &h).await;
        let (old, _) = old_stamp(&peer, &h, &b1).await;
        let (new, _) = new_stamp(&peer, &h, &b1).await;
        let (owner, _) = owners_stamp(&peer, &h, &b1).await;
        let block = |cid: &Cid| {
            shown["blocks"]
                .as_array()
                .unwrap()
                .iter()
                .find(|b| b[0] == json!(cid.to_string()))
                .cloned()
                .unwrap()
        };
        assert_eq!(
            block(&b1),
            json!([b1.to_string(), "valid", false]),
            "{shown:#}"
        );
        assert_eq!(
            block(&old),
            json!([old.to_string(), "void", true]),
            "a stamp that counts; its author writes no data: {shown:#}"
        );
        assert_eq!(
            block(&new),
            json!([new.to_string(), "refused", false]),
            "{shown:#}"
        );
        assert_eq!(
            block(&owner),
            json!([owner.to_string(), "valid", true]),
            "{shown:#}"
        );
        assert_eq!(shown["text"], json!("by the writer"), "{shown:#}");
        assert_eq!(shown["held back"], json!([]), "{shown:#}");

        let peer = fed(&h, &ALL, false).await;
        let later = peer
            .node
            .db
            .finalize_document(&signed_by(OWNER), "Users", &h.doc)
            .await
            .unwrap();
        peer.node.db.drain_document_judgements().await.unwrap();
        assert_eq!(peer.heads(&h.doc).await, vec![later]);
        assert_eq!(peer.state(&h.doc, &old).await.as_deref(), Some("void"));
        let stamps = peer
            .node
            .db
            .explain_document(&peer.node.policy, &h.doc)
            .await
            .unwrap();
        let old_block = stamps
            .blocks
            .iter()
            .find(|b| b.cid == old.to_string())
            .unwrap();
        assert!(old_block.stamp, "still a stamp under the owner's");
        assert_eq!(peer.state(&h.doc, &b1).await.as_deref(), Some("valid"));
        assert_eq!(peer.name(&h.doc).await.as_deref(), Some("by the writer"));
    })
    .unwrap()
}

/// Every order of the finalizer's grant and revocation, the writer's block
/// and the three empty blocks on it, judging owed work after each or only
/// at the end, shows what a node that took everything in at once shows.
#[test]
#[mantra_macros::req_test("defra.acp.documents.finalize_revoked")]
#[mantra_macros::req_test("defra.acp.documents.order")]
fn every_arrival_order_of_a_revoked_finalizer_gives_one_state() {
    workers::block_on(async {
        let scratch = finalizer_peer().await;
        let h = history(&scratch).await;
        let at_once = after(&h, &ALL, false).await;
        assert_eq!(at_once["text"], json!("by the writer"), "{at_once:#}");
        for order in permutations(&ALL) {
            for eager in [false, true] {
                let shown = after(&h, &order, eager).await;
                assert_eq!(shown, at_once, "{order:?}, eager: {eager}");
            }
        }
    })
    .unwrap()
}
