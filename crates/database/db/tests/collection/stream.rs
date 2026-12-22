use crate::common::schema::{docs_schema, test_schema, DOCS_SDL, USERS_SDL};
use db::database::DB;
use db::read::autocommit::AutoCommitFetcher;
use db::read::doc::DbDocFetcher;
use db::write::doc::DbDocMutator;
use document::Document;
use document::NormalValue;
use query::fetcher::FieldProjection;
use query::mutator::DocMutator;
use query::runner::DocFetcher;
use std::sync::Arc;
use storage::RegolithStore;

const DOCS_COLLECTION: &str = "docs";

/// Create a DB with a `Users` collection and `n` committed documents,
/// named `user-0`..`user-{n-1}` in insertion order.
async fn fixture_with_docs(n: usize) -> (Arc<DB>, String) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
        .await
        .unwrap();

    for i in 0..n {
        let txn = db.new_txn(false).await.unwrap();
        let mutator = DbDocMutator::new(db.clone(), txn);
        let mut doc = Document::new(test_schema());
        doc.set("name", NormalValue::String(format!("user-{i}")))
            .unwrap();
        mutator.create("Users", doc).await.unwrap();
        let txn = mutator.take_txn().await.unwrap();
        txn.commit().await.unwrap();
    }

    (db, "Users".to_string())
}

async fn fetcher(db: &Arc<DB>) -> DbDocFetcher {
    DbDocFetcher::new(db.new_txn(true).await.unwrap())
}

/// Delete the `n`th document in insertion order.
async fn delete_nth_document(db: &Arc<DB>, collection_name: &str, n: usize) {
    let doc_id = {
        let f = fetcher(db).await;
        let docs = f.get_all(collection_name).await.unwrap();
        docs[n].id().unwrap().clone()
    };

    let txn = db.new_txn(false).await.unwrap();
    let mutator = DbDocMutator::new(db.clone(), txn);
    mutator.delete(collection_name, &doc_id).await.unwrap();
    let txn = mutator.take_txn().await.unwrap();
    txn.commit().await.unwrap();
}

/// Overwrite the `n`th document's blob (in insertion order) with bytes
/// that fail to decode as CBOR.
async fn corrupt_nth_document(db: &Arc<DB>, collection_name: &str, n: usize) {
    let txn = db.new_txn(false).await.unwrap();
    {
        let (collection, datastore, systemstore) =
            db::collection::loader::get_collection_with_lazy_load(&txn, collection_name)
                .await
                .unwrap();
        let entries = collection
            .get_all_with_datastore_short_ids(&datastore, &systemstore, false)
            .await
            .unwrap();
        let doc_short_id = entries[n].0;
        datastore
            .set(&collection.doc_key(doc_short_id), b"not valid cbor")
            .await
            .unwrap();
    }

    txn.commit().await.unwrap();
}

/// The stream must be observationally identical to the eager path.
#[test]
fn stream_matches_get_all_with_deleted_ordering_and_content() {
    workers::block_on(async {
        let (db, collection_name) = fixture_with_docs(5).await;
        let fetcher = fetcher(&db).await;

        let eager = fetcher
            .get_all_with_deleted(&collection_name, false)
            .await
            .unwrap();

        let mut streamed = Vec::new();
        let mut stream = fetcher
            .stream_all_with_deleted(&collection_name, false)
            .await
            .unwrap();
        while let Some(pair) = stream.next().await.unwrap() {
            streamed.push(pair);
        }

        assert_eq!(streamed.len(), eager.len());
        for (s, e) in streamed.iter().zip(eager.iter()) {
            assert_eq!(s.0.id(), e.0.id());
            assert_eq!(s.1, e.1);
        }
    })
    .unwrap()
}

/// Deleted documents interleaved must be skipped identically.
#[test]
fn stream_skips_deleted_when_not_showing_deleted() {
    workers::block_on(async {
        let (db, collection_name) = fixture_with_docs(5).await;
        delete_nth_document(&db, &collection_name, 1).await;
        delete_nth_document(&db, &collection_name, 3).await;
        let fetcher = fetcher(&db).await;

        let mut streamed = Vec::new();
        let mut stream = fetcher
            .stream_all_with_deleted(&collection_name, false)
            .await
            .unwrap();
        while let Some(pair) = stream.next().await.unwrap() {
            streamed.push(pair);
        }

        assert_eq!(streamed.len(), 3);
        assert!(streamed.iter().all(|(_, deleted)| !deleted));
    })
    .unwrap()
}

