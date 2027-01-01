//! A purged or truncated document merges again exactly as its peer sends it
//! (`defra.net.sync.purged_again`): nothing a merge kept beside the document
//! outlives it and outranks the history offered next.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use db::database::DB;
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{Block, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload};
use defra_core::merge::{BlockMetadata, MergeHandler as _, MergeOutcome};
use document::{DocID, NormalValue};
use query::mutator::DocMutator as _;
use storage::RegolithStore;

const USERS_SDL: &str = "type Users { name: String }";

/// A composite writing `name`, with its field block; `after` is the update's
/// parent composite and field.
struct Write {
    composite: Cid,
    field: Cid,
    blocks: Vec<(Cid, Vec<u8>)>,
}

fn write(name: &str, after: Option<&Write>) -> Write {
    let version = crate::common::schema::parsed(USERS_SDL).version_id;
    let priority = if after.is_some() { 2 } else { 1 };
    let field = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "name".to_string(),
            priority,
            collection_version_id: version.clone(),
            data: db::block::builder::encode_value_as_cbor(&NormalValue::String(name.to_string()))
                .unwrap(),
        }),
        after.map(|write| write.field).into_iter().collect(),
        vec![],
    );
    let field_cid = field.generate_cid().unwrap();
    let composite = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: version,
            priority,
            status: 1,
        }),
        after.map(|write| write.composite).into_iter().collect(),
        vec![DAGLink::new("name", field_cid)],
    );
    let composite_cid = composite.generate_cid().unwrap();
    Write {
        composite: composite_cid,
        field: field_cid,
        blocks: vec![
            (field_cid, field.to_dag_cbor().unwrap()),
            (composite_cid, composite.to_dag_cbor().unwrap()),
        ],
    }
}

struct Node {
    db: Arc<DB>,
    handler: DbMergeHandler,
    blockstore: Arc<DefraBlockstore>,
    doc_id: DocID,
}

impl Node {
    async fn holding(genesis: &Write) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let blockstore = Arc::new(DefraBlockstore::new(store, false));
        let handler = DbMergeHandler::new(db.clone(), blockstore.clone());
        let doc_id = db::block::builder::derive_doc_id(&genesis.composite);
        Self {
            db,
            handler,
            blockstore,
            doc_id: DocID::from_string(&doc_id).unwrap(),
        }
    }

    async fn receive(&self, write: &Write) {
        for (cid, bytes) in &write.blocks {
            self.blockstore.put(cid, bytes).await.unwrap();
        }
        let collection_id = crate::common::schema::parsed(USERS_SDL).collection_id;
        let doc_id = self.doc_id.to_string();
        let outcome = self
            .handler
            .handle_block(
                &write.composite,
                &write.blocks[1].1,
                BlockMetadata::normal(&doc_id, &collection_id, "peer-did", Some("peer"), false),
            )
            .await
            .unwrap();
        assert_eq!(outcome, MergeOutcome::Merged);
    }

    async fn name(&self) -> Option<NormalValue> {
        db::AutoCommitMutator::new(self.db.clone())
            .get_for_update("Users", &self.doc_id)
            .await
            .unwrap()
            .and_then(|doc| doc.get("name").cloned())
    }
}

fn text(name: &str) -> Option<NormalValue> {
    Some(NormalValue::String(name.to_string()))
}

#[test]
#[mantra_macros::req_test("defra.net.sync.purged_again")]
fn a_purged_documents_stale_register_does_not_win_the_resync() {
    workers::block_on(async {
        let alice = write("Alice", None);
        let bob = write("Bob", Some(&alice));
        let node = Node::holding(&alice).await;
        node.receive(&alice).await;
        node.receive(&bob).await;
        assert_eq!(node.name().await, text("Bob"));

        let purged = node
            .db
            .purge_by_doc_ids("Users", std::slice::from_ref(&node.doc_id), None)
            .await
            .unwrap();
        assert_eq!(purged, 1);
        assert_eq!(node.name().await, None);

        // The peer that answers now holds only the first write.
        node.receive(&alice).await;
        assert_eq!(node.name().await, text("Alice"));
        node.receive(&bob).await;
        assert_eq!(node.name().await, text("Bob"));
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.sync.purged_again")]
fn a_truncated_documents_stale_register_does_not_win_the_resync() {
    workers::block_on(async {
        let alice = write("Alice", None);
        let bob = write("Bob", Some(&alice));
        let node = Node::holding(&alice).await;
        node.receive(&alice).await;
        node.receive(&bob).await;

        node.db
            .truncate_collection_as(&defra_core::RequestContext::ambient(), "Users", None)
            .await
            .unwrap();
        assert_eq!(node.name().await, None);

        node.receive(&alice).await;
        assert_eq!(node.name().await, text("Alice"));
        node.receive(&bob).await;
        assert_eq!(node.name().await, text("Bob"));
    })
    .unwrap()
}
