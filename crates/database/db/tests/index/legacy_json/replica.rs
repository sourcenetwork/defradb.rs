//! The receiver holds a legacy field that the writer's next patch does not replace.

use std::sync::Arc;

use blockstore::{Blockstore as _, DefraBlockstore};
use cid::Cid;
use db::index::{manager::IndexType, IndexManager};
use db::merge::merge_handler::{DbMergeHandler, MergeError};
use db::{AutoCommitMutator, DB};
use defra_core::block::Block;
use defra_core::json_crdt::{JsonEdit, JsonOp};
use defra_core::merge::{BlockMetadata, MergeErrorDisposition, MergeHandler, MergeOutcome};
use document::{DocID, Document, FieldOp, NormalValue};
use query::DocMutator;
use serde_json::json;
use storage::index::IndexEntry;
use storage::RegolithStore;

use super::{assert_entries, entries, make_legacy};

struct Replica {
    peer: Arc<DB>,
    db: Arc<DB>,
    manager: IndexManager,
    handler: DbMergeHandler<DefraBlockstore>,
    id: DocID,
    short_id: u64,
}

impl Replica {
    async fn open(unique: bool) -> Self {
        let sdl = format!(
            r#"type Note {{ meta: JSON @crdt(type: "json") @index(name: "by_meta", unique: {unique}) }}"#
        );
        let peer = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        for node in [&peer, &db] {
            node.add_collection(&defra_core::RequestContext::ambient(), &sdl)
                .await
                .unwrap();
        }
        let collection = db.require_collection("Note").unwrap();
        let manager = IndexManager::from_collection(
            collection.resolved_root_id(),
            collection.schema(),
            &crdt::Crdts::default(),
        )
        .unwrap();
        let handler = DbMergeHandler::new(
            db.clone(),
            Arc::new(DefraBlockstore::new(db.store().clone(), false)),
        );
        let note = |n| {
            let mut doc = Document::new(collection.schema_arc());
            doc.set("meta", NormalValue::Json(json!({"n": n}))).unwrap();
            doc
        };
        let genesis = AutoCommitMutator::new(peer.clone())
            .create("Note", note(1))
            .await
            .unwrap();
        let mut replica = Self {
            peer,
            db,
            manager,
            handler,
            id: genesis.doc_id,
            short_id: 0,
        };
        assert!(replica
            .receive(genesis.commit_cid.unwrap(), &genesis.commit_block.unwrap())
            .await
            .unwrap()
            .is_merged());
        AutoCommitMutator::new(replica.db.clone())
            .create("Note", note(2))
            .await
            .unwrap();
        replica.short_id = make_legacy(&replica.db, &replica.manager, &replica.id).await;
        replica
    }

    fn index(&self) -> &IndexType {
        self.manager.get_index("by_meta").unwrap()
    }

    async fn receive(&self, cid: Cid, bytes: &[u8]) -> Result<MergeOutcome, MergeError> {
        let from = DefraBlockstore::new(self.peer.store().clone(), false);
        let to = DefraBlockstore::new(self.db.store().clone(), false);
        for link in Block::from_dag_cbor(bytes).unwrap().links.iter().flatten() {
            let data = from.get(&link.link).await.unwrap().unwrap();
            to.put(&link.link, &data).await.unwrap();
        }
        to.put(&cid, bytes).await.unwrap();
        let collection = self.db.require_collection("Note").unwrap();
        self.handler
            .handle_block(
                &cid,
                bytes,
                BlockMetadata::normal(
                    &self.id.to_string(),
                    collection.collection_id(),
                    "did:key:z6MkrJsonMerge",
                    Some("peer"),
                    false,
                ),
            )
            .await
    }

