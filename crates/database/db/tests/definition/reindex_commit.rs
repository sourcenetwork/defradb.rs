use std::sync::Arc;

use async_trait::async_trait;
use defra_core::RequestContext;
use document::{Document, NormalValue};
use futures::StreamExt;
use lens::{
    LensConfig, LensDocResultStream, LensDocStream, LensModule, MemoryTransformStore, TransformId,
    TransformStore,
};
use rapidhash::RapidHashMap;
use schema::{IndexKind, IndexedFieldDescription, OrderedIndexDescription};
use storage::RegolithStore;

use crate::DB;

#[test]
fn reindex_is_requested_only_after_commit_and_never_after_discard() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let txn = db.new_txn(false).await.unwrap();
        db.queue_reindex_after_commit(&txn.systemstore().unwrap(), "Users")
            .await
            .unwrap();
        assert!(db.owed.requests.take_reindexes().is_empty());
        txn.discard().unwrap();
        assert!(db.owed.requests.take_reindexes().is_empty());

        let txn = db.new_txn(false).await.unwrap();
        db.queue_reindex_after_commit(&txn.systemstore().unwrap(), "Users")
            .await
            .unwrap();
        assert!(db.owed.requests.take_reindexes().is_empty());
        txn.commit().await.unwrap();
        assert_eq!(db.owed.requests.take_reindexes(), ["Users"]);
    })
    .unwrap();
}

#[test]
fn schema_change_waits_for_a_busy_collection_then_settles_its_debt() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::ambient();
        db.add_collection(&context, "type Users { age: Int @index }")
            .await
            .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let ownership = db
            .reindex_settlements
            .for_collection(collection.collection_id());
        let owner = ownership.try_acquire(1).unwrap();
        assert!(db
            .reindex_settlements
            .for_collection("Books")
            .try_acquire(1)
            .is_some());
        let mut patch = std::pin::pin!(db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"rank","Kind":"Int"}}]"#,
            None,
        ));
        assert!(
            futures::poll!(patch.as_mut()).is_pending(),
            "patch returned while maintenance still owned the collection"
        );
        let patched = db.get_collection("Users").unwrap().unwrap();
        assert_ne!(patched.version_id(), collection.version_id());
        assert_eq!(
            db.owed_reindexes().await.unwrap(),
            [collection.collection_id()]
        );

        drop(owner);
        patch.await.unwrap();
        assert!(db.owed_reindexes().await.unwrap().is_empty());
    })
    .unwrap();
}

/// An abandoned commit's post-commit settlement never waits for a collection
/// another task is settling: that task may be waiting, outside post-commit
/// work, for the abandoned commit to land, so waiting would deadlock both.
/// The settlement leaves the debt owed for the owner's re-read.
#[test]
fn an_abandoned_commits_settlement_skips_a_collection_another_task_settles() {
    use crate::txn::fence::{Fence, Landing};

    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let context = RequestContext::ambient();
        db.add_collection(&context, "type Users { age: Int @index }")
            .await
            .unwrap();
        let collection = db.get_collection("Users").unwrap().unwrap();
        let ownership = db
            .reindex_settlements
            .for_collection(collection.collection_id());
        let owner = ownership.try_acquire(1).unwrap();
        let mut patch = std::pin::pin!(db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"rank","Kind":"Int"}}]"#,
            None,
        ));
        assert!(futures::poll!(patch.as_mut()).is_pending());
        assert_eq!(
            db.owed_reindexes().await.unwrap(),
            [collection.collection_id()]
        );

        let fence = Fence::new(db.commit_fences());
        let landing = Landing::new(std::sync::Arc::clone(&fence));
        assert!(fence.abandon());
        let token = landing.token();
        token.landed();
        workers::timeout(
            std::time::Duration::from_secs(10),
            db.settle_owed_reindexes_with_commit(Some(&token)),
        )
        .await
        .expect("post-commit settlement waited for the collection's owner");
        drop(landing);
        assert_eq!(
            db.owed_reindexes().await.unwrap(),
            [collection.collection_id()],
            "the skipped debt stays owed"
        );

        drop(owner);
        patch.await.unwrap();
        assert!(db.owed_reindexes().await.unwrap().is_empty());
    })
    .unwrap();
}

