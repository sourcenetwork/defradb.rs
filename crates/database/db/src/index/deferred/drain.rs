//! Moving a deferred index's entries to the values its log owes.

use std::sync::Arc;

use rapidhash::RapidHashSet;
use storage::keys::{index_pending_log, index_position_key};

use crate::collection::loader::load_collection_from_systemstore;
use crate::database::DB;
use crate::index::error::{Error, Result};
use crate::index::manager::{IndexType, LiveDocs};
use crate::index::IndexManager;
use crate::owed::{first_page, PageSize, Worked};

/// How many documents the apply reads before it lets the core's other tasks run.
const YIELD_EVERY: u32 = 256;

/// What one drain will apply, read from a snapshot.
pub(crate) struct Plan {
    pub(crate) size: PageSize,
    /// The log positions this page actually read. They need not be dense: a
    /// selective sweep can leave a gap, and only what was read may be removed.
    pub(crate) positions: Vec<u64>,
    pub(crate) docs: Vec<u64>,
}

impl Plan {
    /// How many log rows this page holds.
    pub(crate) fn entries(&self) -> usize {
        self.positions.len()
    }

    /// The contiguous position runs to truncate after the page is applied: a
    /// gap may separate them, and a truncate covers only a range.
    pub(crate) fn runs(&self) -> Vec<std::ops::RangeInclusive<u64>> {
        let mut runs: Vec<std::ops::RangeInclusive<u64>> = Vec::new();
        for position in self.positions.iter().copied() {
            match runs.last_mut() {
                Some(run) if *run.end() + 1 == position => *run = *run.start()..=position,
                _ => runs.push(position..=position),
            }
        }
        runs
    }

    /// Whether the plan stopped at its size, so more may be owed behind it.
    pub(crate) fn full(&self) -> bool {
        self.entries() >= self.size.entries()
    }

    /// Whether carrying all of `carried` would only renumber the plan's
    /// entries. A full plan is still carried, so the entries behind it come forward.
    pub(crate) fn only_renumbers(&self, carried: usize) -> bool {
        carried == self.entries() && !self.full()
    }
}

/// The oldest entries of the log, read on a snapshot. Entries committed after
/// it take later positions, so they stay owed.
pub(crate) async fn plan(
    db: &DB,
    short_id: u32,
    index_id: u32,
    size: PageSize,
) -> Result<Option<Plan>> {
    let snapshot = db.new_txn(true).await?;
    let read = async {
        let datastore = snapshot.datastore()?;
        let log = index_pending_log(short_id, index_id);
        Ok::<_, Error>(first_page(&datastore, &log, size.entries()).await?)
    };
    let entries = read.await;
    let _ = snapshot.discard();
    let entries = entries?;
    if entries.is_empty() {
        return Ok(None);
    }
    let mut positions: Vec<u64> = entries.iter().map(|(position, _)| *position).collect();
    positions.sort_unstable();
    let mut docs: Vec<u64> = entries.into_iter().map(|(_, doc)| doc).collect();
    docs.sort_unstable();
    docs.dedup();
    Ok(Some(Plan {
        size,
        positions,
        docs,
    }))
}

