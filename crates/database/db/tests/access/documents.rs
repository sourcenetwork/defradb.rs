//! Blocks of a document under a policy, received as a peer would send them
//! and judged through the merge path: refused, stored valid or void, and the
//! document's state following the blocks that count when the log changes.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use db::access::relationships::{ActionBody, CreateBody, SubjectBody, TupleBody};
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{Block, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload};
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use document::{DocID, NormalValue};
use storage::RegolithStore;

use super::policy_store::key;
use super::relationships::{did, node, node_with, op, state_of, Node};

type Handler = DbMergeHandler<RegolithStore, DefraBlockstore<RegolithStore>>;

pub(super) struct Peer {
    pub(super) node: Node,
    pub(super) handler: Arc<Handler>,
    blockstore: Arc<DefraBlockstore<RegolithStore>>,
    version: String,
    forwarded: Arc<Forwarded>,
}

/// Stands in for the replication layer: told of each composite a re-drive
/// merged.
#[derive(Default)]
struct Forwarded {
    cids: kovan::Atom<Vec<Cid>>,
    changed: regolith::sync::Notify,
}

#[async_trait::async_trait]
impl db::merge::governance::RedrivenMergeSink for Forwarded {
    async fn forward(&self, merged: db::merge::governance::RedrivenMerge) {
        self.cids.rcu(|cids| {
            let mut next = cids.clone();
            next.push(merged.cid);
            next
        });
        self.changed.notify_one();
    }
}

pub(super) async fn peer() -> Peer {
    peer_on(node().await)
}

/// A node that stamps every document it finalizes when it receives blocks
/// for one: its identity is key 9's.
pub(super) async fn authority() -> Peer {
    let identity = identity::RawIdentity::from_bytes(crypto::KeyType::Secp256k1, &[9; 32]).unwrap();
    peer_on(
        node_with(
            db::DbOptions::default()
                .with_auto_finalize(true)
                .with_node_identity(identity),
        )
        .await,
    )
}

/// [`authority`], publishing its events on `bus`.
pub(super) async fn authority_announcing(bus: Arc<dyn events::Bus>) -> Peer {
    let identity = identity::RawIdentity::from_bytes(crypto::KeyType::Secp256k1, &[9; 32]).unwrap();
    peer_on(
        super::relationships::node_announcing(
            db::DbOptions::default()
                .with_auto_finalize(true)
                .with_node_identity(identity),
            r#"type Users @policy(id: "{policy}", resource: "doc") { name: String }"#,
            Some(bus),
        )
        .await,
    )
}

/// [`peer`], publishing its events on `bus`.
pub(super) async fn peer_announcing(bus: Arc<dyn events::Bus>) -> Peer {
    peer_on(
        super::relationships::node_announcing(
            db::DbOptions::default(),
            r#"type Users @policy(id: "{policy}", resource: "doc") { name: String }"#,
            Some(bus),
        )
        .await,
    )
}

/// A peer under the policy `policy`, defining `sdl`, where `{policy}`
/// stands for the policy's ID; its collection is the first `sdl` defines.
pub(super) async fn peer_on_policy(policy: &str, sdl: &str) -> Peer {
    peer_on(super::relationships::node_on_policy(db::DbOptions::default(), policy, sdl, None).await)
}

fn peer_on(node: Node) -> Peer {
    let store = node.store.clone();
    let blockstore = Arc::new(DefraBlockstore::new(store, false));
    let version = node
        .db
        .get_collection("Users")
        .unwrap()
        .unwrap()
        .version_id()
        .to_owned();
    let handler = Arc::new(DbMergeHandler::new(node.db.clone(), blockstore.clone()));
    handler.install_local_commit_release();
    let forwarded = Arc::new(Forwarded::default());
    handler.set_redriven_merge_sink(forwarded.clone());
    Peer {
        handler,
        node,
        blockstore,
        version,
        forwarded,
    }
}

