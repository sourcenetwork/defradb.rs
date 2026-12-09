//! The database's receive gate: the replication filter asked on whatever
//! blocks of a pushed document are at hand, before any is fetched or stored,
//! and Vera mode's refusal of an unsigned document of a collection under a
//! policy, judged on its head.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use bytes::Bytes;
use db::database::{DbOptions, DB};
use db::receive_gate::DbReceiveGate;
use db::replication_filter::{FieldValues, ReplicationFilter};
use defra_core::block::{Block, CompositeDeltaPayload, CrdtDelta, LwwDeltaPayload};
use document::{Document, NormalValue};
use p2p::sync::receive_gate::{ArrivalRefusal, CarBlocks, ReceiveGate};
use storage::RegolithStore;

const LOG_SDL: &str = "type Log { address: String blockNumber: Int }";

fn logs() -> schema::CollectionVersion {
    crate::common::schema::parsed(LOG_SDL)
}

/// Refuses a document whose `blockNumber` is at or below the cutoff.
struct Cutoff(i64);

impl ReplicationFilter for Cutoff {
    fn allow_replication(
        &self,
        _collection_id: &str,
        _collection_name: &str,
        _doc: &str,
        fields: &FieldValues,
    ) -> bool {
        match fields.get("blockNumber") {
            Some(ciborium::Value::Integer(value)) => i128::from(*value) > i128::from(self.0),
            _ => true,
        }
    }
}

async fn gate(
    options: DbOptions,
) -> (
    DbReceiveGate<RegolithStore>,
    Arc<DefraBlockstore<RegolithStore>>,
) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc_with_options(store.clone(), options).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), LOG_SDL)
        .await
        .unwrap();
    let blocks = Arc::new(DefraBlockstore::new(store, false));
    (DbReceiveGate::new(db, false), blocks)
}

/// A Log at `height`: its DocID, its head and the blocks the head links.
async fn pushed(
    blocks: &Arc<DefraBlockstore<RegolithStore>>,
    height: i64,
) -> (String, Vec<u8>, Vec<(cid::Cid, Bytes)>) {
    let mut doc = Document::new(logs());
    doc.set("address", NormalValue::String("0xabc".into()))
        .unwrap();
    doc.set("blockNumber", NormalValue::Int(height)).unwrap();
    let built = db::block::builder::build_blocks_from_document(
        &storage::Crdts::default(),
        &doc,
        &logs(),
        blocks,
    )
    .await
    .unwrap();
    let mut linked = Vec::new();
    let head = Block::from_dag_cbor(&built.block).unwrap();
    for link in head.links.into_iter().flatten() {
        let data = blocks.get(&link.link).await.unwrap().unwrap();
        linked.push((link.link, data));
    }
    (built.doc_id, built.block.to_vec(), linked)
}

async fn allows(
    gate: &DbReceiveGate<RegolithStore>,
    doc_id: &str,
    head: &[u8],
    linked: Vec<(cid::Cid, Bytes)>,
) -> bool {
    gate.allows(
        &logs().collection_id,
        doc_id,
        head,
        &CarBlocks::new(linked, None),
    )
    .await
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.replication_filter.receive_gate")]
fn the_filter_sees_the_values_at_hand_and_keeps_a_head_alone() {
    workers::block_on(async {
        let options = DbOptions::new().with_replication_filter(Arc::new(Cutoff(100)));
        let (gate, blocks) = gate(options).await;
        let (doc, head, linked) = pushed(&blocks, 100).await;
        assert!(
            allows(&gate, &doc, &head, Vec::new()).await,
            "a composite head alone carries no values: the filter keeps it"
        );
        assert!(!allows(&gate, &doc, &head, linked).await);
        let (doc, head, linked) = pushed(&blocks, 101).await;
        assert!(allows(&gate, &doc, &head, linked).await);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.replication_filter.receive_gate")]
fn a_node_without_a_filter_still_has_the_local_only_gate() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());
        assert!(DbReceiveGate::new(db, false)
            .allows(
                "missing",
                "doc",
                &[],
                &CarBlocks::new(std::iter::empty(), None)
            )
            .await
            .unwrap());
    })
    .unwrap()
}

const GUARDED_SDL: &str =
    r#"type Guarded @policy(id: "policy1", resource: "guarded") { blockNumber: Int }"#;