#[test]
fn stale_completion_and_failure_keep_the_current_token() {
    use super::super::owed::{clear_owed_reindex, owe_full_reindex, owed_failure, record_failure};

    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let txn = db.new_txn(false).await.unwrap();
        let systemstore = txn.systemstore().unwrap();
        owe_full_reindex(&systemstore, &db.collections, "Users", 2, None, false)
            .await
            .unwrap();
        clear_owed_reindex(&systemstore, &db.collections, "Users", 1)
            .await
            .unwrap();
        record_failure(&systemstore, &db.collections, "Users", 2, 1, "clash".into())
            .await
            .unwrap();
        drop(systemstore);
        txn.commit().await.unwrap();

        let txn = db.new_txn(true).await.unwrap();
        assert_eq!(
            owed_failure(&txn.systemstore().unwrap(), "Users")
                .await
                .unwrap(),
            Some((1, "clash".into()))
        );
        txn.discard().unwrap();
        assert_eq!(db.owed("Users").await.unwrap().unwrap().token, 2);

        let txn = db.new_txn(false).await.unwrap();
        clear_owed_reindex(&txn.systemstore().unwrap(), &db.collections, "Users", 2)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        assert!(db.owed("Users").await.unwrap().is_none());
    })
    .unwrap();
}

#[test]
fn a_unique_clash_backs_off_across_sweeps_without_delaying_other_collections() {
    use super::ReindexBackoff;
    use crate::error::Error;
    use std::time::Duration;

    let mut backoff = ReindexBackoff::default();
    let sweep = Duration::from_secs(5);
    backoff.record(
        "Users".into(),
        &Error::RebuildUniqueViolation {
            index_id: 1,
            doc_id: "duplicate".into(),
            fields: ". Name: same value".into(),
        },
        sweep,
    );
    backoff.record(
        "Books".into(),
        &Error::CollectionNotFound("Books".into()),
        sweep,
    );
    backoff.tick();
    assert!(!backoff.0.contains_key("Books"));
    for _ in 0..11 {
        assert!(backoff.0.contains_key("Users"));
        backoff.tick();
    }
    assert!(backoff.0.contains_key("Users"));
    backoff.tick();
    assert!(!backoff.0.contains_key("Users"));
}

/// A lens store whose every lens gives each document the same name.
#[derive(Default)]
struct CollapsingNames {
    inner: MemoryTransformStore,
}

#[async_trait]
impl TransformStore for CollapsingNames {
    fn new_isolated_store(&self) -> Arc<dyn TransformStore> {
        Arc::new(Self::default())
    }

    async fn add(&self, config: LensConfig) -> lens::Result<TransformId> {
        self.inner.add(config).await
    }

    async fn add_with_id(&self, id: TransformId, config: LensConfig) -> lens::Result<()> {
        self.inner.add_with_id(id, config).await
    }

    async fn list(&self) -> lens::Result<RapidHashMap<String, Vec<LensModule>>> {
        self.inner.list().await
    }

    fn transform(
        &self,
        _id: &TransformId,
        docs: LensDocStream,
    ) -> lens::Result<LensDocResultStream> {
        Ok(Box::pin(docs.map(|mut doc| {
            doc.insert("name".into(), serde_json::json!("same"));
            Ok(doc)
        })))
    }

    fn inverse(&self, id: &TransformId, docs: LensDocStream) -> lens::Result<LensDocResultStream> {
        self.transform(id, docs)
    }

    fn has_transform(&self, id: &TransformId) -> bool {
        self.inner.has_transform(id)
    }

    async fn remove(&self, id: &TransformId) -> lens::Result<()> {
        self.inner.remove(id).await
    }
}