fn cbor(value: &str) -> Vec<u8> {
    let mut bytes = Vec::new();
    ciborium::into_writer(&NormalValue::String(value.into()), &mut bytes).unwrap();
    bytes
}

impl Peer {
    async fn put(&self, block: &Block) -> (Cid, Vec<u8>) {
        let bytes = block.to_dag_cbor().unwrap();
        let cid = block.generate_cid().unwrap();
        self.blockstore.put(&cid, &bytes).await.unwrap();
        (cid, bytes)
    }

    /// A composite by the holder of key `byte` setting `name` to `value`,
    /// on `heads`, pinning `pin`; its CID and bytes.
    pub(super) async fn block(
        &self,
        byte: u8,
        value: &str,
        priority: u64,
        heads: &[Cid],
        pin: Option<&[Cid]>,
    ) -> (Cid, Vec<u8>) {
        self.block_attesting(byte, None, value, priority, heads, pin)
            .await
    }

    /// [`Self::block`], naming the holder of key `attested` as its author
    /// when given: a block the holder of key `byte` attests for them.
    pub(super) async fn block_attesting(
        &self,
        byte: u8,
        attested: Option<u8>,
        value: &str,
        priority: u64,
        heads: &[Cid],
        pin: Option<&[Cid]>,
    ) -> (Cid, Vec<u8>) {
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".to_owned(),
                priority,
                collection_version_id: self.version.clone(),
                data: cbor(value),
            }),
            vec![],
            vec![],
        );
        let (field_cid, _) = self.put(&field).await;
        let mut composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: self.version.clone(),
                priority,
                status: 1,
            }),
            heads.to_vec(),
            vec![DAGLink::new("name", field_cid)],
        );
        composite.pin = pin.map(|pin| pin.iter().map(ToString::to_string).collect());
        composite.attested = attested.map(did);
        let (sig_cid, sig) = db::block::builder::compute_signature(&composite, &key(byte).0)
            .unwrap()
            .unwrap();
        self.blockstore.put(&sig_cid, &sig).await.unwrap();
        composite.signature = Some(sig_cid);
        self.put(&composite).await
    }

    /// An empty composite by the holder of key `byte` on `heads`, pinning
    /// `pin`: a stamp, when its author finalizes the document.
    pub(super) async fn empty_block(
        &self,
        byte: u8,
        priority: u64,
        heads: &[Cid],
        pin: &[Cid],
    ) -> (Cid, Vec<u8>) {
        let mut composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: self.version.clone(),
                priority,
                status: 1,
            }),
            heads.to_vec(),
            vec![],
        );
        composite.pin = Some(pin.iter().map(ToString::to_string).collect());
        let (sig_cid, sig) = db::block::builder::compute_signature(&composite, &key(byte).0)
            .unwrap()
            .unwrap();
        self.blockstore.put(&sig_cid, &sig).await.unwrap();
        composite.signature = Some(sig_cid);
        self.put(&composite).await
    }

    /// Wait until a re-drive merged `cid`.
    pub(super) async fn merged_later(&self, cid: &Cid) {
        workers::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let changed = self.forwarded.changed.notified();
                if self.forwarded.cids.load_clone().contains(cid) {
                    return;
                }
                changed.await;
            }
        })
        .await
        .expect("the waiting block was never merged");
    }

    /// The document's composite heads.
    pub(super) async fn heads(&self, doc_id: &str) -> Vec<Cid> {
        let txn = self.node.db.new_txn(true).await.unwrap();
        let doc = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), doc_id)
            .await
            .unwrap()
            .unwrap();
        let held =
            db::block::builder::DocHeadsSnapshot::load(&txn.headstore().unwrap(), doc.doc_short_id)
                .await
                .unwrap();
        txn.force_discard().unwrap();
        held.field_heads("C")
    }

    pub(super) async fn merge(
        &self,
        cid: &Cid,
        bytes: &[u8],
        doc_id: &str,
        byte: u8,
    ) -> MergeOutcome {
        let author = did(byte);
        let collection = self.node.collection.clone();
        self.handler
            .handle_block(
                cid,
                bytes,
                BlockMetadata::normal(doc_id, &collection, &author, Some("peer"), false),
            )
            .await
            .unwrap()
    }

    /// The state `explain_document` gives the block `cid` of `doc_id`:
    /// `None` when the node holds no record of it.
    pub(super) async fn state(&self, doc_id: &str, cid: &Cid) -> Option<String> {
        self.node
            .db
            .explain_document(&self.node.policy, doc_id)
            .await
            .unwrap()
            .blocks
            .into_iter()
            .find(|block| block.cid == cid.to_string())
            .map(|block| block.state.to_owned())
    }

    /// What the node sends a peer as the heads of `doc_id`.
    pub(super) async fn sent_heads(&self, doc_id: &str) -> Vec<Cid> {
        db::merge::load_document_head_blocks(&self.node.db, doc_id)
            .await
            .unwrap()
            .into_iter()
            .map(|(cid, _)| cid)
            .collect()
    }

    /// The parents of the block `cid`, as the node stores it.
    pub(super) async fn parents_of(&self, cid: &Cid) -> Vec<Cid> {
        let bytes = self.blockstore.get(cid).await.unwrap().unwrap();
        Block::from_dag_cbor(&bytes)
            .unwrap()
            .heads
            .unwrap_or_default()
    }

    /// The heads of the field `field` of `doc_id`.
    pub(super) async fn field_heads(&self, doc_id: &str, field: &str) -> Vec<Cid> {
        let txn = self.node.db.new_txn(true).await.unwrap();
        let doc = db::docid::map::get_doc_ref(&txn.systemstore().unwrap(), doc_id)
            .await
            .unwrap()
            .unwrap();
        let held =
            db::block::builder::DocHeadsSnapshot::load(&txn.headstore().unwrap(), doc.doc_short_id)
                .await
                .unwrap();
        txn.force_discard().unwrap();
        held.field_heads(field)
    }

    /// The field block the composite `cid` links for `field`.
    pub(super) async fn field_block(&self, cid: &Cid, field: &str) -> Cid {
        let bytes = self.blockstore.get(cid).await.unwrap().unwrap();
        Block::from_dag_cbor(&bytes)
            .unwrap()
            .links
            .unwrap_or_default()
            .into_iter()
            .find(|link| link.name == field)
            .unwrap()
            .link
    }

    /// A delete of the document by the holder of key `byte`, on `heads`,
    /// pinning `pin`.
    pub(super) async fn delete_block(
        &self,
        byte: u8,
        priority: u64,
        heads: &[Cid],
        pin: &[Cid],
    ) -> (Cid, Vec<u8>) {
        let mut composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: self.version.clone(),
                priority,
                status: 2,
            }),
            heads.to_vec(),
            vec![],
        );
        composite.pin = Some(pin.iter().map(ToString::to_string).collect());
        let (sig_cid, sig) = db::block::builder::compute_signature(&composite, &key(byte).0)
            .unwrap()
            .unwrap();
        self.blockstore.put(&sig_cid, &sig).await.unwrap();
        composite.signature = Some(sig_cid);
        self.put(&composite).await
    }

    pub(super) async fn name(&self, doc_id: &str) -> Option<String> {
        let collection = self.node.db.get_collection("Users").unwrap().unwrap();
        let txn = self.node.db.new_txn(true).await.unwrap();
        let doc = collection
            .get_by_doc_id(
                &txn.datastore().unwrap(),
                &txn.systemstore().unwrap(),
                &DocID::from_string(doc_id).unwrap(),
            )
            .await
            .unwrap();
        txn.force_discard().unwrap();
        doc.and_then(|doc| match doc.get("name") {
            Some(NormalValue::String(name)) => Some(name.clone()),
            _ => None,
        })
    }
}

