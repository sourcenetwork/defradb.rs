//! `DbDocFetcher::vector_search` resolving a collection by name, which
//! `read/routing.rs` bypasses with a hardcoded short id.

use crate::common::schema::parsed;
use db::database::DB;
use db::DbDocFetcher;
use db::DbDocMutator;
use document::Document;
use document::NormalValue;
use query::mutator::DocMutator;
use query::runner::DocFetcher;
use schema::CollectionVersion;
use std::sync::Arc;
use storage::RegolithStore;

const COLLECTION: &str = "docs";
const DOCUMENTS: usize = 40;

const DOCS_SDL: &str = r#"type docs { title: String embedding: [Float!] @index(name: "by_embedding", vector: {dimensions: 4, hnsw: {metric: COSINE}}) }"#;

fn schema() -> CollectionVersion {
    parsed(DOCS_SDL)
}

fn vector_at(i: usize) -> Vec<f64> {
    let angle = i as f64 * 0.37;
    vec![angle.sin(), angle.cos(), (angle * 0.5).sin(), 0.25]
}

async fn populated() -> (Arc<DB<RegolithStore>>, u32) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).expect("a database"));
    db.add_collection(&defra_core::RequestContext::ambient(), DOCS_SDL)
        .await
        .expect("the collection must register");

    let index_id = db
        .get_collection(COLLECTION)
        .expect("the collection is readable")
        .expect("the collection exists")
        .get_indexes()
        .iter()
        .find(|index| index.is_vector())
        .expect("the vector index must survive registration")
        .id;

    let txn = db.new_txn(false).await.unwrap();
    let mutator = DbDocMutator::new(db.clone(), txn);
    for i in 0..DOCUMENTS {
        let mut doc = Document::new(schema());
        doc.set("title", NormalValue::String(format!("doc-{i}")))
            .unwrap();
        doc.set("embedding", NormalValue::Float64Array(vector_at(i)))
            .unwrap();
        mutator
            .create(COLLECTION, doc)
            .await
            .expect("the document must be created");
    }
    mutator
        .take_txn()
        .await
        .expect("the mutator still holds its transaction")
        .commit()
        .await
        .unwrap();

    (db, index_id)
}

async fn search(db: &Arc<DB<RegolithStore>>, name: &str, index_id: u32, k: usize) -> Vec<u64> {
    let txn = db.new_txn(false).await.unwrap();
    let fetcher = DbDocFetcher::new(txn);
    fetcher
        .vector_search(name, index_id, &vector_at(3), k, None, true)
        .await
        .expect("the search must resolve the collection")
        .short_ids
}

#[test]
fn the_fetcher_resolves_the_collection_and_searches_its_index() {
    workers::block_on(async {
        let (db, index_id) = populated().await;
        let hits = search(&db, COLLECTION, index_id, 5).await;

        assert_eq!(hits.len(), 5, "k documents must come back");
        let mut distinct = hits.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), hits.len(), "no document twice: {hits:?}");
    })
    .unwrap()
}

#[test]
fn the_nearest_hit_is_the_document_the_query_came_from() {
    workers::block_on(async {
        let (db, index_id) = populated().await;
        let hits = search(&db, COLLECTION, index_id, 3).await;
        let nearest = *hits.first().expect("at least one hit");

        let txn = db.new_txn(true).await.unwrap();
        let fetcher = DbDocFetcher::new(txn);
        let mut stream = fetcher
            .stream_by_doc_short_ids(COLLECTION, &[nearest], false)
            .await
            .expect("the short id must resolve to a document");
        let (document, _) = stream
            .next()
            .await
            .expect("the stream must read")
            .expect("the nearest hit must be a live document");

        assert_eq!(
            document.get("title"),
            Some(&NormalValue::String("doc-3".to_string())),
            "the nearest neighbour of doc-3's own vector must be doc-3"
        );
    })
    .unwrap()
}

