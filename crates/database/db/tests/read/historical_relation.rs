//! A historical relation read at a parent version that has no recorded
//! cutoff, as every version written before cutoffs were recorded has.
//!
//! regolith refuses a put or delete of a commit-ordered log key and has no way
//! to drop a once key, so a store holding such a version cannot be written
//! through the store API here. The fetcher's side is checked with a CID that
//! has no position for the parent (the related document's own CID), and the
//! renderer's side with a fetcher that has no position for any version.

use std::sync::Arc;

use async_trait::async_trait;
use db::{AutoCommitMutator, DbCollectionProvider, LensedAutoCommitFetcher, DB};
use document::Document;
use query::doc_stream::DocStream;
use query::error::Result;
use query::fetcher::{AnchoredDocument, CommitsQueryOptions, HistoricalAnchor};
use query::{DocFetcher, FetchByIdsResult, QueryExecutor, QueryRequest};
use serde_json::{json, Value};
use storage::RegolithStore;

const SDL: &str = "type Book { name: String rating: Float author: Author } \
                   type Author { name: String age: Int published: [Book] }";

/// The database's fetcher, except that it has no recorded position for any
/// parent version, as for a version written before positions were recorded.
struct Unrecorded(LensedAutoCommitFetcher);

#[async_trait]
impl DocFetcher for Unrecorded {
    async fn get_all(&self, collection_name: &str) -> Result<Vec<Document>> {
        self.0.get_all(collection_name).await
    }

    async fn get_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Vec<(Document, bool)>> {
        self.0
            .get_all_with_deleted(collection_name, show_deleted)
            .await
    }

    async fn stream_all_with_deleted(
        &self,
        collection_name: &str,
        show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.0
            .stream_all_with_deleted(collection_name, show_deleted)
            .await
    }

    async fn stream_by_doc_ids(
        &self,
        _collection_name: &str,
        _doc_ids: &[String],
    ) -> Result<Option<Box<dyn DocStream>>> {
        Ok(None)
    }

    async fn stream_by_doc_short_ids(
        &self,
        collection_name: &str,
        doc_short_ids: &[u64],
        show_deleted: bool,
    ) -> Result<Box<dyn DocStream>> {
        self.0
            .stream_by_doc_short_ids(collection_name, doc_short_ids, show_deleted)
            .await
    }

    async fn get_by_ids(&self, collection_name: &str, ids: &[String]) -> Result<FetchByIdsResult> {
        self.0.get_by_ids(collection_name, ids).await
    }

    async fn get_by_field_value(
        &self,
        collection_name: &str,
        field_name: &str,
        value: &str,
    ) -> Result<Vec<Document>> {
        self.0
            .get_by_field_value(collection_name, field_name, value)
            .await
    }

    async fn get_commits(&self, options: &CommitsQueryOptions) -> Result<Vec<document::CommitRow>> {
        self.0.get_commits(options).await
    }

    async fn get_documents_at_cid(
        &self,
        collection: &Arc<schema::CollectionVersion>,
        cid: &str,
        expected_doc_id: Option<&str>,
        caller_identity: Option<&identity::Did>,
    ) -> Result<Vec<Document>> {
        self.0
            .get_documents_at_cid(collection, cid, expected_doc_id, caller_identity)
            .await
    }

    async fn get_document_at_anchor(
        &self,
        _collection: &Arc<schema::CollectionVersion>,
        _doc_id: &str,
        _anchor: HistoricalAnchor<'_>,
        _reader: Option<&identity::Did>,
    ) -> Result<AnchoredDocument> {
        Ok(AnchoredDocument::Unrecorded)
    }
}

async fn run(runner: &query::QueryRunner, request: String) -> Value {
    let response = runner.execute(QueryRequest::new(request)).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.unwrap()
}

#[test]
#[mantra_macros::req_test("go.query.one_to_many.time-travel")]
fn a_version_without_a_recorded_cutoff_reads_the_current_related_document() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())));

        let author = run(
            &runner,
            r#"mutation { add_Author(input: {name: "John", age: 65}) { _docID _version { cid } } }"#
                .into(),
        )
        .await;
        let author_id = author["add_Author"][0]["_docID"].as_str().unwrap().to_string();
        let author_cid = author["add_Author"][0]["_version"][0]["cid"]
            .as_str()
            .unwrap()
            .to_string();
        let book = run(
            &runner,
            format!(
                r#"mutation {{ add_Book(input: {{name: "Book", rating: 4.9, author: "{author_id}"}}) {{ _docID _version {{ cid }} }} }}"#
            ),
        )
        .await;
        let book_id = book["add_Book"][0]["_docID"].as_str().unwrap().to_string();
        let book_cid = book["add_Book"][0]["_version"][0]["cid"]
            .as_str()
            .unwrap()
            .to_string();
        run(
            &runner,
            format!(r#"mutation {{ update_Author(docID: "{author_id}", input: {{age: 66}}) {{ age }} }}"#),
        )
        .await;
        let at_cid = format!(
            r#"query {{ Book(cid: "{book_cid}", docID: "{book_id}") {{ rating author {{ name age }} }} }}"#
        );
        assert_eq!(
            run(&runner, at_cid.clone()).await,
            json!({ "Book": [{ "rating": 4.9, "author": { "name": "John", "age": 65 } }] }),
            "a recorded cutoff reads the author as the book version saw it"
        );

        let authors = Arc::new(
            db.get_collection("Author")
                .unwrap()
                .expect("the Author collection")
                .schema()
                .clone(),
        );
        let fetcher = LensedAutoCommitFetcher::new(db.clone());
        let recorded = fetcher
            .get_document_at_anchor(
                &authors,
                &author_id,
                HistoricalAnchor {
                    cid: &book_cid,
                    doc_id: &book_id,
                },
                None,
            )
            .await
            .unwrap();
        assert!(matches!(recorded, AnchoredDocument::At(_)), "{recorded:?}");
        let unrecorded = fetcher
            .get_document_at_anchor(
                &authors,
                &author_id,
                HistoricalAnchor {
                    cid: &author_cid,
                    doc_id: &book_id,
                },
                None,
            )
            .await
            .unwrap();
        assert!(
            matches!(unrecorded, AnchoredDocument::Unrecorded),
            "a CID with no position for the book is unrecorded, not absent: {unrecorded:?}"
        );

        let unrecorded_runner = query::QueryRunner::with_provider(
            Unrecorded(LensedAutoCommitFetcher::new(db.clone())),
            DbCollectionProvider::new_arc(db.clone()),
        );
        assert_eq!(
            run(&unrecorded_runner, at_cid).await,
            json!({ "Book": [{ "rating": 4.9, "author": { "name": "John", "age": 66 } }] }),
            "a version without a recorded cutoff reads the current author, not null"
        );
    })
    .unwrap()
}