pub(super) fn admin(doc: &str, byte: u8) -> TupleBody {
    TupleBody {
        object: doc.to_owned(),
        relation: "admin".to_owned(),
        subject: SubjectBody::Actor(did(byte)),
    }
}

#[test]
fn a_received_block_is_judged_as_a_written_one_and_follows_the_log() {
    workers::block_on(async {
        let peer = peer().await;
        let node = &peer.node;

        // The creator's first block, then its create, which names it.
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
        let early = peer.merge(&first, &first_bytes, &doc, 1).await;
        assert!(early.is_merged(), "{early:?}");
        assert_eq!(peer.name(&doc).await, None, "its create is not held yet");
        node.db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap();
        node.db.drain_document_judgements().await.unwrap();

        let (g, granted) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![granted])
            .await
            .unwrap();

        // An outsider's block is refused and kept apart; the admin's counts.
        let (stranger, stranger_bytes) = peer.block(3, "stranger", 2, &[first], Some(&[g])).await;
        assert!(matches!(
            peer.merge(&stranger, &stranger_bytes, &doc, 3).await,
            MergeOutcome::Skipped { terminal: true, .. }
        ));
        assert_eq!(
            peer.state(&doc, &stranger).await.as_deref(),
            Some("refused")
        );
        let (by_admin, admin_bytes) = peer.block(2, "by admin", 2, &[first], Some(&[g])).await;
        let merged = peer.merge(&by_admin, &admin_bytes, &doc, 2).await;
        assert!(merged.is_merged(), "{merged:?}");
        assert_eq!(peer.name(&doc).await.as_deref(), Some("by admin"));

        // Revoking the admin takes back what no stamp vouched for.
        let (_, revoked) = op(node, 1, ActionBody::Revoke(admin(&doc, 2)), &[g]);
        node.db
            .receive_relationship_operations(&node.policy, vec![revoked])
            .await
            .unwrap();
        assert_eq!(peer.name(&doc).await.as_deref(), Some("by admin"));
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(peer.name(&doc).await.as_deref(), Some("created"));
    })
    .unwrap()
}