/// A database holding `Log`, under no policy, and `Guarded`, under one; no
/// replication filter. Answers the gate and the two collections' IDs.
async fn signed_only_gate(signed_only: bool) -> (DbReceiveGate<RegolithStore>, String, String) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store).unwrap());
    let context = defra_core::RequestContext::ambient();
    db.add_collection(&context, LOG_SDL).await.unwrap();
    db.add_collection(&context, GUARDED_SDL).await.unwrap();
    let open = db.get_collection("Log").unwrap().unwrap();
    let guarded = db.get_collection("Guarded").unwrap().unwrap();
    assert!(open.schema().policy.is_none());
    assert!(guarded.schema().policy.is_some());
    let ids = (
        open.schema().collection_id.clone(),
        guarded.schema().collection_id.clone(),
    );
    let gate = DbReceiveGate::new(db, signed_only);
    (gate, ids.0, ids.1)
}

/// A document's composite head, carrying no signature.
fn unsigned_head() -> Block {
    Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: "v1".to_string(),
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![],
    )
}

/// The same head naming a signature block.
fn signed_head() -> Block {
    let mut head = unsigned_head();
    head.signature = Some(head.generate_cid().unwrap());
    head
}

async fn refusal(
    gate: &DbReceiveGate<RegolithStore>,
    collection_id: &str,
    head: &Block,
) -> Option<ArrivalRefusal> {
    gate.refusal(collection_id, "doc", &head.to_dag_cbor().unwrap())
        .await
}

#[test]
fn a_node_in_vera_mode_refuses_an_unsigned_head_of_a_policy_collection() {
    workers::block_on(async {
        let (gate, open, guarded) = signed_only_gate(true).await;
        assert_eq!(
            refusal(&gate, &guarded, &unsigned_head()).await,
            Some(ArrivalRefusal::UnsignedUnderPolicy)
        );
        assert_eq!(refusal(&gate, &guarded, &signed_head()).await, None);
        assert_eq!(
            refusal(&gate, &open, &unsigned_head()).await,
            None,
            "a collection under no policy takes unsigned documents"
        );
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: "blockNumber".to_string(),
                priority: 1,
                collection_version_id: "v1".to_string(),
                data: vec![0x18, 100],
            }),
            vec![],
            vec![],
        );
        assert_eq!(
            refusal(&gate, &guarded, &field).await,
            None,
            "only a document's composite head is judged"
        );
        assert_eq!(
            refusal(&gate, "no-such-collection", &unsigned_head()).await,
            None,
            "an unknown collection is left to the merge"
        );
        assert_eq!(
            gate.refusal(&guarded, "doc", b"not a block").await,
            None,
            "a head that does not decode is left to the merge"
        );
        assert!(
            gate.allows(
                &guarded,
                "doc",
                &unsigned_head().to_dag_cbor().unwrap(),
                &CarBlocks::new(Vec::new(), None),
            )
            .await
            .unwrap(),
            "without a replication filter nothing is skipped"
        );
    })
    .unwrap()
}

#[test]
fn a_node_outside_vera_mode_refuses_no_unsigned_head() {
    workers::block_on(async {
        let options = DbOptions::new().with_replication_filter(Arc::new(Cutoff(100)));
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc_with_options(store, options).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), GUARDED_SDL)
            .await
            .unwrap();
        let guarded = db.get_collection("Guarded").unwrap().unwrap();
        let gate = DbReceiveGate::new(db, false);
        assert_eq!(
            refusal(&gate, &guarded.schema().collection_id, &unsigned_head()).await,
            None
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn the_gate_refuses_local_only_collections_without_a_filter() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Secret @local { value: String }",
        )
        .await
        .unwrap();
        let secret = db.get_collection("Secret").unwrap().unwrap();
        let gate = DbReceiveGate::new(db, false);
        assert!(!gate
            .allows(
                secret.collection_id(),
                "doc",
                &[],
                &CarBlocks::new(std::iter::empty(), None)
            )
            .await
            .unwrap());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn the_gate_refuses_a_local_head_even_with_an_unknown_collection_id() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Secret @local { value: String }",
        )
        .await
        .unwrap();
        let schema = db.get_collection("Secret").unwrap().unwrap().schema_arc();
        let blocks = Arc::new(DefraBlockstore::new(store, false));
        let mut doc = Document::new(schema);
        doc.set("value", NormalValue::String("private".into()))
            .unwrap();
        let built = db::block::builder::build_blocks_from_document(
            &storage::Crdts::default(),
            &doc,
            doc.collection().as_ref(),
            &blocks,
        )
        .await
        .unwrap();

        assert!(!DbReceiveGate::new(db, false)
            .allows(
                "not-a-local-collection-id",
                &built.doc_id,
                &built.block,
                &CarBlocks::new(std::iter::empty(), None),
            )
            .await
            .unwrap());
    })
    .unwrap();
}
