use crate::common::fixture::fixture_with_docs;
use crate::common::schema::{parsed, test_schema, USERS_SDL};
use crate::common::stream::FailingCloseStream;
use crate::common::stream::RecordingStream;
use db::read::lensed::autocommit::stream::LensedAutoCommitDocStream;
use db::LensedAutoCommitFetcher;
use db::DB;
use db::{AutoCommitMutator, Collection};
use defra_core::RequestContext;
use document::{DocID, Document, NormalValue};
use query::doc_stream::DocStream;
use query::mutator::DocMutator;
use query::planner::index_selection::{IndexScanParams, IndexScanType, ScanValueFilter};
use query::runner::DocFetcher;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use storage::RegolithStore;

fn wrapped_stream(
    db: Arc<DB<RegolithStore>>,
    collection: Collection,
    inner: Box<dyn DocStream>,
    closed: Arc<AtomicBool>,
) -> LensedAutoCommitDocStream<RegolithStore> {
    LensedAutoCommitDocStream::new(
        Box::new(RecordingStream { inner, closed }),
        None,
        LensedAutoCommitFetcher::new(db),
        collection,
        false,
        None,
    )
}

/// Draining a stream to exhaustion must close the storage iterator, not just
/// drop it: `release_read_txn` clears `inner`, so a later `ScanNode::close`
/// cannot reach it.
#[test]
fn exhaustion_closes_the_inner_stream() {
    workers::block_on(async {
        let db = fixture_with_docs(3).await;
        let collection = db.get_collection("Users").unwrap().unwrap();
        let closed = Arc::new(AtomicBool::new(false));

        let inner = LensedAutoCommitFetcher::new(db.clone())
            .stream_all_with_deleted("Users", false)
            .await
            .unwrap();
        let mut stream = wrapped_stream(db.clone(), collection, inner, closed.clone());

        while stream.next().await.unwrap().is_some() {}

        assert!(
            closed.load(Ordering::SeqCst),
            "exhaustion dropped the inner stream without closing it"
        );
    })
    .unwrap()
}

/// An explicit close before exhaustion must also reach it.
#[test]
fn explicit_close_closes_the_inner_stream() {
    workers::block_on(async {
        let db = fixture_with_docs(3).await;
        let collection = db.get_collection("Users").unwrap().unwrap();
        let closed = Arc::new(AtomicBool::new(false));

        let inner = LensedAutoCommitFetcher::new(db.clone())
            .stream_all_with_deleted("Users", false)
            .await
            .unwrap();
        let mut stream = wrapped_stream(db.clone(), collection, inner, closed.clone());

        stream.next().await.unwrap();
        stream.close().await.unwrap();

        assert!(closed.load(Ordering::SeqCst));
    })
    .unwrap()
}

#[test]
fn close_propagates_inner_error_and_is_idempotent() {
    workers::block_on(async {
        let db = fixture_with_docs(1).await;
        let collection = db.get_collection("Users").unwrap().unwrap();
        let mut stream = LensedAutoCommitDocStream::new(
            Box::new(FailingCloseStream),
            None,
            LensedAutoCommitFetcher::new(db),
            collection,
            false,
            None,
        );
        assert!(stream
            .close()
            .await
            .unwrap_err()
            .to_string()
            .contains("boom-close"));
        stream.close().await.unwrap();
    })
    .unwrap()
}

/// The scan budget reaches the collection stream through the auto-commit and
/// lens wrappers, so skipped entries spend the caller's slice.
#[test]
fn next_with_budget_reaches_the_collection_stream() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let mutator = AutoCommitMutator::new(db.clone());
        let mut ids = Vec::new();
        for index in 0..5 {
            let mut doc = Document::new(test_schema());
            doc.set("name", NormalValue::String(format!("user-{index}")))
                .unwrap();
            ids.push(mutator.create("Users", doc).await.unwrap().doc_id);
        }
        for id in &ids {
            mutator.delete("Users", id).await.unwrap();
        }

        let mut stream = LensedAutoCommitFetcher::new(db)
            .stream_all_with_deleted("Users", false)
            .await
            .unwrap();
        let mut budget = workers::Budget::new(2);
        {
            let mut next = std::pin::pin!(stream.next_with_budget(&mut budget));
            assert!(futures::poll!(next.as_mut()).is_pending());
        }
        stream.close().await.unwrap();
    })
    .unwrap()
}

const INDEXED_USERS_SDL: &str = "type Users { name: String @index(name: \"by_name\") }";

async fn indexed_users() -> (Arc<DB<RegolithStore>>, Vec<u64>, Vec<DocID>) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&RequestContext::ambient(), INDEXED_USERS_SDL)
        .await
        .unwrap();
    let schema = parsed(INDEXED_USERS_SDL);
    let mutator = AutoCommitMutator::new(db.clone());
    let mut doc_ids = Vec::new();
    for index in 0..5 {
        let mut doc = Document::new(schema.clone());
        doc.set("name", NormalValue::String(format!("user-{index}")))
            .unwrap();
        doc_ids.push(mutator.create("Users", doc).await.unwrap().doc_id);
    }
    let params = IndexScanParams {
        index_name: "by_name".to_owned(),
        scan_type: IndexScanType::PrefixScan {
            prefix_values: Vec::new(),
            reverse: false,
        },
        limit: None,
        offset: 0,
        value_filter: None,
        cursor_seek: None,
    };
    let scan = LensedAutoCommitFetcher::new(db.clone())
        .get_by_index_scan("Users", &params)
        .await
        .unwrap();
    (db, scan.doc_short_ids().unwrap().to_vec(), doc_ids)
}

/// Missing documents still spend the short-ID stream's caller budget.
#[test]
fn next_with_budget_reaches_the_short_id_stream() {
    workers::block_on(async {
        let (db, short_ids, doc_ids) = indexed_users().await;
        let mutator = AutoCommitMutator::new(db.clone());
        for id in &doc_ids[..4] {
            mutator.delete("Users", id).await.unwrap();
        }

        let mut stream = LensedAutoCommitFetcher::new(db.clone())
            .stream_by_doc_short_ids("Users", &short_ids, false)
            .await
            .unwrap();
        let mut budget = workers::Budget::new(2);
        {
            let mut next = std::pin::pin!(stream.next_with_budget(&mut budget));
            assert!(futures::poll!(next.as_mut()).is_pending());
        }
        stream.close().await.unwrap();
    })
    .unwrap()
}

/// Filtered index entries still spend the index stream's caller budget.
#[test]
fn next_with_budget_reaches_the_index_stream() {
    workers::block_on(async {
        let (db, _, _) = indexed_users().await;
        let params = IndexScanParams {
            index_name: "by_name".to_owned(),
            scan_type: IndexScanType::PrefixScan {
                prefix_values: Vec::new(),
                reverse: false,
            },
            limit: None,
            offset: 0,
            value_filter: Some(ScanValueFilter::Like("missing-*".to_owned())),
            cursor_seek: None,
        };

        let mut filtered = LensedAutoCommitFetcher::new(db)
            .stream_index_scan("Users", &params, false)
            .await
            .unwrap()
            .unwrap();
        let mut budget = workers::Budget::new(2);
        {
            let mut next = std::pin::pin!(filtered.next_with_budget(&mut budget));
            assert!(futures::poll!(next.as_mut()).is_pending());
        }
        filtered.close().await.unwrap();
    })
    .unwrap()
}
