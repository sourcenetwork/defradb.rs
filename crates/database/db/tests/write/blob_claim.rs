//! A write can name a `Blob` value its writer uploaded before, by `{hash, size}`.

use std::sync::Arc;

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use db::write::autocommit::AutoCommitMutator;
use db::write::blob_writer::{BlobWriter, WrittenBlob};
use db::{DbCollectionProvider, LensedAutoCommitFetcher, DB};
use defra_core::{BlobValue, RequestContext};
use document::{DocID, NormalValue};
use pieces::PieceSizes;
use query::mutator::DocMutator;
use query::{QueryExecutor, QueryLimits};
use serde_json::Value;

use crate::blob_pieces_read::{bytes, decoded, run, LARGE, SDL};
use crate::common::fixture::make_test_db_with_bus;

/// The smallest piece sizes a field may ask for, so its cut differs from an upload's.
const SMALL_PIECES_SDL: &str =
    "type Recording { title: String audio: Blob @pieces(min: 4, avg: 4, max: 4) }";

async fn node(sdl: &str) -> (Arc<DB>, Arc<dyn QueryExecutor>) {
    let (db, _) = make_test_db_with_bus().await;
    db.add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let runner = Arc::new(
        query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())))
        .with_query_limits(QueryLimits {
            max_blob_response_bytes: 0,
            ..QueryLimits::default()
        }),
    );
    (db, runner)
}

async fn upload(db: &DB, uploader: &str, value: &[u8]) -> WrittenBlob {
    let mut writer = BlobWriter::new(db.piece_store().clone(), PieceSizes::DEFAULT).unwrap();
    writer.write(value).await.unwrap();
    writer.finish_upload(uploader).await.unwrap()
}

/// The input that names `value` without its bytes.
fn named(value: &WrittenBlob) -> String {
    format!(
        r#"{{hash: "{}", size: {}}}"#,
        value.id.to_cid(),
        value.id.size()
    )
}

/// Runs a request that must succeed.
async fn answer(executor: &dyn QueryExecutor, request: &str) -> Value {
    let (data, errors) = run(executor, request).await;
    assert!(errors.is_empty(), "{errors:?}");
    data
}

/// Creates a document whose audio is `audio`, written as GraphQL input. Answers its ID.
async fn add(executor: &dyn QueryExecutor, arguments: &str, audio: &str) -> String {
    let request = format!(
        r#"mutation {{ add_Recording({arguments}input: {{title: "talk", audio: {audio}}}) {{ _docID }} }}"#
    );
    let data = answer(executor, &request).await;
    data["add_Recording"][0]["_docID"]
        .as_str()
        .expect("a document ID")
        .to_owned()
}

async fn read_audio(executor: &dyn QueryExecutor) -> Vec<u8> {
    let data = answer(executor, "{ Recording { audio { bytes } } }").await;
    decoded(&data["Recording"][0]["audio"]["bytes"])
}

/// The audio value as the document stores it.
async fn stored_audio(db: &Arc<DB>, doc_id: &str) -> BlobValue {
    let doc = AutoCommitMutator::new(db.clone())
        .get_for_update("Recording", &doc_id.parse::<DocID>().unwrap())
        .await
        .unwrap()
        .expect("the document is stored");
    match doc.get("audio") {
        Some(NormalValue::Blob(blob)) => blob.clone(),
        other => panic!("audio is not a blob: {other:?}"),
    }
}

async fn assert_refused(executor: &dyn QueryExecutor, value: &WrittenBlob) {
    let request = format!(
        r#"mutation {{ add_Recording(input: {{title: "talk", audio: {}}}) {{ _docID }} }}"#,
        named(value)
    );
    let (_, errors) = run(executor, &request).await;
    assert_eq!(
        errors,
        [format!(
            "value not held by this writer. Hash: {}",
            value.id.to_cid()
        )]
    );
    let data = answer(executor, "{ Recording { _docID } }").await;
    assert_eq!(data["Recording"], serde_json::json!([]));
}