/// `explain_document` gives each block the verdict the rules give it now and
/// the one the node keeps: after a revocation is stored and before its owed
/// judgement runs, the admin's block is void by the rules and kept valid, as
/// the read still says; once the judgement runs they agree.
#[test]
#[mantra_macros::req_test("defra.wasm.acp.inspect")]
fn explain_shows_the_kept_verdict_until_the_owed_judgement_runs() {
    workers::block_on(async {
        let peer = peer().await;
        let node = &peer.node;
        let (first, c, doc) = owned_document(&peer).await;
        let (g, granted) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![granted])
            .await
            .unwrap();
        let (by_admin, admin_bytes) = peer.block(2, "by admin", 2, &[first], Some(&[g])).await;
        assert!(peer
            .merge(&by_admin, &admin_bytes, &doc, 2)
            .await
            .is_merged());
        let verdicts = || async {
            let explained = node.db.explain_document(&node.policy, &doc).await.unwrap();
            let block = explained
                .blocks
                .into_iter()
                .find(|block| block.cid == by_admin.to_string())
                .unwrap();
            (block.state, block.kept_state)
        };
        assert_eq!(verdicts().await, ("valid", Some("valid")));

        let (_, revoked) = op(node, 1, ActionBody::Revoke(admin(&doc, 2)), &[g]);
        node.db
            .receive_relationship_operations(&node.policy, vec![revoked])
            .await
            .unwrap();
        assert_eq!(verdicts().await, ("void", Some("valid")));
        assert_eq!(peer.name(&doc).await.as_deref(), Some("by admin"));
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(verdicts().await, ("void", Some("void")));
    })
    .unwrap()
}

/// The policy of [`explain_names_who_reads_shares_and_decrypts`]: a relay
/// that is sent the blocks and reads nothing.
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
        expr: relay
      - name: delete
"#;

