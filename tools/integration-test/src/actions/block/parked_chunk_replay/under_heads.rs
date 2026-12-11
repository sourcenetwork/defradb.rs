use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use db::merge::merge_handler::DbMergeHandler;
use defra_core::block::{Block, DAGLink};
use defra_core::merge::{BlockMetadata, MergeHandler};
use defra_core::{CompositeDeltaPayload, CrdtDelta, CustomDeltaPayload, Encryption};
use storage::keys::ParkedCrdtBlockKey;
use storage::{RegolithStore, RegolithStoreOptions};

use super::{install_custom_vector_fixture, records, vector, SDL};

struct Node {
    database: Arc<db::DB<RegolithStore>>,
    blocks: Arc<DefraBlockstore<RegolithStore>>,
    handler: DbMergeHandler<RegolithStore, DefraBlockstore<RegolithStore>>,
}

impl Node {
    async fn open(path: &std::path::Path, typed: bool, fresh: bool) -> Self {
        let options = RegolithStoreOptions::default();
        let options = if typed {
            options.with_crdts(crdt::Crdts::new([crdt::Registration::new(vector::Vector)]).unwrap())
        } else {
            options
        };
        let store = Arc::new(RegolithStore::open_with_options(path, options).unwrap());
        let database = if fresh {
            let database = Arc::new(db::DB::from_arc(store.clone()).unwrap());
            database
                .add_collection(&defra_core::RequestContext::ambient(), SDL)
                .await
                .unwrap();
            database
        } else {
            Arc::new(db::DB::open_from_arc(store.clone()).await.unwrap())
        };
        install_custom_vector_fixture(&database).await;
        let blocks = Arc::new(DefraBlockstore::new(store, false));
        let handler = DbMergeHandler::new(database.clone(), blocks.clone());
        Self {
            database,
            blocks,
            handler,
        }
    }

    async fn put(&self, block: &Block) -> (Cid, Vec<u8>) {
        let bytes = block.to_dag_cbor().unwrap();
        let cid = defra_core::block::generate_cid_from_bytes(&bytes).unwrap();
        self.blocks.put(&cid, &bytes).await.unwrap();
        (cid, bytes)
    }

    /// Merges a composite over `heads` whose vector block has no heads of its own.
    async fn write(&self, number: f64, heads: Vec<Cid>, doc_id: Option<&str>) -> Cid {
        let priority = if heads.is_empty() { 1 } else { 2 };
        self.write_field(number, priority, heads, doc_id).await
    }

    async fn write_field(
        &self,
        number: f64,
        field_priority: u64,
        heads: Vec<Cid>,
        doc_id: Option<&str>,
    ) -> Cid {
        let collection = self
            .database
            .get_collection(super::CHUNKS)
            .unwrap()
            .unwrap();
        let encryption = Encryption::new(vec![7; 32]);
        let (encryption_cid, _) = self.put_encryption(&encryption).await;
        let field = Block::new(
            CrdtDelta::Custom(CustomDeltaPayload {
                crdt: "probe".into(),
                field_name: "body_v".into(),
                priority: field_priority,
                nonce: None,
                collection_version_id: collection.version_id().into(),
                data: crdt::FieldCrdt::encode(&vector::Vector, &vector::value(number)).unwrap(),
            }),
            vec![],
            vec![],
        );
        let (field_cid, _) = self.put(&field).await;
        let mut composite = Block::new(
            CrdtDelta::Composite(CompositeDeltaPayload {
                collection_version_id: collection.version_id().into(),
                priority: if heads.is_empty() { 1 } else { 2 },
                status: 1,
            }),
            heads,
            vec![DAGLink::new("body_v", field_cid)],
        );
        composite.encryption = Some(encryption_cid);
        let (cid, bytes) = self.put(&composite).await;
        let doc_id = doc_id.map_or_else(|| db::block::builder::derive_doc_id(&cid), str::to_owned);
        let outcome = self
            .handler
            .handle_block(
                &cid,
                &bytes,
                BlockMetadata::normal(
                    &doc_id,
                    collection.collection_id(),
                    "did:key:parked-chunk",
                    Some("peer"),
                    false,
                ),
            )
            .await
            .unwrap();
        assert!(outcome.is_merged(), "{outcome:?}");
        cid
    }

    async fn put_encryption(&self, encryption: &Encryption) -> (Cid, Vec<u8>) {
        let bytes = encryption.to_dag_cbor().unwrap();
        let cid = encryption.generate_cid().unwrap();
        self.blocks.put(&cid, &bytes).await.unwrap();
        (cid, bytes)
    }

    async fn close(self) {
        drop((self.handler, self.blocks));
        self.database.close().await.unwrap();
    }
}

/// A vector block with no heads, parked under a composite that has heads, is
/// not a first block: replay refuses it changing the vector parked before it.
pub(super) async fn replay() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(dir.path(), false, true).await;
    let first = node.write(1.0, vec![], None).await;
    let doc_id = db::block::builder::derive_doc_id(&first);
    node.write(2.0, vec![first], Some(&doc_id)).await;
    assert_eq!(
        records(&node.database, ParkedCrdtBlockKey::PREFIX.as_bytes())
            .await
            .len(),
        2,
        "both vector blocks park"
    );
    node.close().await;

    let node = Node::open(dir.path(), true, false).await;
    assert_eq!(node.handler.replay_parked().await.unwrap(), 1);
    let failed = records(&node.database, ParkedCrdtBlockKey::FAILED_PREFIX.as_bytes()).await;
    assert_eq!(failed.len(), 1);
    let record: serde_json::Value = serde_json::from_slice(&failed[0].1).unwrap();
    let reason = "a chunk cannot change after it is created. Field: body_v";
    assert!(
        record["error"].as_str().unwrap().contains(reason),
        "{record}"
    );
    let stored = |number| {
        let bytes = crdt::FieldCrdt::encode(&vector::Vector, &vector::value(number)).unwrap();
        let entries = super::snapshot(&node.database);
        async move {
            entries.await[0]
                .iter()
                .any(|(_, value)| value.windows(bytes.len()).any(|w| w == bytes.as_slice()))
        }
    };
    assert!(stored(1.0).await, "the first vector stays");
    assert!(!stored(2.0).await, "the refused vector is not stored");
    node.close().await;
}

/// A later composite that links the same parked block keeps its first-block mark.
pub(super) async fn relinked() {
    let dir = tempfile::tempdir().unwrap();
    let node = Node::open(dir.path(), false, true).await;
    let first = node.write(1.0, vec![], None).await;
    let doc_id = db::block::builder::derive_doc_id(&first);
    node.write_field(1.0, 1, vec![first], Some(&doc_id)).await;
    let parked = records(&node.database, ParkedCrdtBlockKey::PREFIX.as_bytes()).await;
    assert_eq!(parked.len(), 1, "one block, one record");
    let record: serde_json::Value = serde_json::from_slice(&parked[0].1).unwrap();
    assert_eq!(record["first_block"], true, "{record}");
    node.close().await;
}