#[test]
#[mantra_macros::req_test("defra.index.json.matches-scan")]
fn format_upgrade_leaves_a_failed_unique_json_index_to_settlement() {
    use super::super::owed::{owe_full_reindex, owe_reindex, owed_failure, record_failure};
    use crate::definition::migration::format::{CURRENT_INDEX_FORMAT, INDEX_FORMAT_KEY};
    use query::DocMutator;

    workers::block_on(async {
        let context = RequestContext::ambient();
        for (format, sibling) in [
            (5u32, ""),
            (6, "extra: JSON @index"),
            (7, "extra: JSON @index"),
        ] {
            let store = RegolithStore::in_memory().unwrap();
            let mut raw = DB::new(store.clone()).unwrap();
            raw.set_lens_store(Arc::new(CollapsingNames::default()));
            let db = Arc::new(raw);
            db.add_collection(
                &context,
                &format!("type Users {{ name: JSON @index(unique: true) {sibling} }}"),
            )
            .await
            .unwrap();
            let users = db.require_collection("Users").unwrap();
            for name in ["first", "second"] {
                let mut doc = Document::new(users.schema_arc());
                doc.set("name", NormalValue::Json(serde_json::json!(name)))
                    .unwrap();
                crate::AutoCommitMutator::new(db.clone())
                    .create("Users", doc)
                    .await
                    .unwrap();
            }
            db.patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
                Some(LensConfig::new(
                    "",
                    "",
                    LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
                )),
            )
            .await
            .unwrap();
            let id = users.collection_id();
            let token = db.owed(id).await.unwrap().unwrap().token;
            let txn = db.new_txn(false).await.unwrap();
            let system = txn.systemstore().unwrap();
            let failure = owed_failure(&system, id).await.unwrap().unwrap();
            if format == 6 {
                // A covering schema debt would be discarded by settlement if
                // its destination left the active history. Format debt cannot.
                owe_reindex(&system, &db.collections, id, Some("inactive-version"))
                    .await
                    .unwrap();
            } else if format == 7 {
                // A previous scoped rebuild failed before the sibling needed
                // new keys. Its retry must now rebuild both, not just `name`.
                owe_full_reindex(
                    &system,
                    &db.collections,
                    id,
                    token,
                    Some(vec![failure.0]),
                    false,
                )
                .await
                .unwrap();
            }
            let token = super::super::owed::read_owed(&system, id).await.unwrap().unwrap().token;
            if format != 5 {
                record_failure(
                    &system,
                    &db.collections,
                    id,
                    token,
                    failure.0,
                    failure.1.clone(),
                )
                .await
                .unwrap();
            }
            system
                .set(INDEX_FORMAT_KEY, &format.to_be_bytes())
                .await
                .unwrap();
            drop(system);
            txn.commit().await.unwrap();
            drop(db);

            // Run open's two rebuild stages separately with the same lens.
            let mut db = DB::new(store).unwrap();
            db.set_lens_store(Arc::new(CollapsingNames::default()));
            db.load_collections().await.unwrap();
            db.reload_lens_configs().await.unwrap();
            db.migrate_index_format().await.unwrap();
            assert_eq!(
                db.stored_index_format().await.unwrap(),
                Some(CURRENT_INDEX_FORMAT)
            );
            let owed = db.owed(id).await.unwrap().unwrap();
            assert_ne!(owed.token, token);
            assert!(owed.persists_migrations);
            assert!(owed.failed());
            if let Some(indexes) = owed.indexes {
                assert!(users
                    .get_indexes()
                    .iter()
                    .all(|index| indexes.contains(&index.id)));
            }
            assert_eq!(db.settle_owed_reindexes().await.unwrap().failed, 1);
            let users = db.require_collection("Users").unwrap();
            assert!(users.queryable_indexes().is_empty());
            assert!(!users
                .write_indexes()
                .iter()
                .any(|index| index.id == failure.0));
            let txn = db.new_txn(true).await.unwrap();
            assert_eq!(
                owed_failure(&txn.systemstore().unwrap(), id).await.unwrap(),
                Some(failure)
            );
            txn.discard().unwrap();
        }
    })
    .unwrap();
}