/// `explain_document` names who holds `read`, `share` and `decrypt` on a
/// document: under a policy that gives `share` and `decrypt` `read`'s
/// expression, they are held as `read` is; under one that gives `share` to a relay, the relay is listed
/// for `share` alone, and readers keep all three.
#[test]
#[mantra_macros::req_test("defra.wasm.acp.inspect")]
#[mantra_macros::req_test("defra.acp.policy_language.share_decrypt")]
fn explain_names_who_reads_shares_and_decrypts() {
    workers::block_on(async {
        let grant = |doc: &str, relation: &str, byte: u8| {
            ActionBody::Grant(TupleBody {
                object: doc.to_owned(),
                relation: relation.to_owned(),
                subject: SubjectBody::Actor(did(byte)),
            })
        };
        let sorted = |bytes: &[u8]| {
            let mut dids: Vec<String> = bytes.iter().map(|byte| did(*byte)).collect();
            dids.sort();
            dids
        };

        let peer = peer().await;
        let node = &peer.node;
        let (_, c, doc) = owned_document(&peer).await;
        let (g, granted) = op(node, 1, grant(&doc, "reader", 3), &[c]);
        let (_, admin) = op(node, 1, grant(&doc, "admin", 2), &[g]);
        node.db
            .receive_relationship_operations(&node.policy, vec![granted, admin])
            .await
            .unwrap();
        let holders = node
            .db
            .explain_document(&node.policy, &doc)
            .await
            .unwrap()
            .holders;
        assert_eq!(holders.read, sorted(&[1, 2, 3]));
        assert_eq!(holders.share, holders.read);
        assert_eq!(holders.decrypt, holders.read);

        let peer = peer_on_policy(
            RELAYED,
            r#"type Users @policy(id: "{policy}", resource: "doc") { name: String }"#,
        )
        .await;
        let node = &peer.node;
        let (_, c, doc) = owned_document(&peer).await;
        let (g, granted) = op(node, 1, grant(&doc, "reader", 3), &[c]);
        let (_, relay) = op(node, 1, grant(&doc, "relay", 4), &[g]);
        node.db
            .receive_relationship_operations(&node.policy, vec![granted, relay])
            .await
            .unwrap();
        let holders = node
            .db
            .explain_document(&node.policy, &doc)
            .await
            .unwrap()
            .holders;
        assert_eq!(holders.read, sorted(&[1, 3]));
        assert_eq!(holders.share, sorted(&[1, 3, 4]));
        assert_eq!(holders.decrypt, sorted(&[1, 3]));
    })
    .unwrap()
}

/// A node whose own identity does not hold `share` on a document whose
/// create counts shows its copy as frozen: worked out from the log on each
/// read, so a grant thaws it and a revocation freezes it again. A document
/// whose create does not count is not frozen.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.frozen")]
#[mantra_macros::req_test("defra.wasm.acp.inspect")]
fn explain_shows_a_copy_the_node_may_not_hold_as_frozen() {
    workers::block_on(async {
        let identity =
            identity::RawIdentity::from_bytes(crypto::KeyType::Secp256k1, &[3; 32]).unwrap();
        let peer = peer_on(node_with(db::DbOptions::default().with_node_identity(identity)).await);
        let node = &peer.node;
        let frozen = |doc: String| async move {
            node.db
                .explain_document(&node.policy, &doc)
                .await
                .unwrap()
                .frozen
        };
        let (first, first_bytes) = peer.block(1, "created", 1, &[], None).await;
        let doc = db::block::builder::derive_doc_id(&first);
        assert!(peer.merge(&first, &first_bytes, &doc, 1).await.is_merged());
        assert!(!frozen(doc.clone()).await, "no create counts: not frozen");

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
        let reader = TupleBody {
            object: doc.clone(),
            relation: "reader".to_owned(),
            subject: SubjectBody::Actor(did(3)),
        };
        let (g, granted) = op(node, 1, ActionBody::Grant(reader.clone()), &[c]);
        let (_, revoked) = op(node, 1, ActionBody::Revoke(reader), &[g]);
        node.db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap();
        assert!(frozen(doc.clone()).await, "the node holds no share");
        node.db
            .receive_relationship_operations(&node.policy, vec![granted])
            .await
            .unwrap();
        assert!(!frozen(doc.clone()).await, "a reader's node holds share");
        node.db
            .receive_relationship_operations(&node.policy, vec![revoked])
            .await
            .unwrap();
        assert!(
            frozen(doc.clone()).await,
            "a revoked reader's node holds none"
        );
    })
    .unwrap()
}