#[test]
fn a_create_names_an_uploaded_value() {
    workers::block_on(async {
        let (db, executor) = node(SDL).await;
        let audio = bytes(LARGE);
        let uploaded = upload(&db, "anonymous", &audio).await;

        let doc_id = add(executor.as_ref(), "", &named(&uploaded)).await;

        let data = answer(executor.as_ref(), "{ Recording { audio { hash size } } }").await;
        let answered = &data["Recording"][0]["audio"];
        assert_eq!(answered["hash"], uploaded.id.to_cid().to_string());
        assert_eq!(answered["size"], LARGE as u64);
        assert_eq!(read_audio(executor.as_ref()).await, audio);
        assert_eq!(
            stored_audio(&db, &doc_id).await.pieces_root(),
            Some(uploaded.root)
        );
    })
    .unwrap();
}

#[test]
fn an_update_names_an_uploaded_value() {
    workers::block_on(async {
        let (db, executor) = node(SDL).await;
        let doc_id = add(
            executor.as_ref(),
            "",
            &format!(r#""{}""#, STANDARD.encode(b"before")),
        )
        .await;
        let audio = bytes(LARGE);
        let uploaded = upload(&db, "anonymous", &audio).await;

        answer(
            executor.as_ref(),
            &format!(
                r#"mutation {{ update_Recording(docID: "{doc_id}", input: {{audio: {}}}) {{ _docID }} }}"#,
                named(&uploaded)
            ),
        )
        .await;

        assert_eq!(read_audio(executor.as_ref()).await, audio);
    })
    .unwrap();
}

#[test]
fn a_value_nobody_uploaded_is_refused() {
    workers::block_on(async {
        let (_, executor) = node(SDL).await;
        let (other, _) = node(SDL).await;
        let elsewhere = upload(&other, "anonymous", &bytes(LARGE)).await;
        assert_refused(executor.as_ref(), &elsewhere).await;
    })
    .unwrap();
}

#[test]
fn a_value_another_writer_uploaded_is_refused() {
    workers::block_on(async {
        let (db, executor) = node(SDL).await;
        let uploaded = upload(&db, "did:key:zOther", &bytes(LARGE)).await;
        assert_refused(executor.as_ref(), &uploaded).await;
    })
    .unwrap();
}

#[test]
fn a_short_uploaded_value_is_stored_inline() {
    workers::block_on(async {
        let (db, executor) = node(SDL).await;
        let audio = bytes(10);
        let uploaded = upload(&db, "anonymous", &audio).await;
        let doc_id = add(executor.as_ref(), "", &named(&uploaded)).await;
        assert_eq!(
            stored_audio(&db, &doc_id).await.inline_bytes(),
            Some(audio.as_slice())
        );

        let (_, other) = node(SDL).await;
        let sent = add(
            other.as_ref(),
            "",
            &format!(r#""{}""#, STANDARD.encode(&audio)),
        )
        .await;
        assert_eq!(doc_id, sent, "how the bytes came must not change the ID");
    })
    .unwrap();
}

#[test]
fn a_field_with_other_sizes_cuts_the_value_again() {
    workers::block_on(async {
        let (db, executor) = node(SMALL_PIECES_SDL).await;
        let audio = bytes(LARGE);
        let uploaded = upload(&db, "anonymous", &audio).await;

        let doc_id = add(executor.as_ref(), "", &named(&uploaded)).await;

        assert_eq!(read_audio(executor.as_ref()).await, audio);
        let root = stored_audio(&db, &doc_id)
            .await
            .pieces_root()
            .expect("the value is cut");
        assert_ne!(root, uploaded.root);
        let txn = db.new_txn(true).await.unwrap();
        let owned = db::docid::map::owns_pieces(&txn.systemstore().unwrap(), &root, &doc_id)
            .await
            .unwrap();
        txn.discard().unwrap();
        assert!(owned, "the document owns the pieces cut for it");
    })
    .unwrap();
}

#[test]
fn an_encrypted_field_seals_the_uploaded_value() {
    workers::block_on(async {
        let (db, executor) = node(SDL).await;
        let audio = bytes(LARGE);
        let uploaded = upload(&db, "anonymous", &audio).await;

        let doc_id = add(executor.as_ref(), "encrypt: true, ", &named(&uploaded)).await;

        assert_eq!(read_audio(executor.as_ref()).await, audio);
        let stored = stored_audio(&db, &doc_id).await;
        assert!(stored.seal().is_some(), "the value is sealed");
        assert_ne!(stored.pieces_root(), Some(uploaded.root));
    })
    .unwrap();
}
