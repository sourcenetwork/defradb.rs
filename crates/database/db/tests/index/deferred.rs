//! An index on a counter is deferred: an increment owes the index an update
//! instead of moving the entry, and a read through the index checks owed
//! documents live, so it never sees a stale value (`proofs/tla/DeferredIndex.tla`).

use std::sync::Arc;

use db::{AutoCommitMutator, LensedAutoCommitFetcher, DB};
use document::NormalValue;
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use schema::{IndexKind, IndexedFieldDescription, OrderedIndexDescription};
use storage::corekv::{IterOptions, Iterator as _};
use storage::keys::{IndexDataStoreKey, IndexedField};
use storage::RegolithStore;

mod drop_history;
mod plan_size;
mod requests;
mod upgrade;
mod whole_key_records;

const COLLECTION: &str = "Tallies";

const COLLECTION_SDL: &str = r#"type Tallies { count: Int @crdt(type: "pcounter") name: String }"#;

struct Node {
    db: Arc<DB>,
    queries: Arc<dyn QueryExecutor>,
    index_id: u32,
}

impl Node {
    async fn on(store: RegolithStore, fresh: bool) -> Self {
        let db = Arc::new(DB::open(store).await.unwrap());
        Self::with(db, fresh).await
    }

    /// A node on `db`, whose collection and index already exist.
    async fn on_db(db: Arc<DB>) -> Self {
        Self::with(db, false).await
    }

    async fn with(db: Arc<DB>, fresh: bool) -> Self {
        Self::with_schema(db, fresh, COLLECTION_SDL).await
    }

    async fn with_schema(db: Arc<DB>, fresh: bool, sdl: &str) -> Self {
        let index_id = if fresh {
            db.add_collection(&defra_core::RequestContext::ambient(), sdl)
                .await
                .unwrap();
            db.create_index(
                COLLECTION,
                Some("by_count"),
                vec![IndexedFieldDescription {
                    name: "count".to_string(),
                    descending: false,
                }],
                IndexKind::Ordered(OrderedIndexDescription { unique: false }),
            )
            .await
            .unwrap()
            .id
        } else {
            db.require_collection(COLLECTION).unwrap().schema().indexes[0].id
        };
        let schema = db.require_collection(COLLECTION).unwrap().schema().clone();
        let queries: Arc<dyn QueryExecutor> = Arc::new(
            QueryRunner::new(LensedAutoCommitFetcher::new(Arc::clone(&db)), vec![schema])
                .with_mutator(
                    Arc::new(AutoCommitMutator::new(Arc::clone(&db))) as Arc<dyn DocMutator>
                ),
        );
        Self {
            db,
            queries,
            index_id,
        }
    }

    async fn open() -> Self {
        Self::on(RegolithStore::in_memory().unwrap(), true).await
    }

    async fn run(&self, request: &str) -> serde_json::Value {
        let response = self.queries.execute(QueryRequest::new(request)).await;
        assert!(
            response.errors.is_empty(),
            "{request}: {:?}",
            response.errors
        );
        response.data.unwrap()
    }