/// Moves the planned entries to their live values, then trims the planned log
/// rows. The position record validates a competing move. The deletion marker
/// and version validate liveness; the field values are only hints. A
/// document that cannot be read or decoded stays owed without blocking others.
pub(crate) async fn apply(
    txn: &mut datastore::BasicTxn,
    name: &str,
    short_id: u32,
    index_id: u32,
    plan: &Plan,
    skip: &RapidHashSet<u64>,
    lens_store: &Arc<dyn lens::TransformStore>,
) -> Result<Worked<Error>> {
    let datastore = txn.datastore();
    let systemstore = txn.systemstore();
    let log = index_pending_log(short_id, index_id);
    // Read inside the transaction, so a drop of the index commits first or
    // makes this run again and find it gone.
    let collection = load_collection_from_systemstore(&systemstore, name).await?;
    let desc = collection.as_ref().and_then(|collection| {
        collection
            .write_indexes()
            .iter()
            .find(|index| index.id == index_id)
            .cloned()
    });
    let (Some(collection), Some(desc)) = (collection, desc) else {
        for run in plan.runs() {
            datastore.truncate_log(&log, run).await?;
        }
        return Ok(Worked {
            moved: plan.docs.clone(),
            progressed: true,
            ..Worked::default()
        });
    };
    let schema = collection.schema();
    let manager = IndexManager::from_indexes(
        short_id,
        schema,
        std::slice::from_ref(&desc),
        collection.crdts(),
    )?;
    let index = manager
        .get_index(&desc.name)
        .ok_or_else(|| Error::Other(format!("index '{}' not found", desc.name)))?;
    let mut live_docs = LiveDocs::new(&collection, &datastore, &systemstore, Some(lens_store));
    let needs_id = crate::index::indexes_doc_id(&desc);
    let mut drained = Worked::default();
    let mut carry = Vec::new();
    let prefix = storage::keys::IndexDataStoreKey::index_prefix(short_id, index_id);
    let mut budget = workers::Budget::new(YIELD_EVERY);
    for &doc in &plan.docs {
        budget.spend(1).await;
        if skip.contains(&doc) {
            carry.push(doc);
            continue;
        }
        let entries = async {
            let live = live_docs.get_for_index(doc, needs_id).await?;
            // Read only once the live value is known, so a document carried
            // forward validates nothing.
            let record = datastore
                .get(&index_position_key(short_id, index_id, doc))
                .await?;
            let frame = super::Frame::new(&prefix, doc);
            let old = frame.recorded(record.as_deref(), &desc)?;
            let new = match live {
                Some(live) => manager.live_entry_keys(index, doc, &live, schema, &frame, &old)?,
                None => Vec::new(),
            };
            Ok::<_, Error>((old, new))
        };
        match entries.await {
            Ok((old, new)) => {
                if let Err(source) =
                    move_entries(&datastore, index, short_id, doc, &prefix, &old, &new).await
                {
                    return Err(named(&systemstore, doc, source).await);
                }
                drained.moved.push(doc);
            }
            // A store failure is no fault of the document's.
            Err(source @ Error::Storage(_)) => {
                return Err(named(&systemstore, doc, source).await);
            }
            Err(source) => {
                drained
                    .failed
                    .push((doc, named(&systemstore, doc, source).await));
                carry.push(doc);
            }
        }
    }
    drained.carried = !carry.is_empty();
    if drained.moved.is_empty() && plan.only_renumbers(carry.len()) {
        return Ok(drained);
    }
    let shrinks = !drained.moved.is_empty() || carry.len() < plan.entries();
    for doc in carry {
        datastore.append(&log, &doc.to_be_bytes(), None).await?;
    }
    for run in plan.runs() {
        datastore.truncate_log(&log, run).await?;
    }
    drained.progressed = shrinks;
    Ok(drained)
}

/// Moves a document's entries from the keys its record names to `new`.
async fn move_entries(
    datastore: &datastore::NamespaceView,
    index: &IndexType,
    short_id: u32,
    doc: u64,
    prefix: &[u8],
    old: &[Vec<u8>],
    new: &[Vec<u8>],
) -> Result<()> {
    if old == new {
        return Ok(());
    }
    for key in old.iter().filter(|key| !new.contains(key)) {
        datastore.delete(key).await?;
    }
    for key in new.iter().filter(|key| !old.contains(key)) {
        datastore.set(key, &[]).await?;
    }
    let index_id = index.description().id;
    let record = index_position_key(short_id, index_id, doc);
    if new.is_empty() {
        datastore.delete(&record).await?;
    } else {
        let frame = super::Frame::new(prefix, doc);
        datastore
            .set(&record, &super::encode_record(&frame, new)?)
            .await?;
    }
    Ok(())
}

/// `source`, naming the document it failed on.
async fn named(systemstore: &datastore::NamespaceView, doc: u64, source: Error) -> Error {
    Error::DeferredDrainDocument {
        doc: document_name(systemstore, doc).await,
        source: Box::new(source),
    }
}

