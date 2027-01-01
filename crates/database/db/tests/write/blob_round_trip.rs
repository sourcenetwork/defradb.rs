//! A Blob written as base64 reads back as the same bytes, so the block a
//! create stores keeps what the document holds.

use std::sync::Arc;

use db::{DbCollectionProvider, LensedAutoCommitFetcher};
use defra_core::RequestContext;
use query::{QueryExecutor, QueryRequest};

use crate::common::fixture::make_test_db_with_bus;

const BLOB_SDL: &str = "type Recording { title: String audio: Blob }";

const DEFAULT_BLOB_SDL: &str =
    "type Recording { title: String audio: Blob @default(value: \"aGVsbG8=\") }";

#[test]
fn a_blob_written_as_base64_reads_back_as_its_bytes() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        db.add_collection(&RequestContext::ambient(), BLOB_SDL)
            .await
            .unwrap();

        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )));

        let created = runner
            .execute_prepared(
                QueryRequest::new(
                    r#"mutation {
                        add_Recording(input: {title: "talk", audio: "aGVsbG8="}) { _docID }
                    }"#,
                ),
                None,
            )
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);
        let created = serde_json::to_value(&created.data).unwrap();
        assert!(
            created["add_Recording"][0]["_docID"].is_string(),
            "{created:?}"
        );

        let read = runner
            .execute_prepared(
                QueryRequest::new("{ Recording { title audio { hash size bytes } } }"),
                None,
            )
            .await;
        assert!(!read.has_errors(), "{:?}", read.errors);
        let read = serde_json::to_value(&read.data).unwrap();
        assert_eq!(read["Recording"][0]["audio"]["size"], 5);
        assert_eq!(read["Recording"][0]["audio"]["bytes"], "aGVsbG8=");
    })
    .unwrap()
}

#[test]
fn a_blob_default_is_written_from_empty_input_and_reads_back_as_its_bytes() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        db.add_collection(&RequestContext::ambient(), DEFAULT_BLOB_SDL)
            .await
            .unwrap();

        let runner = query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(db::write::autocommit::AutoCommitMutator::new(
            db.clone(),
        )));

        let created = runner
            .execute_prepared(
                QueryRequest::new(
                    r#"mutation { add_Recording(input: {title: "talk"}) { _docID } }"#,
                ),
                None,
            )
            .await;
        assert!(!created.has_errors(), "{:?}", created.errors);

        let read = runner
            .execute_prepared(
                QueryRequest::new("{ Recording { title audio { hash size bytes } } }"),
                None,
            )
            .await;
        assert!(!read.has_errors(), "{:?}", read.errors);
        let read = serde_json::to_value(&read.data).unwrap();
        assert_eq!(read["Recording"][0]["audio"]["size"], 5);
        assert_eq!(read["Recording"][0]["audio"]["bytes"], "aGVsbG8=");
    })
    .unwrap()
}