    async fn create(&self, name: &str, count: i64) -> String {
        let data = self
            .run(&format!(
                r#"mutation {{ add_Tallies(input: {{name: "{name}", count: {count}}}) {{ _docID }} }}"#
            ))
            .await;
        data["add_Tallies"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    async fn increment(&self, id: &str, by: i64) {
        self.run(&format!(
            r#"mutation {{ update_Tallies(docID: "{id}", input: {{count: {by}}}) {{ _docID }} }}"#
        ))
        .await;
    }

    /// The names a filter through the index returns, in the order it returns them.
    async fn names(&self, filter: &str, order: &str) -> Vec<String> {
        let data = self
            .run(&format!(
                "query {{ Tallies(filter: {filter}, order: {order}) {{ name }} }}"
            ))
            .await;
        data["Tallies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|doc| doc["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// How many stored entries hold `value`.
    async fn stored_at(&self, value: i64) -> usize {
        let short_id = self
            .db
            .require_collection(COLLECTION)
            .unwrap()
            .schema()
            .resolved_root_id();
        let prefix = IndexDataStoreKey::new(
            short_id,
            self.index_id,
            vec![IndexedField::ascending(NormalValue::Int(value))],
        )
        .try_bytes()
        .unwrap();
        count_keys(&self.db, prefix).await
    }

    async fn drain(&self) {
        self.db.drain_deferred_indexes().await.unwrap();
    }
}

async fn count_keys(db: &DB, prefix: Vec<u8>) -> usize {
    let txn = db.new_txn(true).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let mut iter = datastore
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .unwrap();
    let mut count = 0;
    while iter.next().await.unwrap().is_some() {
        count += 1;
    }
    count
}

#[test]
fn a_read_before_the_drain_finds_the_incremented_value() {
    workers::block_on(async {
        let node = Node::open().await;
        let id = node.create("a", 1).await;
        node.increment(&id, 4).await;

        assert_eq!(
            node.stored_at(1).await,
            1,
            "the stored entry is still owed its move"
        );
        assert_eq!(node.names("{count: {_eq: 5}}", "{count: ASC}").await, ["a"]);
        assert!(node
            .names("{count: {_eq: 1}}", "{count: ASC}")
            .await
            .is_empty());

        node.drain().await;
        assert_eq!((node.stored_at(1).await, node.stored_at(5).await), (0, 1));
        assert_eq!(node.names("{count: {_eq: 5}}", "{count: ASC}").await, ["a"]);
    })
    .unwrap();
}

#[test]
fn a_range_read_keeps_its_order_with_owed_documents() {
    workers::block_on(async {
        let node = Node::open().await;
        let a = node.create("a", 10).await;
        node.create("b", 20).await;
        node.create("c", 30).await;
        node.increment(&a, 15).await;

        assert_eq!(
            node.names("{count: {_gt: 12}}", "{count: ASC}").await,
            ["b", "a", "c"]
        );
        assert_eq!(
            node.names("{count: {_gt: 12}}", "{count: DESC}").await,
            ["c", "a", "b"]
        );
        assert_eq!(
            node.names("{count: {_lt: 22}}", "{count: ASC}").await,
            ["b"]
        );
    })
    .unwrap();
}

#[test]
fn concurrent_increments_of_an_indexed_counter_all_land() {
    workers::block_on(async {
        let node = Node::open().await;
        let id = node.create("a", 0).await;
        let conflicts = telemetry::storage_event_count(telemetry::StorageEvent::AbortConflict);

        futures::future::join_all((0..32).map(|_| node.increment(&id, 1))).await;

        assert_eq!(
            telemetry::storage_event_count(telemetry::StorageEvent::AbortConflict),
            conflicts,
            "an increment of an indexed counter reads nothing a concurrent one writes"
        );
        assert_eq!(
            node.names("{count: {_eq: 32}}", "{count: ASC}").await,
            ["a"]
        );
        node.drain().await;
        assert_eq!((node.stored_at(0).await, node.stored_at(32).await), (0, 1));
    })
    .unwrap();
}

#[test]
fn a_deleted_document_leaves_the_index() {
    workers::block_on(async {
        let node = Node::open().await;
        let id = node.create("a", 3).await;
        node.increment(&id, 1).await;
        node.run(&format!(
            r#"mutation {{ delete_Tallies(docID: "{id}") {{ _docID }} }}"#
        ))
        .await;

        assert!(node
            .names("{count: {_eq: 4}}", "{count: ASC}")
            .await
            .is_empty());
        node.drain().await;
        assert_eq!((node.stored_at(3).await, node.stored_at(4).await), (0, 0));
    })
    .unwrap();
}

#[test]
fn dropping_the_index_leaves_no_record_and_no_log() {
    workers::block_on(async {
        let node = Node::open().await;
        let id = node.create("a", 3).await;
        node.increment(&id, 1).await;
        let short_id = node
            .db
            .require_collection(COLLECTION)
            .unwrap()
            .schema()
            .resolved_root_id();

        node.db.drop_index(COLLECTION, "by_count").await.unwrap();

        let records = storage::keys::index_position_prefix(short_id, node.index_id);
        let log = storage::keys::index_pending_log(short_id, node.index_id);
        assert_eq!(count_keys(&node.db, records).await, 0);
        assert_eq!(count_keys(&node.db, log.entry_prefix().to_vec()).await, 0);
    })
    .unwrap();
}

#[test]
fn work_owed_at_a_restart_is_drained_after_it() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let id = {
            let node = Node::on(RegolithStore::open(dir.path()).unwrap(), true).await;
            let id = node.create("a", 1).await;
            node.increment(&id, 2).await;
            node.db.close().await.unwrap();
            id
        };
        let node = Node::on(RegolithStore::open(dir.path()).unwrap(), false).await;
        assert_eq!(
            node.names("{count: {_eq: 3}}", "{count: ASC}").await,
            ["a"],
            "{id}"
        );
        node.drain().await;
        assert_eq!((node.stored_at(1).await, node.stored_at(3).await), (0, 1));
    })
    .unwrap();
}

#[test]
fn a_transaction_reads_its_own_increment_through_the_index() {
    use db::txn::registry::DbTransactionRegistry;
    use query::planner::index_selection::{IndexScanParams, IndexScanType};
    use query::txn::TransactionRegistry;

    workers::block_on(async {
        let node = Node::open().await;
        let id = node.create("a", 1).await;
        let registry = DbTransactionRegistry::new(Arc::clone(&node.db));
        let handle = registry.begin(false).await.unwrap();
        let found = crate::common::owned::in_txn(&registry, &handle, {
            let schema = node.db.require_collection(COLLECTION).unwrap().schema_arc();
            move |ctx| {
                Box::pin(async move {
                    let mut doc = document::Document::new(schema);
                    doc.set_id(document::DocID::from_string(&id).unwrap());
                    doc.edit("count", document::FieldOp::Increment(NormalValue::Int(4)))
                        .unwrap();
                    let mut changed = rapidhash::RapidHashSet::default();
                    changed.insert("count".to_string());
                    ctx.doc_mutator()
                        .unwrap()
                        .update(COLLECTION, doc, changed)
                        .await
                        .unwrap();
                    let at = |value: i64| IndexScanParams {
                        index_name: "by_count".to_string(),
                        scan_type: IndexScanType::ExactMatch {
                            values: vec![NormalValue::Int(value)],
                        },
                        limit: None,
                        offset: 0,
                        value_filter: None,
                        cursor_seek: None,
                    };
                    let fetcher = ctx.doc_fetcher();
                    let new = fetcher.get_by_index_scan(COLLECTION, &at(5)).await.unwrap();
                    let old = fetcher.get_by_index_scan(COLLECTION, &at(1)).await.unwrap();
                    (new.doc_ids().len(), old.doc_ids().len())
                })
            }
        })
        .await;
        registry.commit(&handle).await.unwrap();
        assert_eq!(
            found,
            (1, 0),
            "the transaction's own increment, not the old value"
        );
    })
    .unwrap();
}

#[test]
fn a_unique_index_on_a_counter_keeps_one_winner() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), COLLECTION_SDL)
            .await
            .unwrap();
        db.create_index(
            COLLECTION,
            Some("by_count"),
            vec![IndexedFieldDescription {
                name: "count".to_string(),
                descending: false,
            }],
            IndexKind::Ordered(OrderedIndexDescription { unique: true }),
        )
        .await
        .unwrap();
        let node = Node::on_db(db).await;
        let a = node.create("a", 1).await;
        node.create("b", 2).await;

        let taken = node
            .queries
            .execute(QueryRequest::new(format!(
                r#"mutation {{ update_Tallies(docID: "{a}", input: {{count: 1}}) {{ _docID }} }}"#
            )))
            .await;
        assert!(!taken.errors.is_empty(), "2 is held by b");
        node.increment(&a, 5).await;
        assert_eq!(node.names("{count: {_eq: 6}}", "{count: ASC}").await, ["a"]);
        assert!(node
            .names("{count: {_eq: 1}}", "{count: ASC}")
            .await
            .is_empty());
    })
    .unwrap();
}

