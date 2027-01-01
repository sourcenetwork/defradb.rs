use super::*;
use crate::definition::migration::helpers::{
    cache_migrated_document, cache_migrated_document_with_indexes,
};
use crate::{AutoCommitMutator, DB};
use async_trait::async_trait;
use defra_core::RequestContext;
use futures::StreamExt;
use lens::{
    LensConfig, LensDocResultStream, LensDocStream, LensModule, MemoryTransformStore, TransformId,
    TransformStore,
};
use query::DocMutator;
use rapidhash::RapidHashMap;
use storage::RegolithStore;

/// A lens store whose every lens gives an entry the title `lensed`.
#[derive(Default)]
struct RewritesTitle {
    inner: MemoryTransformStore,
}

#[async_trait]
impl TransformStore for RewritesTitle {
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
            doc.insert("title".into(), serde_json::json!("lensed"));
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

async fn entry(proof: bool) -> (Arc<DB>, Collection, Document) {
    let db = Arc::new(DB::open(RegolithStore::in_memory().unwrap()).await.unwrap());
    let sdl = if proof {
        "type Entry @proofHistory { title: String }"
    } else {
        "type Entry { title: String }"
    };
    db.add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let collection = db.get_collection("Entry").unwrap().unwrap();
    let mut doc = Document::new(collection.schema_arc());
    doc.set("title", NormalValue::String("old".into())).unwrap();
    let created = AutoCommitMutator::new(db.clone())
        .create("Entry", doc)
        .await
        .unwrap();
    let mut projection = Document::with_id(created.doc_id, collection.schema_arc());
    projection
        .set("title", NormalValue::String("new".into()))
        .unwrap();
    projection.clean();
    (db, collection, projection)
}

#[test]
fn proof_rewrite_preserves_the_part_until_a_fresh_winner() {
    workers::block_on(async {
        let (db, collection, doc) = entry(true).await;
        let txn = db.new_txn(false).await.unwrap();
        let store = txn.datastore().unwrap();
        let system = txn.systemstore().unwrap();
        let id = collection.resolve_doc_short_id(&system, doc.id().unwrap()).await.unwrap().unwrap();
        let key = collection.doc_key(id);
        let before = store.get(&key).await.unwrap().unwrap();
        let title = collection.part_ids(&store).await.unwrap().unwrap()["title"];
        let old = StoredDocument::decode(&before).unwrap();
        assert_eq!(old.fields[&title].kind, ValueKind::LwwCid);
        assert!(!doc.get_field_value("title").unwrap().is_dirty());
        collection.put_document_value(&store, id, &doc, false, None).await.unwrap();
        assert_eq!(store.get(&key).await.unwrap().unwrap(), before);

        let mut orders = Priorities::default();
        orders.insert("title".into(), FieldOrder {
            priority: 7,
            raw_value: Some(b"cnew".to_vec()),
            winner_digest: Some([42; 32]),
        });
        collection.put_document_value(&store, id, &doc, false, Some(&orders)).await.unwrap();
        let after = StoredDocument::decode(&store.get(&key).await.unwrap().unwrap()).unwrap();
        let part = &after.fields[&title];
        assert_eq!(part.priority, 7);
        assert_eq!(crdt::field::LwwField::winner_digest(part.part()), Some(&[42; 32]));
        assert_eq!(part.materialize(collection.crdts()), Some(NormalValue::String("new".into())));

        let empty = Document::new(collection.schema_arc());
        let absent = collection.prepare_document_value(&store, id, &empty, true, None, &[]).await.unwrap();
        assert!(!StoredDocument::decode(&absent.bytes).unwrap().fields.contains_key(&title));
        assert!(matches!(collection.prepare_document_value(&store, id, &doc, true, None, &[]).await,
            Err(Error::InvalidDocument(message)) if message == "proof field is missing its winner CID"));
    }).unwrap();
}

#[test]
fn changed_lens_stays_visible_without_discarding_ordinary_replacements() {
    workers::block_on(async {
        for proof in [true, false] {
            let (db, collection, doc) = entry(proof).await;
            let txn = db.new_txn(false).await.unwrap();
            let store = txn.datastore().unwrap();
            let system = txn.systemstore().unwrap();
            let id = collection
                .resolve_doc_short_id(&system, doc.id().unwrap())
                .await
                .unwrap()
                .unwrap();
            collection
                .store_document_version(&store, id, "before")
                .await
                .unwrap();
            if proof {
                assert!(!cache_migrated_document_with_indexes(
                    &store,
                    &system,
                    &collection,
                    &doc,
                    None
                )
                .await
                .unwrap());
            }
            assert_eq!(
                cache_migrated_document(&store, &system, &collection, &doc)
                    .await
                    .unwrap(),
                !proof
            );
            let expected = if proof {
                "before"
            } else {
                collection.version_id()
            };
            assert_eq!(
                collection
                    .load_version(&store, id)
                    .await
                    .unwrap()
                    .as_deref(),
                Some(expected)
            );
            let bytes = store.get(&collection.doc_key(id)).await.unwrap().unwrap();
            let stored = crdt::stored::document_from_storage(
                &bytes,
                collection.schema_arc(),
                collection.crdts(),
            )
            .unwrap();
            let title = if proof { "old" } else { "new" };
            assert_eq!(
                stored.get("title"),
                Some(&NormalValue::String(title.into()))
            );
        }
    })
    .unwrap();
}

/// An entry stored under the first version of its collection, read as the
/// current version, which gives every field another part ID. With `lens`, the
/// change of version rewrites the title.
async fn older_entry(lens: bool) -> (Arc<DB>, Collection, Document, u64) {
    let mut raw = DB::open(RegolithStore::in_memory().unwrap()).await.unwrap();
    raw.set_lens_store(Arc::new(RewritesTitle::default()));
    let db = Arc::new(raw);
    let ambient = RequestContext::ambient();
    db.add_collection(
        &ambient,
        "type Entry @proofHistory { title: String note: String created: DateTime tags: [String] emptyTags: [String!] }",
    )
    .await
    .unwrap();
    let first = db.get_collection("Entry").unwrap().unwrap();
    let mut doc = Document::new(first.schema_arc());
    doc.set("title", NormalValue::String("old".into())).unwrap();
    doc.set("note", NormalValue::String("keep".into())).unwrap();
    doc.set(
        "created",
        NormalValue::Time(chrono::DateTime::parse_from_rfc3339("2024-01-01T00:00:00Z").unwrap()),
    )
    .unwrap();
    doc.set(
        "tags",
        NormalValue::StringArray(vec!["a".into(), "b".into()]),
    )
    .unwrap();
    doc.set("emptyTags", NormalValue::StringArray(vec![]))
        .unwrap();
    let created = AutoCommitMutator::new(db.clone())
        .create("Entry", doc)
        .await
        .unwrap();
    db.patch_collection(
        &ambient,
        r#"[{"op":"add","path":"/Entry/Fields/-","value":{"Name":"extra","Kind":"String"}}]"#,
        lens.then(|| LensConfig::new("", "", LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()))),
    )
    .await
    .unwrap();
    let current = db.get_collection("Entry").unwrap().unwrap();
    assert_ne!(current.version_id(), first.version_id());
    let txn = db.new_txn(true).await.unwrap();
    let store = txn.datastore().unwrap();
    let doc_id = DocID::from_string(&created.doc_id.to_string()).unwrap();
    let short_id = current
        .resolve_doc_short_id(&txn.systemstore().unwrap(), &doc_id)
        .await
        .unwrap()
        .unwrap();
    let before = first.part_ids(&store).await.unwrap().unwrap();
    let after = current.part_ids(&store).await.unwrap().unwrap();
    assert_ne!(before["title"], after["title"]);
    let mut projection = current
        .get_with_datastore(&store, short_id, &doc_id)
        .await
        .unwrap()
        .unwrap();
    projection.clean();
    (db, current, projection, short_id)
}