/// A block refused for its author's standing is kept apart: listed as
/// refused, never counting, no head, and sent with the document. Taking it
/// in again is skipped as already merged and changes nothing. A refusal no
/// record can change keeps nothing: an admin's delete of the owner's
/// document is refused and not stored.
#[test]
#[mantra_macros::req_test("defra.acp.documents.refused_kept")]
fn a_block_refused_for_standing_is_kept_apart_and_another_refusal_is_not() {
    workers::block_on(async {
        let peer = peer().await;
        let node = &peer.node;
        let (first, c, doc) = owned_document(&peer).await;
        let (g, granted) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![granted])
            .await
            .unwrap();
        node.db.drain_document_judgements().await.unwrap();

        let (stranger, bytes) = peer.block(3, "stranger", 2, &[first], Some(&[g])).await;
        let kept = format!(
            "block {stranger} of document {doc} is refused: its author may neither write nor finalize the document in what the block pins; it is kept apart and judged again when the policy's records change"
        );
        for expected in [kept.as_str(), MergeOutcome::ALREADY_MERGED] {
            match peer.merge(&stranger, &bytes, &doc, 3).await {
                MergeOutcome::Skipped {
                    reason,
                    terminal: true,
                } => assert_eq!(reason, expected),
                other => panic!("expected the block kept apart, got {other:?}"),
            }
            node.db.drain_document_judgements().await.unwrap();
            assert_eq!(peer.state(&doc, &stranger).await.as_deref(), Some("refused"));
            assert_eq!(peer.name(&doc).await.as_deref(), Some("created"));
            assert_eq!(peer.heads(&doc).await, vec![first], "no head");
            assert_eq!(
                peer.sent_heads(&doc).await,
                vec![first, stranger],
                "sent with the document"
            );
        }

        let (delete, delete_bytes) = peer.delete_block(2, 2, &[first], &[g]).await;
        match peer.merge(&delete, &delete_bytes, &doc, 2).await {
            MergeOutcome::Rejected { reason } => assert_eq!(
                reason,
                format!("block {delete} of document {doc} is refused: only the document's owner deletes it")
            ),
            other => panic!("expected a refusal, got {other:?}"),
        }
        assert_eq!(peer.state(&doc, &delete).await, None, "not stored");
        assert_eq!(peer.name(&doc).await.as_deref(), Some("created"));
    })
    .unwrap()
}

#[test]
fn an_unsigned_block_under_a_policy_is_refused() {
    workers::block_on(async {
        let peer = peer().await;
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".to_owned(),
                priority: 1,
                collection_version_id: peer.version.clone(),
                data: cbor("unsigned"),
            }),
            vec![],
            vec![],
        );
        let (field_cid, _) = peer.put(&field).await;
        let composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: peer.version.clone(),
                priority: 1,
                status: 1,
            }),
            vec![],
            vec![DAGLink::new("name", field_cid)],
        );
        let (cid, bytes) = peer.put(&composite).await;
        let doc = db::block::builder::derive_doc_id(&cid);
        match peer.merge(&cid, &bytes, &doc, 1).await {
            MergeOutcome::Rejected { reason } => {
                assert!(reason.contains("must be signed"), "{reason}")
            }
            other => panic!("expected a refusal, got {other:?}"),
        }
    })
    .unwrap()
}