#[test]
fn a_drain_does_not_abort_a_transaction_that_read_through_the_index() {
    use db::txn::registry::DbTransactionRegistry;
    use query::planner::index_selection::{IndexScanParams, IndexScanType};
    use query::txn::TransactionRegistry;

    workers::block_on(async {
        let node = Node::open().await;
        let a = node.create("a", 1).await;
        let b = node.create("b", 7).await;
        node.increment(&a, 4).await;
        let registry = DbTransactionRegistry::new(Arc::clone(&node.db));
        let handle = registry.begin(false).await.unwrap();
        let found = crate::common::owned::in_txn(&registry, &handle, move |ctx| {
            Box::pin(async move {
                let at_five = IndexScanParams {
                    index_name: "by_count".to_string(),
                    scan_type: IndexScanType::ExactMatch {
                        values: vec![NormalValue::Int(5)],
                    },
                    limit: None,
                    offset: 0,
                    value_filter: None,
                    cursor_seek: None,
                };
                ctx.doc_fetcher()
                    .get_by_index_scan(COLLECTION, &at_five)
                    .await
                    .unwrap()
                    .doc_ids()
                    .len()
            })
        })
        .await;
        assert_eq!(found, 1, "the owed document is found at its live value");

        node.drain().await;
        assert_eq!(node.stored_at(5).await, 1, "the drain moved the record");

        let schema = node.db.require_collection(COLLECTION).unwrap().schema_arc();
        crate::common::owned::in_txn(&registry, &handle, move |ctx| {
            Box::pin(async move {
                let mut doc = document::Document::new(schema);
                doc.set_id(document::DocID::from_string(&b).unwrap());
                doc.set("name", NormalValue::String("renamed".to_string()))
                    .unwrap();
                let mut changed = rapidhash::RapidHashSet::default();
                changed.insert("name".to_string());
                ctx.doc_mutator()
                    .unwrap()
                    .update(COLLECTION, doc, changed)
                    .await
                    .unwrap();
            })
        })
        .await;
        registry
            .commit(&handle)
            .await
            .expect("the record the read used decides nothing, so the drain is no conflict");
    })
    .unwrap();
}