    async fn other_entries(&self) -> Vec<IndexEntry> {
        let mut rows = entries(&self.db, self.index()).await;
        assert_eq!(rows.len(), 3);
        rows.retain(|row| row.doc_short_id != self.short_id);
        assert_eq!(rows.len(), 1);
        rows
    }
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn a_valid_patch_retries_after_replacing_an_opaque_indexed_field() {
    workers::block_on(async {
        for unique in [false, true] {
            let replica = Replica::open(unique).await;
            let collection = replica.db.require_collection("Note").unwrap();
            let mut patch = Document::new(collection.schema_arc());
            patch.set_id(replica.id.clone());
            patch
                .edit(
                    "meta",
                    FieldOp::Paths(vec![JsonOp {
                        path: vec!["peer".into()],
                        edit: JsonEdit::Set(json!(7)),
                    }]),
                )
                .unwrap();
            let fields = || ["meta".to_owned()].into_iter().collect();
            let update = AutoCommitMutator::new(replica.peer.clone())
                .update("Note", patch, fields())
                .await
                .unwrap();
            let cid = update.commit_cid.unwrap();
            let bytes = update.commit_block.unwrap();
            let local = AutoCommitMutator::new(replica.db.clone());
            let before = local
                .get_for_update("Note", &replica.id)
                .await
                .unwrap()
                .unwrap();
            let old_keys = entries(&replica.db, replica.index()).await;
            let error = replica.receive(cid, &bytes).await.unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&document::Error::StoredJsonTooDeep.to_string()),
                "{error}"
            );
            assert_eq!(
                replica.handler.error_disposition(&error),
                MergeErrorDisposition::Retryable
            );
            let unchanged = local
                .get_for_update("Note", &replica.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(unchanged.get("meta"), before.get("meta"));
            replica.db.drain_deferred_indexes().await.unwrap();
            assert_eq!(entries(&replica.db, replica.index()).await, old_keys);

            let mut replacement = Document::new(collection.schema_arc());
            replacement.set_id(replica.id.clone());
            replacement
                .set("meta", NormalValue::Json(json!({"n": 3})))
                .unwrap();
            local.update("Note", replacement, fields()).await.unwrap();
            assert!(replica.receive(cid, &bytes).await.unwrap().is_merged());
            let merged = local
                .get_for_update("Note", &replica.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                merged.get("meta"),
                Some(&NormalValue::Json(json!({"n":3, "peer":7})))
            );
            replica.db.drain_deferred_indexes().await.unwrap();
            let mut expected = old_keys;
            expected.retain(|row| row.doc_short_id != replica.short_id);
            for values in replica
                .manager
                .extract_index_values(&merged, replica.index().description(), collection.schema())
                .unwrap()
            {
                expected.push(IndexEntry::new(replica.short_id, values));
            }
            assert_entries(&entries(&replica.db, replica.index()).await, &expected);
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn purge_releases_only_the_legacy_documents_keys() {
    workers::block_on(async {
        for unique in [false, true] {
            let replica = Replica::open(unique).await;
            let kept = replica.other_entries().await;
            assert_eq!(
                replica
                    .db
                    .purge_by_doc_ids("Note", std::slice::from_ref(&replica.id), None)
                    .await
                    .unwrap(),
                1
            );
            replica.db.drain_deferred_indexes().await.unwrap();
            assert_eq!(entries(&replica.db, replica.index()).await, kept);
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.mutation.json_depth")]
fn replicated_delete_releases_only_the_legacy_documents_keys() {
    workers::block_on(async {
        for unique in [false, true] {
            let replica = Replica::open(unique).await;
            let kept = replica.other_entries().await;
            let delete = AutoCommitMutator::new(replica.peer.clone())
                .delete("Note", &replica.id)
                .await
                .unwrap();
            let outcome = replica
                .receive(delete.commit_cid.unwrap(), &delete.commit_block.unwrap())
                .await
                .unwrap();
            assert!(outcome.is_merged(), "{outcome:?}");
            replica.db.drain_deferred_indexes().await.unwrap();
            assert_eq!(entries(&replica.db, replica.index()).await, kept);
        }
    })
    .unwrap();
}