/// A node that stamps as a local authority stamps a received block with data
/// once the drain runs: the stamp vouches for the writer, whose data stays
/// after the writer is revoked. An empty block received, such as another
/// authority's stamp, is never stamped again, so two authorities do not
/// stamp each other's stamps.
#[test]
#[mantra_macros::req_test("defra.acp.documents.auto_finalize")]
fn an_authority_stamps_received_data_and_never_a_received_stamp() {
    workers::block_on(async {
        let peer = authority().await;
        let node = &peer.node;

        // The node's own document: it owns it, so it finalizes it.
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
        node.db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap();
        assert!(peer.merge(&first, &first_bytes, &doc, 9).await.is_merged());
        let (g, granted) = op(node, 9, ActionBody::Grant(admin(&doc, 2)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![granted])
            .await
            .unwrap();
        node.db.drain_document_judgements().await.unwrap();
        node.db.drain_auto_stamps().await.unwrap();

        let own = peer.heads(&doc).await;
        let (by_admin, admin_bytes) = peer.block(2, "by admin", 3, &own, Some(&[g])).await;
        assert!(peer
            .merge(&by_admin, &admin_bytes, &doc, 2)
            .await
            .is_merged());
        assert_eq!(peer.heads(&doc).await, vec![by_admin]);
        node.db.drain_auto_stamps().await.unwrap();
        let stamped = peer.heads(&doc).await;
        assert_eq!(stamped.len(), 1);
        assert_ne!(stamped[0], by_admin, "the node stamped the received data");

        // Another authority's empty block on the stamp owes no stamp.
        let (other, other_bytes) = peer.empty_block(2, 5, &stamped, &[g]).await;
        assert!(peer.merge(&other, &other_bytes, &doc, 2).await.is_merged());
        node.db.drain_auto_stamps().await.unwrap();
        assert_eq!(peer.heads(&doc).await, vec![other], "no stamp on a stamp");

        let (_, revoked) = op(node, 9, ActionBody::Revoke(admin(&doc, 2)), &[g]);
        node.db
            .receive_relationship_operations(&node.policy, vec![revoked])
            .await
            .unwrap();
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(peer.name(&doc).await.as_deref(), Some("by admin"));
    })
    .unwrap()
}

/// The owner's document on `peer`, its first block merged and its create
/// received; its CID, the create, and the DocID.
pub(super) async fn owned_document(peer: &Peer) -> (Cid, Cid, String) {
    let node = &peer.node;
    let (first, first_bytes) = peer.block(1, "created", 1, &[], None).await;
    let doc = db::block::builder::derive_doc_id(&first);
    assert!(peer.merge(&first, &first_bytes, &doc, 1).await.is_merged());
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
    node.db
        .receive_relationship_operations(&node.policy, vec![created])
        .await
        .unwrap();
    node.db.drain_document_judgements().await.unwrap();
    (first, c, doc)
}

/// A block whose pin names an operation the node does not hold is held
/// back, not stored as a head: the owner's next block builds on the heads
/// the node can judge and counts. Once the operation arrives the block held
/// back merges and counts too.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.waiting")]
fn a_block_pinning_an_unheld_operation_is_held_back_and_released_when_it_arrives() {
    workers::block_on(async {
        let peer = peer().await;
        let node = &peer.node;
        let (first, c, doc) = owned_document(&peer).await;
        let (g, granted) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
        let (early, early_bytes) = peer.block(2, "early", 2, &[first], Some(&[g])).await;
        let held_back = peer.merge(&early, &early_bytes, &doc, 2).await;
        assert!(
            matches!(
                &held_back,
                MergeOutcome::Skipped {
                    terminal: false,
                    ..
                }
            ),
            "{held_back:?}"
        );
        assert_eq!(peer.heads(&doc).await, vec![first], "it is no head");

        let (own, own_bytes) = peer.block(1, "by owner", 2, &[first], Some(&[c])).await;
        assert!(peer.merge(&own, &own_bytes, &doc, 1).await.is_merged());
        assert_eq!(peer.name(&doc).await.as_deref(), Some("by owner"));

        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![granted])
            .await
            .unwrap();
        assert_eq!(received.stored, [g]);
        peer.handler
            .release_access(&received.stored, &[], &[])
            .await;
        let mut heads = peer.heads(&doc).await;
        heads.sort();
        let mut expected = vec![own, early];
        expected.sort();
        assert_eq!(heads, expected, "the held-back block merged");
    })
    .unwrap()
}