/// A lens that multiplies `count` by ten, and fails on the document named
/// "poison" while `poison` is set.
#[derive(Default)]
struct TimesTen {
    ids: regolith::sync::HopscotchMap<lens::TransformId, (), rapidhash::fast::RandomState>,
    poison: Arc<std::sync::atomic::AtomicBool>,
    failures: Arc<std::sync::atomic::AtomicUsize>,
    visits: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl lens::TransformStore for TimesTen {
    fn new_isolated_store(&self) -> Arc<dyn lens::TransformStore> {
        Arc::new(Self {
            poison: Arc::clone(&self.poison),
            failures: Arc::clone(&self.failures),
            visits: Arc::clone(&self.visits),
            ..Self::default()
        })
    }

    async fn add(&self, config: lens::LensConfig) -> lens::Result<lens::TransformId> {
        let id = lens::TransformId::new(format!("times-ten-{}", config.lenses.len()));
        self.ids.insert(id.clone(), ());
        Ok(id)
    }

    async fn add_with_id(
        &self,
        id: lens::TransformId,
        _config: lens::LensConfig,
    ) -> lens::Result<()> {
        self.ids.insert(id, ());
        Ok(())
    }

    async fn list(&self) -> lens::Result<rapidhash::RapidHashMap<String, Vec<lens::LensModule>>> {
        Ok(rapidhash::RapidHashMap::default())
    }

    fn transform(
        &self,
        id: &lens::TransformId,
        docs: lens::LensDocStream,
    ) -> lens::Result<lens::LensDocResultStream> {
        use futures::StreamExt;
        if !self.has_transform(id) {
            return Err(lens::Error::TransformNotFound(id.to_string()));
        }
        let (poison, failures) = (Arc::clone(&self.poison), Arc::clone(&self.failures));
        let visits = Arc::clone(&self.visits);
        Ok(Box::pin(docs.map(move |mut doc| {
            visits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if poison.load(std::sync::atomic::Ordering::Relaxed)
                && doc.get("name").and_then(serde_json::Value::as_str) == Some("poison")
            {
                failures.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Err(lens::Error::WasmExecution("poisoned".to_string()));
            }
            if let Some(count) = doc.get("count").and_then(serde_json::Value::as_i64) {
                doc.insert("count".to_string(), serde_json::json!(count * 10));
            }
            Ok(doc)
        })))
    }

    fn inverse(
        &self,
        id: &lens::TransformId,
        docs: lens::LensDocStream,
    ) -> lens::Result<lens::LensDocResultStream> {
        self.transform(id, docs)
    }

    fn has_transform(&self, id: &lens::TransformId) -> bool {
        self.ids.contains_key(id)
    }

    async fn remove(&self, id: &lens::TransformId) -> lens::Result<()> {
        self.ids.remove(id);
        Ok(())
    }
}

/// Stores a document at the collection version `version`, owed to the index,
/// as a peer's increment of a document no one migrated leaves it. Returns its
/// short ID.
async fn seed_owed_at(db: &Arc<DB>, version: &str, name: &str, count: i64) -> u64 {
    let collection = db.require_collection(COLLECTION).unwrap();
    let manager = db::index::IndexManager::from_collection(
        collection.resolved_root_id(),
        collection.schema(),
        &crdt::Crdts::default(),
    )
    .unwrap();
    let mut doc = document::Document::new(collection.schema_arc());
    doc.set_id(document::DocID::new_v0_from_seed(&format!("old-{name}")));
    doc.set("name", NormalValue::String(name.to_string()))
        .unwrap();
    doc.set("count", NormalValue::Int(count)).unwrap();
    doc.set_collection_version_id(version);
    let txn = db.new_txn(false).await.unwrap();
    let datastore = txn.datastore().unwrap();
    let systemstore = txn.systemstore().unwrap();
    let short_id = db::docid::map::next_doc_short_id(&systemstore)
        .await
        .unwrap();
    db::docid::map::set_doc_id_mapping(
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
    short_id
}

#[test]
fn a_drain_indexes_an_old_document_at_its_migrated_value() {
    workers::block_on(async {
        let mut raw = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        raw.set_lens_store(Arc::new(TimesTen::default()));
        let db = Arc::new(raw);
        let node = Node::with(Arc::clone(&db), true).await;
        let v1 = db
            .require_collection(COLLECTION)
            .unwrap()
            .version_id()
            .to_string();
        db.patch_collection(
            &defra_core::RequestContext::default(),
            r#"[{"op":"add","path":"/Tallies/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();
        let v2 = db
            .require_collection(COLLECTION)
            .unwrap()
            .version_id()
            .to_string();
        db.set_migration(
            lens::LensConfig::new(
                &v1,
                &v2,
                lens::LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
            ),
            None,
        )
        .await
        .unwrap();
        seed_owed_at(&db, &v1, "a", 1).await;

        assert_eq!(
            node.names("{count: {_eq: 10}}", "{count: ASC}").await,
            ["a"],
            "a read checks the owed document at its migrated value"
        );
        node.drain().await;
        assert_eq!(
            (node.stored_at(1).await, node.stored_at(10).await),
            (0, 1),
            "the drain indexes the value backfill would"
        );
    })
    .unwrap();
}

/// A version with no transform on its path reads an old document as stored,
/// as the drain indexes it.
#[test]
fn a_read_checks_an_old_document_as_stored_without_a_transform() {
    workers::block_on(async {
        let mut raw = DB::new(RegolithStore::in_memory().unwrap()).unwrap();
        raw.set_lens_store(Arc::new(TimesTen::default()));
        let db = Arc::new(raw);
        let node = Node::with(Arc::clone(&db), true).await;
        let v1 = db
            .require_collection(COLLECTION)
            .unwrap()
            .version_id()
            .to_string();
        db.patch_collection(
            &defra_core::RequestContext::default(),
            r#"[{"op":"add","path":"/Tallies/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
            None,
        )
        .await
        .unwrap();
        seed_owed_at(&db, &v1, "a", 1).await;

        assert_eq!(node.names("{count: {_eq: 1}}", "{count: ASC}").await, ["a"]);
        assert!(node
            .names("{count: {_eq: 10}}", "{count: ASC}")
            .await
            .is_empty());
        node.drain().await;
        assert_eq!((node.stored_at(1).await, node.stored_at(10).await), (1, 0));
    })
    .unwrap();
}

/// A node whose collection moved to a second version through [`TimesTen`],
/// with that lens store, whose switch poisons the migration.
async fn migrated(options: db::DbOptions) -> (Node, String, Arc<TimesTen>) {
    let lenses = Arc::new(TimesTen::default());
    let mut raw = DB::with_options(RegolithStore::in_memory().unwrap(), options).unwrap();
    raw.set_lens_store(Arc::clone(&lenses) as Arc<dyn lens::TransformStore>);
    let db = Arc::new(raw);
    let node = Node::with(Arc::clone(&db), true).await;
    let v1 = db
        .require_collection(COLLECTION)
        .unwrap()
        .version_id()
        .to_string();
    db.patch_collection(
        &defra_core::RequestContext::default(),
        r#"[{"op":"add","path":"/Tallies/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
        None,
    )
    .await
    .unwrap();
    let v2 = db
        .require_collection(COLLECTION)
        .unwrap()
        .version_id()
        .to_string();
    db.set_migration(
        lens::LensConfig::new(
            &v1,
            &v2,
            lens::LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
        ),
        None,
    )
    .await
    .unwrap();
    (node, v1, lenses)
}

#[test]
#[mantra_macros::req_test("defra.collection_version.removed_transform_reindex")]
fn removing_a_transform_preserves_materialized_and_native_values() {
    workers::block_on(async {
        let (node, source_version, _) = migrated(db::DbOptions::default()).await;
        seed_owed_at(&node.db, &source_version, "materialized", 1).await;
        assert_eq!(node.db.materialize_collection(COLLECTION).await.unwrap(), 1);

        let node = Node::on_db(Arc::clone(&node.db)).await;
        node.create("native", 40).await;
        node.db
            .patch_collection(
                &defra_core::RequestContext::default(),
                r#"[{"op":"remove","path":"/Tallies/PreviousVersion/Transform"}]"#,
                None,
            )
            .await
            .unwrap();

        let node = Node::on_db(Arc::clone(&node.db)).await;
        assert_eq!(
            node.names("{count: {_eq: 10}}", "{count: ASC}").await,
            ["materialized"]
        );
        assert_eq!(
            node.names("{count: {_eq: 40}}", "{count: ASC}").await,
            ["native"]
        );
    })
    .unwrap();
}

/// A materialization that finds a settlement stopped part way walks every
/// document again: the settlement's pages moved no document's version
/// (`proofs/tla/MaterializeResume.tla`).
#[test]
fn materializing_after_a_stopped_settlement_advances_every_document() {
    workers::block_on(async {
        let (node, source_version, _) = migrated(db::DbOptions::default()).await;
        let first = seed_owed_at(&node.db, &source_version, "first", 1).await;
        seed_owed_at(&node.db, &source_version, "second", 2).await;
        stop_settlement_after(&node, first).await;

        assert_eq!(node.db.materialize_collection(COLLECTION).await.unwrap(), 2);
    })
    .unwrap();
}

/// A rebuild that writes transformed values back and finds a settlement
/// stopped part way starts over: the settlement's pages wrote nothing back,
/// so resuming its cursor would leave the first document at its source
/// version (`proofs/tla/MaterializeResume.tla`).
#[test]
fn reindexing_with_migrations_after_a_stopped_settlement_writes_back_every_document() {
    workers::block_on(async {
        let (node, source_version, _) = migrated(db::DbOptions::default()).await;
        let first = seed_owed_at(&node.db, &source_version, "first", 1).await;
        seed_owed_at(&node.db, &source_version, "second", 2).await;
        stop_settlement_after(&node, first).await;

        node.db
            .reindex_collection_with_migrations(COLLECTION)
            .await
            .unwrap();

        assert_eq!(node.db.materialize_collection(COLLECTION).await.unwrap(), 0);
    })
    .unwrap();
}

/// Leaves the collection owed a settlement whose pages committed up to
/// `last`, as a settlement a crash stopped there leaves it.
async fn stop_settlement_after(node: &Node, last: u64) {
    let collection_id = node
        .db
        .require_collection(COLLECTION)
        .unwrap()
        .collection_id()
        .to_string();
    let owed = serde_json::json!({ "token": 7, "migration_destination": null, "indexes": null });
    let progress = serde_json::json!({
        "token": 7,
        "stage": { "Walk": { "fence": null, "last": last } },
        "deferred": [node.index_id],
    });
    let txn = node.db.new_txn(false).await.unwrap();
    let systemstore = txn.systemstore().unwrap();
    for (prefix, value) in [("/reindex/owed/", owed), ("/reindex/progress/", progress)] {
        systemstore
            .set(
                format!("{prefix}{collection_id}").as_bytes(),
                &serde_json::to_vec(&value).unwrap(),
            )
            .await
            .unwrap();
    }
    drop(systemstore);
    txn.commit().await.unwrap();
}

impl Node {
    /// Waits until one stored entry holds `value`.
    async fn settled_at(&self, value: i64) {
        let start = std::time::Instant::now();
        while self.stored_at(value).await != 1 {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "the write at {value} drained"
            );
            workers::sleep(std::time::Duration::from_millis(20))
                .unwrap()
                .await;
        }
    }

    /// Waits until the drain task reports a failure.
    async fn failing(&self) {
        let start = std::time::Instant::now();
        while !self
            .db
            .owed_work_status()
            .kind(db::index::deferred::KIND)
            .failing
        {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "the drain task reported the failing document"
            );
            workers::sleep(std::time::Duration::from_millis(20))
                .unwrap()
                .await;
        }
    }

    /// How many entries the index's log holds.
    async fn owed_entries(&self) -> usize {
        let short_id = self
            .db
            .require_collection(COLLECTION)
            .unwrap()
            .schema()
            .resolved_root_id();
        let log = storage::keys::index_pending_log(short_id, self.index_id);
        count_keys(&self.db, log.entry_prefix().to_vec()).await
    }
}

/// A document whose migration fails stays owed at the log's tail, and the
/// documents planned with it drain. Once it migrates, it drains too.
#[test]
fn a_document_that_fails_to_migrate_does_not_hold_back_the_others() {
    workers::block_on(async {
        let (node, v1, lenses) = migrated(db::DbOptions::default()).await;
        let poison = &lenses.poison;
        seed_owed_at(&node.db, &v1, "poison", 1).await;
        seed_owed_at(&node.db, &v1, "a", 2).await;
        let b = node.create("b", 3).await;
        node.increment(&b, 4).await;
        poison.store(true, std::sync::atomic::Ordering::Relaxed);

        let error = node
            .db
            .drain_deferred_indexes()
            .await
            .unwrap_err()
            .to_string();

        let poisoned = document::DocID::new_v0_from_seed("old-poison").to_string();
        assert!(error.contains(&poisoned), "{error}");
        assert_eq!(
            (node.stored_at(2).await, node.stored_at(20).await),
            (0, 1),
            "the old document planned with it drained"
        );
        assert_eq!((node.stored_at(3).await, node.stored_at(7).await), (0, 1));
        assert_eq!(node.stored_at(1).await, 1, "its stale entry stays");
        assert_eq!(node.owed_entries().await, 1, "only it is owed");

        assert!(node.db.drain_deferred_indexes().await.is_err());
        assert_eq!(node.owed_entries().await, 1, "a retry keeps it owed once");

        poison.store(false, std::sync::atomic::Ordering::Relaxed);
        node.drain().await;
        assert_eq!((node.stored_at(1).await, node.stored_at(10).await), (0, 1));
        assert_eq!(node.owed_entries().await, 0);
        assert_eq!(
            node.names("{count: {_gt: 0}}", "{count: ASC}").await,
            ["b", "poison", "a"]
        );
    })
    .unwrap();
}

/// The drain task keeps draining the writes it is asked for while a document
/// fails to migrate, and leaves that document to its retry and the sweep,
/// which never come here.
#[test]
fn the_task_leaves_a_document_that_fails_to_migrate_to_the_sweep() {
    let pool = super::deferred_task::timeless_pool();
    super::deferred_task::on_pool(move || async move {
        let options = db::DbOptions::default().with_pool(pool);
        let (node, v1, lenses) = migrated(options).await;
        lenses
            .poison
            .store(true, std::sync::atomic::Ordering::Relaxed);
        seed_owed_at(&node.db, &v1, "poison", 1).await;
        let b = node.create("b", 3).await;
        let task = super::deferred_task::start_owed_work_on_stopped_clock(&node.db).await;
        node.increment(&b, 4).await;
        node.settled_at(7).await;
        let tried = lenses.failures.load(std::sync::atomic::Ordering::Relaxed);
        assert!(tried > 0, "the settle at start tried it");
        node.increment(&b, 1).await;
        node.settled_at(8).await;

        assert_eq!(
            lenses.failures.load(std::sync::atomic::Ordering::Relaxed),
            tried,
            "a request does not try it again"
        );
        assert_eq!((node.stored_at(1).await, node.owed_entries().await), (1, 1));
        task.abort();
    });
}

/// A document that fails to migrate and is then deleted drains its removal.
#[test]
fn a_document_that_fails_to_migrate_drains_once_deleted() {
    workers::block_on(async {
        let (node, v1, lenses) = migrated(db::DbOptions::default()).await;
        let poison = &lenses.poison;
        seed_owed_at(&node.db, &v1, "poison", 1).await;
        poison.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(node.db.drain_deferred_indexes().await.is_err());

        // As a peer's delete lands, with no migration on its way.
        AutoCommitMutator::new(Arc::clone(&node.db))
            .delete(COLLECTION, &document::DocID::new_v0_from_seed("old-poison"))
            .await
            .unwrap();
        node.drain().await;

        assert_eq!(node.stored_at(1).await, 0);
        assert_eq!(node.owed_entries().await, 0);
    })
    .unwrap();
}

/// A backfill that writes an old document back at its migrated value owes
/// the counter index, and asks for the drain itself.
#[test]
fn a_backfill_write_back_is_drained_with_no_call_to_drain() {
    let pool = super::deferred_task::timeless_pool();
    super::deferred_task::on_pool(move || async move {
        let options = db::DbOptions::default().with_pool(pool);
        let (node, v1, lenses) = migrated(options).await;
        let db = Arc::clone(&node.db);
        lenses
            .poison
            .store(true, std::sync::atomic::Ordering::Relaxed);
        seed_owed_at(&db, &v1, "poison", 5).await;
        let task = super::deferred_task::start_owed_work_on_stopped_clock(&db).await;
        // Only the settle at start tries a document nobody asked for, so once
        // it failed only a request drains what follows.
        node.failing().await;
        lenses
            .poison
            .store(false, std::sync::atomic::Ordering::Relaxed);
        seed_owed_at(&db, &v1, "a", 1).await;
        assert_eq!(node.stored_at(1).await, 1);

        db.create_index(
            COLLECTION,
            Some("by_name"),
            vec![IndexedFieldDescription {
                name: "name".to_string(),
                descending: false,
            }],
            IndexKind::Ordered(OrderedIndexDescription { unique: false }),
        )
        .await
        .unwrap();

        let start = std::time::Instant::now();
        while (node.stored_at(1).await, node.stored_at(10).await) != (0, 1) {
            assert!(
                start.elapsed() < std::time::Duration::from_secs(10),
                "the write-back asked for the drain"
            );
            workers::sleep(std::time::Duration::from_millis(20))
                .unwrap()
                .await;
        }
        task.abort();
    });
}

#[test]
fn a_truncate_leaves_no_record_and_no_log() {
    workers::block_on(async {
        let node = Node::open().await;
        let a = node.create("a", 1).await;
        node.create("b", 2).await;
        node.increment(&a, 4).await;
        let short_id = node
            .db
            .require_collection(COLLECTION)
            .unwrap()
            .schema()
            .resolved_root_id();
        let records = storage::keys::index_position_prefix(short_id, node.index_id);
        let log = storage::keys::index_pending_log(short_id, node.index_id);
        assert_eq!(count_keys(&node.db, records.clone()).await, 2);
        assert_eq!(count_keys(&node.db, log.entry_prefix().to_vec()).await, 1);

        node.db
            .truncate_collection_as(&defra_core::RequestContext::ambient(), COLLECTION, None)
            .await
            .unwrap();

        assert_eq!(count_keys(&node.db, records).await, 0);
        assert_eq!(count_keys(&node.db, log.entry_prefix().to_vec()).await, 0);
        let c = node.create("c", 3).await;
        node.increment(&c, 2).await;
        assert_eq!(node.names("{count: {_eq: 5}}", "{count: ASC}").await, ["c"]);
        node.drain().await;
        assert_eq!((node.stored_at(3).await, node.stored_at(5).await), (0, 1));
        assert_eq!(node.names("{count: {_gt: 0}}", "{count: ASC}").await, ["c"]);
    })
    .unwrap();
}

#[test]
fn a_local_overlay_probe_stops_at_the_first_excess_distinct_id() {
    workers::block_on(async {
        let node = Node::open().await;
        let collection = node.db.require_collection(COLLECTION).unwrap();
        let root = collection.resolved_root_id();
        let manager =
            db::index::IndexManager::from_collection(root, collection.schema(), collection.crdts())
                .unwrap();
        let txn = node.db.new_txn(false).await.unwrap();
        let data = txn.datastore().unwrap();
        let log = storage::keys::index_pending_log(root, node.index_id);
        // The borrowed visitor walks newest first. Only an over-read sees this entry.
        data.append(&log, b"invalid", None).await.unwrap();
        for id in (1u64..=1025).flat_map(|id| [id, id]) {
            data.append(&log, &id.to_be_bytes(), None).await.unwrap();
        }
        let result = manager
            .read_index(
                &data,
                &txn.systemstore().unwrap(),
                None,
                &collection,
                "by_count",
            )
            .await;
        assert!(matches!(
            result,
            Err(db::Error::DeferredIndexOverlayOutgrown {
                count: 1025,
                limit: 1024,
                ..
            })
        ));
        let entries = data.appended(&log).await.unwrap();
        assert_eq!(entries.first().unwrap(), b"invalid");
        assert_eq!(entries.last().unwrap(), &1025u64.to_be_bytes());
    })
    .unwrap();
}

#[test]
fn an_overlay_over_the_limit_falls_back_to_the_collection() {
    super::deferred_task::on_pool(|| async {
        let db = Arc::new(
            DB::open_with_options(
                RegolithStore::in_memory().unwrap(),
                db::DbOptions::default().with_pool(crate::common::worker_io::pool().clone()),
            )
            .await
            .unwrap(),
        );
        let node = Node::with_schema(
            db,
            true,
            r#"type Tallies { count: Int @crdt(type: "pcounter") name: String @fulltext }"#,
        )
        .await;
        let boundary = node.create("boundary", 0).await;
        let first = node.run("query { _cursor { Tallies(first: 1, order: {count: ASC}, filter: {count: {_lt: 3}}) { count } _pageInfo { endCursor } } }").await;
        let token = first["_cursor"]["_pageInfo"]["endCursor"].as_str().unwrap();
        node.create("tally excluded", 2).await;
        let upper = node.run("query { _cursor { Tallies(last: 1, order: {count: ASC}) { count } _pageInfo { endCursor } } }").await;
        let before = upper["_cursor"]["_pageInfo"]["endCursor"].as_str().unwrap();
        let schema = node.db.require_collection(COLLECTION).unwrap().schema_arc();
        let mutator = AutoCommitMutator::new(Arc::clone(&node.db));
        let mut docs = Vec::with_capacity(1025);
        for seq in 0..1025 {
            let mut doc = document::Document::new(Arc::clone(&schema));
            doc.set("name", NormalValue::String(format!("tally {seq}")))
                .unwrap();
            doc.set("count", NormalValue::Int(0)).unwrap();
            docs.push(mutator.create(COLLECTION, doc).await.unwrap().doc_id);
        }
        let mut changed = rapidhash::RapidHashSet::default();
        changed.insert("count".to_string());
        for id in docs {
            let mut doc = document::Document::new(Arc::clone(&schema));
            doc.set_id(id);
            doc.edit("count", document::FieldOp::Increment(NormalValue::Int(1)))
                .unwrap();
            mutator
                .update(COLLECTION, doc, changed.clone())
                .await
                .unwrap();
        }

        // Both the overlay and a collection scan return the same rows. Check
        // that the index actually declined the read before testing the retry.
        {
            let collection = node.db.require_collection(COLLECTION).unwrap();
            let manager = db::index::IndexManager::from_collection(
                collection.resolved_root_id(),
                collection.schema(),
                &crdt::Crdts::default(),
            )
            .unwrap();
            let txn = node.db.new_txn(true).await.unwrap();
            let read = manager
                .read_index(
                    &txn.datastore().unwrap(),
                    &txn.systemstore().unwrap(),
                    None,
                    &collection,
                    "by_count",
                )
                .await;
            assert!(matches!(
                read,
                Err(db::Error::DeferredIndexOverlayOutgrown {
                    count: 1025,
                    limit: 1024,
                    ..
                })
            ));
        }
        let explanation = node
            .run("query @explain(type: execute) { Tallies(filter: {count: {_eq: 1}}) { name } }")
            .await;
        assert_eq!(
            explanation["explain"]["executionSuccess"], true,
            "{explanation}"
        );
        // The saved key still precedes every match, but the ID is no longer visible.
        node.increment(&boundary, 3).await;
        let next = node.run(&format!(r#"query {{ _cursor {{
            Tallies(first: 1, after: "{token}", order: {{count: ASC}}, filter: {{count: {{_lt: 3}}}}) {{ count }}
            _pageInfo {{ hasNext }}
        }} }}"#)).await;
        assert_eq!(
            next["_cursor"]["Tallies"],
            serde_json::json!([{"count": 1}])
        );
        assert_eq!(next["_cursor"]["_pageInfo"]["hasNext"], true);
        let forward = node.run(&format!(r#"query {{ _cursor {{ Tallies(first: 1025, after: "{token}", order: {{count: ASC}}) {{ name }} }} }}"#)).await;
        let backward = node.run(&format!(r#"query {{ _cursor {{ Tallies(last: 1025, before: "{before}", order: {{count: ASC}}) {{ name }} }} }}"#)).await;
        let page = forward["_cursor"]["Tallies"].as_array().unwrap();
        assert_eq!(page.len(), 1025);
        assert_eq!(page, backward["_cursor"]["Tallies"].as_array().unwrap());
        for (seq, row) in page.iter().enumerate() {
            assert_eq!(row["name"], format!("tally {seq}"));
        }
        let rows = node
            .run("query { Tallies(filter: {count: {_eq: 1}}) { name } }")
            .await;
        assert_eq!(rows["Tallies"].as_array().unwrap().len(), 1025);
        // Declining the candidate index must retain both scoring and the row filter.
        let scored = r#"{ Tallies(filter: {count: {_eq: 1}}) {
            name score: BM25(query: "tally", fields: ["name"])
        } }"#;
        let check_scores = |data: serde_json::Value| {
            let rows = data["Tallies"].as_array().unwrap();
            assert_eq!(rows.len(), 1025);
            for row in rows {
                assert_ne!(row["name"], "tally excluded");
                assert!(row["score"].as_f64().unwrap() > 0.0, "{row}");
            }
        };
        check_scores(node.run(scored).await);
        assert_eq!(
            node.names("{count: {_eq: 1}}", "{count: ASC}").await.len(),
            1025
        );
        node.run("query @explain(type: predict) { Tallies(filter: {count: {_eq: 1}}) { name } }")
            .await;
        let compiled = QueryRunner::new(
            LensedAutoCommitFetcher::new(Arc::clone(&node.db)),
            vec![node
                .db
                .require_collection(COLLECTION)
                .unwrap()
                .schema()
                .clone()],
        )
        .with_default_sagax()
        .unwrap();
        let response = compiled.execute(QueryRequest::new(scored)).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        check_scores(response.data.unwrap());
        for (request, expected) in [
            (
                "query { Tallies(filter: {count: {_eq: 1}}) { name } }",
                1025,
            ),
            (
                "query { Tallies(order: {count: ASC}, limit: 1) { name } }",
                1,
            ),
        ] {
            let response = compiled.execute(QueryRequest::new(request)).await;
            assert!(
                response.errors.is_empty(),
                "{request}: {:?}",
                response.errors
            );
            assert_eq!(
                response.data.unwrap()["Tallies"].as_array().unwrap().len(),
                expected
            );
        }
        let updated = node.run(r#"mutation { update_Tallies(filter: {count: {_eq: 1}}, input: {name: "z"}) { name } }"#).await;
        assert_eq!(updated["update_Tallies"].as_array().unwrap().len(), 1025);
    });
}
