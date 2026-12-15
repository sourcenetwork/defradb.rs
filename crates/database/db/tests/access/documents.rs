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
use super::relationships::{did, node, op, Node};

type Handler = DbMergeHandler<RegolithStore, DefraBlockstore<RegolithStore>>;

struct Peer {
    node: Node,
    handler: Handler,
    blockstore: Arc<DefraBlockstore<RegolithStore>>,
    version: String,
}

async fn peer() -> Peer {
    let node = node().await;
    let store = node.store.clone();
    let blockstore = Arc::new(DefraBlockstore::new(store, false));
    let version = node
        .db
        .get_collection("Users")
        .unwrap()
        .unwrap()
        .version_id()
        .to_owned();
    Peer {
        handler: DbMergeHandler::new(node.db.clone(), blockstore.clone()),
        node,
        blockstore,
        version,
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
    async fn block(
        &self,
        byte: u8,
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
                data: cbor(value).into(),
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
        let (sig_cid, sig) = db::block::builder::compute_signature(&composite, &key(byte).0)
            .unwrap()
            .unwrap();
        self.blockstore.put(&sig_cid, &sig).await.unwrap();
        composite.signature = Some(sig_cid);
        self.put(&composite).await
    }

    async fn merge(&self, cid: &Cid, bytes: &[u8], doc_id: &str, byte: u8) -> MergeOutcome {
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

    async fn name(&self, doc_id: &str) -> Option<String> {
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

fn admin(doc: &str, byte: u8) -> TupleBody {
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

        // An outsider's block is refused; the admin's counts.
        let (stranger, stranger_bytes) = peer.block(3, "stranger", 2, &[first], Some(&[g])).await;
        assert!(matches!(
            peer.merge(&stranger, &stranger_bytes, &doc, 3).await,
            MergeOutcome::Rejected { .. }
        ));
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

#[test]
fn an_unsigned_block_under_a_policy_is_refused() {
    workers::block_on(async {
        let peer = peer().await;
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "name".to_owned(),
                priority: 1,
                collection_version_id: peer.version.clone(),
                data: cbor("unsigned").into(),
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