/// The stored parts by field name, and the version they are stored under.
async fn stored_entry(
    db: &DB,
    collection: &Collection,
    short_id: u64,
) -> (StoredDocument, Option<String>) {
    let txn = db.new_txn(true).await.unwrap();
    let store = txn.datastore().unwrap();
    let bytes = store
        .get(&collection.doc_key(short_id))
        .await
        .unwrap()
        .unwrap();
    (
        StoredDocument::decode(&bytes).unwrap(),
        collection.load_version(&store, short_id).await.unwrap(),
    )
}

fn part_named<'stored>(stored: &'stored StoredDocument, name: &str) -> &'stored StoredField {
    stored
        .fields
        .values()
        .find(|part| part.name == name)
        .unwrap()
}

/// A partial update of a document stored at an older version moves it to the
/// current one, and every field it does not write keeps its winner.
#[test]
fn an_update_of_an_older_version_carries_the_other_proof_parts() {
    workers::block_on(async {
        for written in [&["note"][..], &["title"], &["title", "note"]] {
            let (db, collection, mut doc, short_id) = older_entry(false).await;
            let (before, _) = stored_entry(&db, &collection, short_id).await;
            for name in written {
                doc.set(*name, NormalValue::String("new".into())).unwrap();
            }
            let modified = written.iter().map(|name| name.to_string()).collect();
            AutoCommitMutator::new(db.clone())
                .update("Entry", doc, modified)
                .await
                .unwrap();
            let (after, version) = stored_entry(&db, &collection, short_id).await;
            assert_eq!(version.as_deref(), Some(collection.version_id()));
            for name in ["title", "note"] {
                let (old, new) = (part_named(&before, name), part_named(&after, name));
                if !written.contains(&name) {
                    assert_eq!(new, old, "{written:?}");
                    continue;
                }
                assert_eq!(
                    new.materialize(collection.crdts()),
                    Some(NormalValue::String("new".into())),
                    "{written:?}"
                );
                assert_ne!(
                    crdt::field::LwwField::winner_digest(new.part()),
                    crdt::field::LwwField::winner_digest(old.part()),
                    "{written:?}"
                );
            }
        }
    })
    .unwrap();
}

