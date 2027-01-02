//! Whether a Blob value's pieces are all this document's on this node, answered
//! without asking any peer and without ending the attempt.

use std::sync::Arc;

use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB,
};
use defra_core::encryption::EncryptionConfig;
use defra_core::{BlobValue, RequestContext};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryRunner};

use super::blob_fetch::FakePeer;
use super::blob_pieces_read::{add_recording, bytes, disown, owned_root, run, LARGE, SDL};
use crate::common::fixture::make_test_db_with_bus;
use crate::common::schema::parsed;

async fn node() -> (Arc<DB>, Arc<dyn QueryExecutor>) {
    let (db, _) = make_test_db_with_bus().await;
    db.add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    let runner = QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(&db)),
        DbCollectionProvider::new_arc(Arc::clone(&db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(&db))),
    )
    .with_mutator(Arc::new(AutoCommitMutator::new(Arc::clone(&db))));
    (db, Arc::new(runner))
}

/// The `local` answer for `request`, which must answer without an error.
async fn local_of(executor: &dyn QueryExecutor, request: &str) -> bool {
    let (data, errors) = run(executor, request).await;
    assert!(errors.is_empty(), "{errors:?}");
    data["Recording"][0]["audio"]["local"]
        .as_bool()
        .unwrap_or_else(|| panic!("audio has no local answer: {data}"))
}

#[test]
fn an_uploaded_value_is_local() {
    workers::block_on(async {
        let (_, executor) = node().await;
        add_recording(executor.as_ref(), "talk", &bytes(LARGE)).await;

        let local = local_of(executor.as_ref(), "{ Recording { audio { local } } }").await;

        assert!(local);
    })
    .unwrap()
}

#[test]
fn a_value_without_its_pieces_is_not_local_and_asks_nobody() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let id = add_recording(executor.as_ref(), "talk", &bytes(LARGE)).await;
        assert_eq!(disown(&db, &id).await, 1);
        let peer = FakePeer::bound_to(&db, true);

        let (data, errors) = run(
            executor.as_ref(),
            "{ Recording { title audio { local size } } }",
        )
        .await;

        assert!(errors.is_empty(), "{errors:?}");
        let audio = &data["Recording"][0]["audio"];
        assert_eq!(audio["local"], serde_json::json!(false));
        assert_eq!(audio["size"], serde_json::json!(LARGE));
        assert_eq!(peer.brought(), (0, 0), "the read asked a peer");
    })
    .unwrap()
}

#[test]
fn anothers_equal_bytes_do_not_make_it_local() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let audio = bytes(LARGE);
        let first = add_recording(executor.as_ref(), "first", &audio).await;
        add_recording(executor.as_ref(), "second", &audio).await;
        assert_eq!(disown(&db, &first).await, 1);

        let request = r#"{ Recording(filter: {title: {_eq: "first"}}) { audio { local } } }"#;
        assert!(!local_of(executor.as_ref(), request).await);

        let request = r#"{ Recording(filter: {title: {_eq: "second"}}) { audio { local } } }"#;
        assert!(local_of(executor.as_ref(), request).await);
    })
    .unwrap()
}

#[test]
fn a_value_fetched_whole_becomes_local() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let audio = bytes(LARGE);
        let id = add_recording(executor.as_ref(), "talk", &audio).await;
        let root = owned_root(&db, &id).await;
        let count = db
            .piece_store()
            .get_list(root)
            .await
            .unwrap()
            .unwrap()
            .len();
        assert!(count > 1);
        assert_eq!(disown(&db, &id).await, 1);
        let peer = FakePeer::bound_to(&db, true);

        let (data, errors) =
            run(executor.as_ref(), "{ Recording { audio { bytes local } } }").await;

        assert!(errors.is_empty(), "{errors:?}");
        let audio_value = &data["Recording"][0]["audio"];
        assert_eq!(audio_value["local"], serde_json::json!(true));
        assert_eq!(peer.brought(), (1, count));
        assert!(local_of(executor.as_ref(), "{ Recording { audio { local } } }").await);
    })
    .unwrap()
}

#[test]
fn an_encrypted_value_is_local_where_it_was_written() {
    workers::block_on(async {
        let (db, executor) = node().await;
        let plain = bytes(LARGE);
        let mut doc = Document::new(parsed(SDL));
        doc.set("title", NormalValue::String("talk".to_owned()))
            .unwrap();
        doc.set("audio", NormalValue::Blob(BlobValue::inline(plain.clone())))
            .unwrap();
        let context = RequestContext::default().with_encryption(Some(EncryptionConfig {
            encrypt_doc: true,
            encrypt_fields: Vec::new(),
        }));
        let created = AutoCommitMutator::new(Arc::clone(&db))
            .create_as(&context, "Recording", doc)
            .await
            .unwrap();
        let id = created.doc_id.to_string();

        assert!(local_of(executor.as_ref(), "{ Recording { audio { local } } }").await);

        assert_eq!(disown(&db, &id).await, 1);
        assert!(!local_of(executor.as_ref(), "{ Recording { audio { local } } }").await);
    })
    .unwrap()
}