/// Partial consumption must not error and must not require draining.
#[test]
fn stream_may_be_dropped_after_partial_consumption() {
    workers::block_on(async {
        let (db, collection_name) = fixture_with_docs(100).await;
        let fetcher = fetcher(&db).await;

        let mut stream = fetcher
            .stream_all_with_deleted(&collection_name, false)
            .await
            .unwrap();
        for _ in 0..3 {
            assert!(stream.next().await.unwrap().is_some());
        }
        drop(stream);
    })
    .unwrap()
}

/// A resolution error (not just a raw iterator error) must fuse the
/// stream: polling again after the error must not silently resume from
/// the next entry.
#[test]
fn stream_fuses_after_resolution_error() {
    workers::block_on(async {
        let (db, collection_name) = fixture_with_docs(3).await;
        corrupt_nth_document(&db, &collection_name, 0).await;
        let fetcher = fetcher(&db).await;

        let mut stream = fetcher
            .stream_all_with_deleted(&collection_name, false)
            .await
            .unwrap();

        assert!(stream.next().await.is_err());
        assert!(stream.next().await.unwrap().is_none());
    })
    .unwrap()
}

/// A `docs` document whose `embedding` state is not CBOR, so a read that
/// decodes it fails. Returns the document's short id.
async fn poison_embedding(db: &Arc<DB>) -> u64 {
    let txn = db.new_txn(false).await.unwrap();
    let short_id = {
        let (collection, datastore, systemstore) =
            db::collection::loader::get_collection_with_lazy_load(&txn, DOCS_COLLECTION)
                .await
                .unwrap();
        let short_id = collection
            .get_all_with_datastore_short_ids(&datastore, &systemstore, false)
            .await
            .unwrap()[0]
            .0;
        let mut stored = b"DFV\x01".to_vec();
        stored.extend_from_slice(&2_u32.to_be_bytes());
        for (id, name, state) in [
            (1_u32, "title", &b"\x65hello"[..]),
            (2, "embedding", &[0xff][..]),
        ] {
            stored.extend_from_slice(&id.to_be_bytes());
            stored.push(0); // LWW
            stored.extend_from_slice(&1_u64.to_be_bytes());
            stored.extend_from_slice(&(name.len() as u32).to_be_bytes());
            stored.extend_from_slice(name.as_bytes());
            stored.extend_from_slice(&(state.len() as u32).to_be_bytes());
            stored.extend_from_slice(state);
        }
        datastore
            .set(&collection.doc_key(short_id), &stored)
            .await
            .unwrap();
        short_id
    };
    txn.commit().await.unwrap();
    short_id
}

/// Every stream a fetcher opens decodes only the fields it is told to keep:
/// a document whose unkept field is unreadable still reads, where without the
/// projection the same stream fails on it. The count of fields the document
/// stores survives, for a scan that reports it.
#[test]
fn a_stream_told_its_fields_does_not_decode_the_rest() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), DOCS_SDL)
            .await
            .unwrap();
        let txn = db.new_txn(false).await.unwrap();
        let mutator = DbDocMutator::new(db.clone(), txn);
        let mut doc = Document::new(docs_schema());
        doc.set("title", NormalValue::String("hello".into()))
            .unwrap();
        doc.set("embedding", NormalValue::Float64Array(vec![1.0, 2.0]))
            .unwrap();
        mutator.create(DOCS_COLLECTION, doc).await.unwrap();
        let txn = mutator.take_txn().await.unwrap();
        txn.commit().await.unwrap();
        let short_id = poison_embedding(&db).await;

        let title_only: FieldProjection = Arc::new(["title".to_string()].into_iter().collect());
        for (autocommit, by_short_id) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let open = || async {
                let fetcher: Box<dyn DocFetcher> = if autocommit {
                    Box::new(AutoCommitFetcher::new(db.clone()))
                } else {
                    Box::new(fetcher(&db).await)
                };
                if by_short_id {
                    fetcher
                        .stream_by_doc_short_ids(DOCS_COLLECTION, &[short_id], false)
                        .await
                } else {
                    fetcher
                        .stream_all_with_deleted(DOCS_COLLECTION, false)
                        .await
                }
                .unwrap()
            };

            let mut whole = open().await;
            assert!(
                whole.next().await.is_err(),
                "autocommit: {autocommit}, short id: {by_short_id}"
            );

            let mut projected = open().await;
            projected.set_projection(title_only.clone());
            let (document, _) = projected.next().await.unwrap().expect("the document reads");
            assert_eq!(
                document.get("title").and_then(NormalValue::as_str),
                Some("hello")
            );
            assert!(document.get("embedding").is_none());
            assert_eq!(
                document.unread_fields(),
                1,
                "autocommit: {autocommit}, short id: {by_short_id}"
            );
        }
    })
    .unwrap()
}