async fn seed_document_at(db: &Arc<DB>, version: &str, name: &str) {
    let collection = db.require_collection("Users").unwrap();
    let manager = crate::index::IndexManager::from_collection(
        collection.resolved_root_id(),
        collection.schema(),
        &crdt::Crdts::default(),
    )
    .unwrap();
    let mut doc = Document::new(collection.schema_arc());
    doc.set_id(document::DocID::new_v0_from_seed(name));
    doc.set("name", NormalValue::String(name.into())).unwrap();
    doc.set("age", NormalValue::Int(1)).unwrap();
    doc.set_collection_version_id(version);
    let txn = db.new_txn(false).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let systemstore = txn.systemstore().unwrap();
    let short_id = crate::docid::map::next_doc_short_id(&systemstore)
        .await
        .unwrap();
    crate::docid::map::set_doc_id_mapping(
        &systemstore,
        collection.resolved_root_id(),
        short_id,
        &doc.id().unwrap().to_string(),
    )
    .await
    .unwrap();
    collection
        .create_with_indexes(&datastore, &doc, short_id, &manager)
        .await
        .unwrap();
    collection
        .save_with_datastore(&datastore, &doc, short_id)
        .await
        .unwrap();
    manager
        .on_document_update(&datastore, &doc, &doc, short_id, collection.schema())
        .await
        .unwrap();
    drop((datastore, systemstore));
    txn.commit().await.unwrap();
}

#[test]
fn maintenance_backs_off_a_unique_clash_reported_by_settlement() {
    use super::super::owed::{owe_reindex, owed_failure};
    use super::ReindexBackoff;

    workers::block_on(async {
        let mut raw = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        raw.set_lens_store(Arc::new(CollapsingNames::default()));
        let db = Arc::new(raw);
        let context = RequestContext::ambient();
        db.add_collection(&context, "type Users { name: String age: Int }")
            .await
            .unwrap();
        let source = db
            .require_collection("Users")
            .unwrap()
            .version_id()
            .to_string();
        let unique = db
            .create_index(
                "Users",
                Some("by_name"),
                vec![IndexedFieldDescription {
                    name: "name".into(),
                    descending: false,
                }],
                IndexKind::Ordered(OrderedIndexDescription { unique: true }),
            )
            .await
            .unwrap();
        db.patch_collection(
            &context,
            r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();
        let target = db
            .require_collection("Users")
            .unwrap()
            .version_id()
            .to_string();
        db.set_migration(
            LensConfig::new(
                &source,
                &target,
                LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
            ),
            None,
        )
        .await
        .unwrap();

        for name in ["first", "second"] {
            seed_document_at(&db, &source, name).await;
        }

        let collection = db.require_collection("Users").unwrap();
        let collection_id = collection.collection_id().to_owned();
        let txn = db.new_txn(false).await.unwrap();
        owe_reindex(
            &txn.systemstore().unwrap(),
            &db.collections,
            &collection_id,
            Some(&target),
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();
        db.owed.requests.request_reindex(collection_id.clone());

        let mut backoff = ReindexBackoff::default();
        let turns = db.take_reindex_turns(&mut backoff, false).await;
        assert_eq!(turns.as_slice(), std::slice::from_ref(&collection_id));
        for collection_id in turns {
            db.settle_requested_reindex(&mut backoff, collection_id)
                .await;
        }
        let txn = db.new_txn(true).await.unwrap();
        assert_eq!(
            owed_failure(&txn.systemstore().unwrap(), &collection_id)
                .await
                .unwrap()
                .map(|(index, _)| index),
            Some(unique.id)
        );
        txn.discard().unwrap();

        assert!(
            db.take_reindex_turns(&mut backoff, true).await.is_empty(),
            "a unique clash retried before its maintenance backoff elapsed"
        );
    })
    .unwrap();
}
