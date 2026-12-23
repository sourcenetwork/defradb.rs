use super::*;
use crate::definition::migration::helpers::{
    cache_migrated_document, cache_migrated_document_with_indexes,
};
use crate::{AutoCommitMutator, DB};
use defra_core::RequestContext;
use query::DocMutator;
use storage::RegolithStore;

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