/// A block built on a first block whose create the node does not hold waits
/// for the create. The create arrives, and releases it at once, but the
/// first block is judged only later, as owed work: that judgement's commit
/// merges the block, with no other arrival and no sweep.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.waiting")]
fn a_block_on_a_waiting_first_block_merges_when_a_later_judgement_counts_the_create() {
    workers::block_on(async {
        let peer = peer().await;
        let node = &peer.node;
        let (first, first_bytes) = peer.block(1, "created", 1, &[], None).await;
        let doc = db::block::builder::derive_doc_id(&first);
        assert!(peer.merge(&first, &first_bytes, &doc, 1).await.is_merged());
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
        let (next, next_bytes) = peer.block(1, "next", 2, &[first], Some(&[c])).await;
        let held_back = peer.merge(&next, &next_bytes, &doc, 1).await;
        assert!(
            matches!(
                &held_back,
                MergeOutcome::Skipped {
                    terminal: false,
                    ..
                }
            ),
            "{held_back:?}"
        );

        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![created])
            .await
            .unwrap();
        assert_eq!(received.stored, [c]);
        peer.handler
            .release_access(&received.stored, std::slice::from_ref(&doc), &[])
            .await;
        assert_eq!(
            peer.handler.deferred_composites(),
            1,
            "its first block still waits for a judgement"
        );
        assert_eq!(peer.heads(&doc).await, vec![first]);

        node.db.drain_document_judgements().await.unwrap();
        peer.merged_later(&next).await;
        assert_eq!(peer.heads(&doc).await, vec![next]);
        assert_eq!(peer.name(&doc).await.as_deref(), Some("next"));
    })
    .unwrap()
}

/// A revocation by an actor who may not revoke is kept, refused, and
/// withdraws nothing: it owes no document of the policy a judgement. The
/// owner's own revocation owes every one.
#[test]
#[mantra_macros::req_test("defra.acp.exchange.refused_withdrawal")]
fn a_refused_revocation_owes_no_document_a_judgement() {
    workers::block_on(async {
        let peer = peer().await;
        let node = &peer.node;
        let (_, c, doc) = owned_document(&peer).await;
        let (g, granted) = op(node, 1, ActionBody::Grant(admin(&doc, 2)), &[c]);
        node.db
            .receive_relationship_operations(&node.policy, vec![granted])
            .await
            .unwrap();
        node.db.drain_document_judgements().await.unwrap();
        assert_eq!(node.db.documents_owed_judgement("Users").await.unwrap(), 0);

        let (r, refused) = op(node, 3, ActionBody::Revoke(admin(&doc, 2)), &[g]);
        let received = node
            .db
            .receive_relationship_operations(&node.policy, vec![refused])
            .await
            .unwrap();
        assert_eq!(received.stored, [r], "it is kept");
        assert_eq!(state_of(node, &r).await, acp::OperationState::Refused);
        assert_eq!(state_of(node, &g).await, acp::OperationState::Valid);
        assert_eq!(
            node.db.documents_owed_judgement("Users").await.unwrap(),
            0,
            "a refused revocation owes nothing"
        );

        let (_, revoked) = op(node, 1, ActionBody::Revoke(admin(&doc, 2)), &[g]);
        node.db
            .receive_relationship_operations(&node.policy, vec![revoked])
            .await
            .unwrap();
        assert_eq!(node.db.documents_owed_judgement("Users").await.unwrap(), 1);
    })
    .unwrap()
}