/// The document's DocID for an error, or its short id when that is not to be had.
async fn document_name(systemstore: &datastore::NamespaceView, doc: u64) -> String {
    match crate::docid::map::get_doc_id(systemstore, doc).await {
        Ok(Some(id)) => id,
        _ => format!("with short id {doc}"),
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Arc;

    use document::{DocID, Document, FieldOp, NormalValue};
    use query::DocMutator;
    use rapidhash::{HashSetExt, RapidHashSet};
    use schema::{IndexKind, IndexedFieldDescription, OrderedIndexDescription};
    use storage::RegolithStore;

    use super::*;
    use crate::index::deferred::kind::drain_index;
    use crate::index::deferred::record::{decode_record, encode_keys};
    use crate::index::deferred::Frame;
    use crate::AutoCommitMutator;

    pub(crate) const NAME: &str = "Tallies";

    pub(crate) async fn indexed() -> (Arc<DB>, u32, u32) {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            r#"type Tallies { count: Int @crdt(type: "pcounter") }"#,
        )
        .await
        .unwrap();
        let index = db
            .create_index(
                NAME,
                Some("by_count"),
                vec![IndexedFieldDescription {
                    name: "count".to_string(),
                    descending: false,
                }],
                IndexKind::Ordered(OrderedIndexDescription { unique: false }),
            )
            .await
            .unwrap();
        let short_id = db.require_collection(NAME).unwrap().resolved_root_id();
        (db, short_id, index.id)
    }

    pub(crate) async fn create(db: &Arc<DB>, count: i64) -> DocID {
        let mut doc = Document::new(db.require_collection(NAME).unwrap().schema_arc());
        doc.set("count", NormalValue::Int(count)).unwrap();
        AutoCommitMutator::new(Arc::clone(db))
            .create(NAME, doc)
            .await
            .unwrap()
            .doc_id
    }

    pub(crate) async fn increment(db: &Arc<DB>, id: &DocID) {
        let mut doc = Document::new(db.require_collection(NAME).unwrap().schema_arc());
        doc.set_id(id.clone());
        doc.edit("count", FieldOp::Increment(NormalValue::Int(1)))
            .unwrap();
        let mut changed = RapidHashSet::new();
        changed.insert("count".to_string());
        AutoCommitMutator::new(Arc::clone(db))
            .update(NAME, doc, changed)
            .await
            .unwrap();
    }

    async fn apply_committed(db: &DB, short_id: u32, index_id: u32, plan: Plan) {
        let plan = Arc::new(plan);
        let lens_store = Arc::clone(db.lens_store());
        datastore::transact(
            db.store().as_ref(),
            db.options().retry_options(),
            move |txn| {
                let plan = Arc::clone(&plan);
                let lens_store = Arc::clone(&lens_store);
                Box::pin(async move {
                    apply(
                        txn,
                        NAME,
                        short_id,
                        index_id,
                        &plan,
                        &RapidHashSet::new(),
                        &lens_store,
                    )
                    .await
                    .map_err(datastore::Error::Abort)
                })
            },
        )
        .await
        .unwrap();
    }

    #[test]
    #[mantra_macros::req_test("defra.mutation.json_depth")]
    fn moving_and_rebuilding_preserve_foreign_recorded_keys() {
        workers::block_on(async {
            let (db, short_id, index_id) = indexed().await;
            let collection = db.require_collection(NAME).unwrap();
            let schema = collection.schema();
            let desc = schema
                .indexes
                .iter()
                .find(|index| index.id == index_id)
                .unwrap();
            let manager = IndexManager::from_indexes(
                short_id,
                schema,
                std::slice::from_ref(desc),
                collection.crdts(),
            )
            .unwrap();
            let index = manager.get_index(&desc.name).unwrap();
            let doc = 7;
            let old_key = IndexManager::entry_keys(index, doc, &[vec![NormalValue::Int(1)]])
                .unwrap()
                .pop()
                .unwrap();
            let new_keys =
                IndexManager::entry_keys(index, doc, &[vec![NormalValue::Int(2)]]).unwrap();
            let foreign = b"/i/pk/legacy".to_vec();
            // 12039 encodes as f9 2f 07: its tail is also doc 7's suffix.
            let other = IndexManager::entry_keys(index, 12_039, &[vec![NormalValue::Int(1)]])
                .unwrap()
                .pop()
                .unwrap();
            let old = vec![old_key.clone(), foreign.clone(), other.clone()];
            let txn = db.new_txn(false).await.unwrap();
            let data = txn.datastore().unwrap();
            let record = index_position_key(short_id, index_id, doc);
            let prefix = storage::keys::IndexDataStoreKey::index_prefix(short_id, index_id);
            let frame = Frame::new(&prefix, doc);
            for operation in 0..2 {
                data.set(&foreign, b"preserve").await.unwrap();
                data.set(&other, b"").await.unwrap();
                data.set(&old_key, b"").await.unwrap();
                data.set(&record, &encode_keys(&old)).await.unwrap();
                if operation == 0 {
                    let recorded = data.get(&record).await.unwrap().unwrap();
                    let recorded = frame.recorded(Some(&recorded), desc).unwrap();
                    assert_eq!(recorded, std::slice::from_ref(&old_key));
                    move_entries(&data, index, short_id, doc, &prefix, &recorded, &new_keys)
                        .await
                        .unwrap();
                } else {
                    manager
                        .replace(&data, index, doc, &[vec![NormalValue::Int(2)]])
                        .await
                        .unwrap();
                }
                assert_eq!(
                    data.get(&foreign).await.unwrap().unwrap().as_ref(),
                    b"preserve"
                );
                assert!(data.get(&other).await.unwrap().is_some());
                assert!(data.get(&old_key).await.unwrap().is_none());
                assert!(data.get(&new_keys[0]).await.unwrap().is_some());
                assert_eq!(
                    decode_record(&frame, &data.get(&record).await.unwrap().unwrap()).unwrap(),
                    new_keys
                );
            }
        })
        .unwrap();
    }

    /// An increment that commits after the plan stays owed: the drain
    /// truncates only through the head it planned.
    #[test]
    fn an_increment_after_the_plan_stays_owed() {
        workers::block_on(async {
            let (db, short_id, index_id) = indexed().await;
            let id = create(&db, 1).await;
            increment(&db, &id).await;
            let planned = plan(&db, short_id, index_id, PageSize::default())
                .await
                .unwrap()
                .unwrap();
            increment(&db, &id).await;

            apply_committed(&db, short_id, index_id, planned).await;

            let left = plan(&db, short_id, index_id, PageSize::default())
                .await
                .unwrap();
            assert_eq!(left.map(|plan| plan.docs.len()), Some(1));
        })
        .unwrap();
    }

    /// Two drains of one document: the one that read the position record
    /// before the other moved it runs again instead of leaving an entry behind.
    #[test]
    fn a_drain_that_read_a_moved_record_does_not_commit() {
        workers::block_on(async {
            let (db, short_id, index_id) = indexed().await;
            let id = create(&db, 1).await;
            increment(&db, &id).await;
            let planned = plan(&db, short_id, index_id, PageSize::default())
                .await
                .unwrap()
                .unwrap();
            let mut first = datastore::BasicTxn::new(db.store().as_ref(), 0, false)
                .await
                .unwrap();
            apply(
                &mut first,
                NAME,
                short_id,
                index_id,
                &planned,
                &RapidHashSet::new(),
                db.lens_store(),
            )
            .await
            .unwrap();
            increment(&db, &id).await;

            while drain_index(
                &db,
                NAME,
                index_id,
                &RapidHashSet::new(),
                PageSize::default(),
            )
            .await
            .unwrap()
            .is_some_and(|drained| drained.progressed)
            {}

            assert!(first.commit().await.is_err());
        })
        .unwrap();
    }

    #[test]
    fn a_drain_of_a_document_created_after_truncate_cannot_commit_after_its_removal() {
        workers::block_on(async {
            for truncate in [false, true] {
                let (db, short_id, index_id) = indexed().await;
                let context = defra_core::RequestContext::ambient();
                db.truncate_collection_as(&context, NAME, None)
                    .await
                    .unwrap();
                let id = create(&db, 1).await;
                increment(&db, &id).await;
                let planned = plan(&db, short_id, index_id, PageSize::default())
                    .await
                    .unwrap()
                    .unwrap();
                let mut staged = datastore::BasicTxn::new(db.store().as_ref(), 0, false)
                    .await
                    .unwrap();
                let worked = apply(
                    &mut staged,
                    NAME,
                    short_id,
                    index_id,
                    &planned,
                    &RapidHashSet::new(),
                    db.lens_store(),
                )
                .await
                .unwrap();
                assert_eq!(worked.moved, planned.docs);

                if truncate {
                    db.truncate_collection_as(&context, NAME, None)
                        .await
                        .unwrap();
                } else {
                    assert_eq!(
                        db.purge_by_doc_ids_as(&context, NAME, &[id]).await.unwrap(),
                        1
                    );
                }
                assert!(
                    staged.commit().await.is_err(),
                    "the live read must be invalidated by removal (truncate: {truncate})"
                );
                if !truncate {
                    // Purge leaves the old index entry for its owed drain.
                    let drained = drain_index(
                        &db,
                        NAME,
                        index_id,
                        &RapidHashSet::new(),
                        PageSize::default(),
                    )
                    .await
                    .unwrap()
                    .expect("purge owes the removal of its previously indexed value");
                    assert_eq!(drained.moved, planned.docs);
                }
                let snapshot = datastore::BasicTxn::new(db.store().as_ref(), 0, true)
                    .await
                    .unwrap();
                let datastore = snapshot.datastore();
                let collection = db.require_collection(NAME).unwrap();
                let key = collection.doc_key(planned.docs[0]);
                assert!(
                    !datastore.has(&key).await.unwrap(),
                    "removal did not commit"
                );
                let prefix = storage::keys::IndexDataStoreKey::index_prefix(short_id, index_id);
                let mut entries = datastore
                    .iterator(datastore::IterOptions::new().with_prefix(prefix))
                    .await
                    .unwrap();
                assert!(
                    entries.next().await.unwrap().is_none(),
                    "the stale drain left an entry"
                );
                entries.close().await.unwrap();
            }
        })
        .unwrap();
    }

    /// A drain that fails on one document names it.
    #[test]
    fn a_failed_drain_names_the_document() {
        workers::block_on(async {
            let (db, short_id, index_id) = indexed().await;
            let id = create(&db, 1).await;
            increment(&db, &id).await;
            let doc = plan(&db, short_id, index_id, PageSize::default())
                .await
                .unwrap()
                .unwrap()
                .docs[0];
            let txn = datastore::BasicTxn::new(db.store().as_ref(), 0, false)
                .await
                .unwrap();
            txn.datastore()
                .set(&index_position_key(short_id, index_id, doc), b"bad")
                .await
                .unwrap();
            txn.commit().await.unwrap();

            let error = db.drain_deferred_indexes().await.unwrap_err().to_string();

            assert!(
                error.contains(NAME) && error.contains(&id.to_string()),
                "{error}"
            );
        })
        .unwrap();
    }

    /// A document at an older schema version takes whole writes that leave
    /// its version alone, as a peer's merge does. The drain reads its value
    /// without validating it, so such a write is no conflict.
    #[test]
    fn a_write_to_an_old_version_document_does_not_abort_its_drain() {
        workers::block_on(async {
            let (db, short_id, index_id) = indexed().await;
            let id = create(&db, 1).await;
            increment(&db, &id).await;
            db.patch_collection(
                &defra_core::RequestContext::default(),
                r#"[{"op":"add","path":"/Tallies/Fields/-","value":{"Name":"note","Kind":"String"}}]"#,
                None,
            )
            .await
            .unwrap();
            let planned = plan(&db, short_id, index_id, PageSize::default()).await.unwrap().unwrap();
            let doc_short_id = planned.docs[0];
            let mut first = datastore::BasicTxn::new(db.store().as_ref(), 0, false)
                .await
                .unwrap();
            apply(
                &mut first,
                NAME,
                short_id,
                index_id,
                &planned,
                &RapidHashSet::new(),
                db.lens_store(),
            )
            .await
            .unwrap();

            let collection = db.require_collection(NAME).unwrap();
            let write = datastore::BasicTxn::new(db.store().as_ref(), 0, false)
                .await
                .unwrap();
            let datastore = write.datastore();
            let mut doc = collection
                .read_document_unvalidated(&datastore, doc_short_id)
                .await
                .unwrap()
                .unwrap();
            doc.set("count", NormalValue::Int(7)).unwrap();
            collection
                .put_document_value(&datastore, doc_short_id, &doc, false, None)
                .await
                .unwrap();
            drop(datastore);
            write.commit().await.unwrap();

            first
                .commit()
                .await
                .expect("the drain decided nothing on the document's value");
        })
        .unwrap();
    }

    /// The size doubles while plans come back full, stops at the largest,
    /// and goes back to the smallest once a plan that wrote is short.
    #[test]
    fn the_plan_size_follows_the_backlog() {
        let mut size = PageSize::default();
        let mut sizes = Vec::new();
        for _ in 0..7 {
            size = size.after(true, true);
            sizes.push(size.entries());
        }
        assert_eq!(sizes, [512, 1024, 2048, 4096, 8192, 8192, 8192]);
        assert_eq!(
            size.after(false, false),
            size,
            "a plan that wrote nothing keeps it"
        );
        assert_eq!(size.after(false, true), PageSize::default());
        assert_eq!(
            size.after(true, false).entries(),
            PageSize::LARGEST,
            "a full carry of broken documents still grows"
        );
    }

    /// A full plan of documents that all fail is carried at any size, so
    /// the entries behind it come forward; a short one writes nothing.
    #[test]
    fn only_a_short_plan_only_renumbers() {
        let plan = |size: usize, entries: u64| Plan {
            size: PageSize::of(size),
            positions: (1..=entries).collect(),
            docs: (1..=entries).collect(),
        };
        assert!(plan(8192, 300).only_renumbers(300));
        assert!(!plan(256, 256).only_renumbers(256));
        assert!(!plan(8192, 8192).only_renumbers(8192));
        assert!(!plan(8192, 300).only_renumbers(1));
    }
}