/// The search reports the index entries it read, at least one per hit it
/// returns, which is what an execute explain shows as `indexFetches`.
#[test]
fn the_search_counts_the_index_entries_it_reads() {
    workers::block_on(async {
        let (db, index_id) = populated().await;
        let txn = db.new_txn(true).await.unwrap();
        let fetcher = DbDocFetcher::new(txn);
        let candidates = fetcher
            .vector_search(COLLECTION, index_id, &vector_at(3), 5, None, true)
            .await
            .expect("the search must resolve the collection");

        assert_eq!(candidates.short_ids.len(), 5);
        assert!(
            candidates.index_reads >= 5,
            "five hits need at least five entries read, got {}",
            candidates.index_reads
        );
    })
    .unwrap()
}

#[test]
fn an_unknown_index_id_is_an_error() {
    workers::block_on(async {
        let (db, index_id) = populated().await;
        let txn = db.new_txn(true).await.unwrap();
        let fetcher = DbDocFetcher::new(txn);

        let err = fetcher
            .vector_search(COLLECTION, index_id + 99, &vector_at(0), 5, None, true)
            .await
            .expect_err("an unknown index id must fail");
        assert!(
            err.to_string().contains("vector index"),
            "the error must say what was missing, got: {err}"
        );
    })
    .unwrap()
}

#[test]
fn an_unknown_collection_is_an_error() {
    workers::block_on(async {
        let (db, index_id) = populated().await;
        let txn = db.new_txn(true).await.unwrap();
        let fetcher = DbDocFetcher::new(txn);

        assert!(fetcher
            .vector_search("nope", index_id, &vector_at(0), 5, None, true)
            .await
            .is_err());
    })
    .unwrap()
}

#[test]
fn a_query_vector_width_error_keeps_its_engine_detail() {
    workers::block_on(async {
        let (db, index_id) = populated().await;
        let fetcher = DbDocFetcher::new(db.new_txn(true).await.unwrap());
        let error = fetcher
            .vector_search(COLLECTION, index_id, &[1.0, 0.0], 5, None, true)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "vector search: vector index holds 4-dimension vectors, got 2"
        );
    })
    .unwrap();
}

fn unsupported_scan() -> query::planner::index_selection::IndexScanParams {
    use query::planner::index_selection::{IndexScanParams, IndexScanType};
    IndexScanParams {
        index_name: "by_embedding".into(),
        scan_type: IndexScanType::PrefixScan {
            prefix_values: Vec::new(),
            reverse: false,
        },
        limit: None,
        offset: 0,
        value_filter: None,
        cursor_seek: None,
    }
}

#[test]
fn index_read_errors_keep_their_existing_context() {
    workers::block_on(async {
        let (db, _) = populated().await;
        let fetchers: [Box<dyn DocFetcher>; 3] = [
            Box::new(DbDocFetcher::new(db.new_txn(true).await.unwrap())),
            Box::new(db::LensedDocFetcher::new(db.clone(), db.new_txn(true).await.unwrap(),
                Arc::new(lens::MemoryTransformStore::new()))),
            Box::new(db::LensedAutoCommitFetcher::new(db)),
        ];
        for fetcher in fetchers {
            let error = fetcher.get_by_index_scan(COLLECTION, &unsupported_scan()).await
                .expect_err("a vector index has no ordered entries");
            assert_eq!(error.to_string(), "index error: scan_prefix is not supported on full-text or vector indexes: neither stores entries in key order");
        }
    }).unwrap();
}

#[test]
fn streaming_index_errors_keep_their_unprefixed_detail() {
    workers::block_on(async {
        let (db, _) = populated().await;
        let fetchers: [Box<dyn DocFetcher>; 2] = [
            Box::new(db::LensedDocFetcher::new(db.clone(), db.new_txn(true).await.unwrap(),
                Arc::new(lens::MemoryTransformStore::new()))),
            Box::new(db::LensedAutoCommitFetcher::new(db)),
        ];
        for fetcher in fetchers {
            let error = fetcher.stream_index_scan(COLLECTION, &unsupported_scan(), false).await
                .err().expect("a vector index has no ordered stream");
            assert_eq!(error.to_string(), "scan_prefix is not supported on full-text or vector indexes: neither stores entries in key order");
        }
    }).unwrap();
}