/// An unchanged projection of a document stored at an older version is written
/// back at the current one with every winner intact.
#[test]
fn an_unchanged_projection_of_an_older_version_is_written_back() {
    workers::block_on(async {
        let (db, collection, doc, short_id) = older_entry(false).await;
        let (before, _) = stored_entry(&db, &collection, short_id).await;
        let txn = db.new_txn(false).await.unwrap();
        assert!(cache_migrated_document(
            &txn.datastore().unwrap(),
            &txn.systemstore().unwrap(),
            &collection,
            &doc
        )
        .await
        .unwrap());
        txn.force_commit().await.unwrap();
        let (after, version) = stored_entry(&db, &collection, short_id).await;
        assert_eq!(version.as_deref(), Some(collection.version_id()));
        for name in ["title", "note"] {
            assert_eq!(part_named(&after, name), part_named(&before, name));
        }
    })
    .unwrap();
}

/// A lens change to a field the update does not write goes into the update's
/// block with a winner of its own, since the lens no longer runs afterwards.
#[test]
#[mantra_macros::req_test("defra.retention.checkpoint")]
fn an_update_carries_a_lens_change_to_another_proof_field() {
    workers::block_on(async {
        for note in ["new", "keep"] {
            let (db, collection, mut doc, short_id) = older_entry(true).await;
            let (before, _) = stored_entry(&db, &collection, short_id).await;
            doc.set("note", NormalValue::String(note.into())).unwrap();
            AutoCommitMutator::new(db.clone())
                .update("Entry", doc, ["note".to_string()].into_iter().collect())
                .await
                .unwrap();
            let (after, version) = stored_entry(&db, &collection, short_id).await;
            assert_eq!(version.as_deref(), Some(collection.version_id()));
            for field in ["created", "tags", "emptyTags"]
                .into_iter()
                .chain((note == "keep").then_some("note"))
            {
                assert_eq!(
                    crdt::field::LwwField::winner_digest(part_named(&before, field).part()),
                    crdt::field::LwwField::winner_digest(part_named(&after, field).part()),
                    "{field}"
                );
            }
            let title = part_named(&after, "title");
            assert_eq!(
                title.materialize(collection.crdts()),
                Some(NormalValue::String("lensed".into()))
            );
            assert_eq!(title.priority, part_named(&before, "title").priority + 1);
            assert_ne!(
                crdt::field::LwwField::winner_digest(title.part()),
                crdt::field::LwwField::winner_digest(part_named(&before, "title").part())
            );
        }
    })
    .unwrap();
}
