//! An upload takes a `Blob` value in parts and commits it once.

use std::sync::Arc;
use std::time::Duration;

use db::write::autocommit::AutoCommitMutator;
use db::write::blob_upload::{BlobUploads, UploadPart, UploadProgress, MAX_OPEN};
use db::{DbCollectionProvider, LensedAutoCommitFetcher, DB};
use defra_core::RequestContext;
use pieces::ValueId;
use query::{QueryExecutor, QueryLimits};

use crate::blob_pieces_read::{bytes, decoded, run, SDL};
use crate::common::fixture::make_test_db_with_bus;

const SIZE: usize = 300 * 1024;

async fn node() -> Arc<DB> {
    let (db, _) = make_test_db_with_bus().await;
    db.add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    db
}

fn executor(db: &Arc<DB>) -> Arc<dyn QueryExecutor> {
    Arc::new(
        query::QueryRunner::with_provider(
            LensedAutoCommitFetcher::new(db.clone()),
            DbCollectionProvider::new_arc(db.clone()),
        )
        .with_mutator(Arc::new(AutoCommitMutator::new(db.clone())))
        .with_query_limits(QueryLimits {
            max_blob_response_bytes: 0,
            ..QueryLimits::default()
        }),
    )
}

fn anyone() -> RequestContext {
    RequestContext::default()
}

async fn begin(db: &DB, uploads: &BlobUploads, size: usize) -> String {
    let begun = uploads
        .begin(db, &anyone(), "Recording", "audio", size as u64)
        .await
        .unwrap();
    assert_eq!((begun.received, begun.size), (0, size as u64));
    begun.upload
}

/// Sends `value[first..end]` in chunks that end at no piece's end.
async fn send(uploads: &BlobUploads, upload: &str, value: &[u8], first: usize, end: usize) {
    let mut part = uploads
        .part(&anyone(), upload, first as u64, (end - first) as u64)
        .unwrap();
    for chunk in value[first..end].chunks(10_000) {
        part.write(chunk).await.unwrap();
    }
    assert_eq!(part.progress().received, end as u64);
}

fn progress(uploads: &BlobUploads, upload: &str) -> UploadProgress {
    uploads.progress(&anyone(), upload).unwrap()
}

/// The text `result` was refused with.
fn refusal<T>(result: db::Result<T>) -> String {
    match result {
        Ok(_) => panic!("the call was not refused"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn parts_in_order_commit_the_whole_value() {
    workers::block_on(async {
        let db = node().await;
        let uploads = db.blob_uploads();
        let value = bytes(SIZE);
        let upload = begin(&db, uploads, SIZE).await;
        for (first, end) in [(0, 70_000), (70_000, 200_001), (200_001, SIZE)] {
            send(uploads, &upload, &value, first, end).await;
            assert_eq!(progress(uploads, &upload).received, end as u64);
        }
        let written = uploads.commit(&anyone(), &upload).await.unwrap();
        assert_eq!(written.id, ValueId::of(&value));

        let executor = executor(&db);
        let request = format!(
            r#"mutation {{ add_Recording(input: {{title: "talk", audio: {{hash: "{}", size: {SIZE}}}}}) {{ _docID }} }}"#,
            written.id.to_cid()
        );
        let (_, errors) = run(executor.as_ref(), &request).await;
        assert!(errors.is_empty(), "{errors:?}");
        let (data, errors) = run(executor.as_ref(), "{ Recording { audio { bytes } } }").await;
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(decoded(&data["Recording"][0]["audio"]["bytes"]), value);
    })
    .unwrap();
}

#[test]
fn a_part_that_stops_halfway_goes_on_from_there() {
    workers::block_on(async {
        let db = node().await;
        let uploads = db.blob_uploads();
        let value = bytes(5000);
        let upload = begin(&db, uploads, 5000).await;
        let mut part = uploads.part(&anyone(), &upload, 0, 5000).unwrap();
        part.write(&value[..1000]).await.unwrap();
        drop(part);
        assert_eq!(progress(uploads, &upload).received, 1000);

        send(uploads, &upload, &value, 1000, 5000).await;
        let written = uploads.commit(&anyone(), &upload).await.unwrap();
        assert_eq!(written.id, ValueId::of(&value));
    })
    .unwrap();
}

#[test]
fn a_part_at_the_wrong_byte_is_refused() {
    workers::block_on(async {
        let db = node().await;
        let uploads = db.blob_uploads();
        let value = bytes(5000);
        let upload = begin(&db, uploads, 5000).await;
        send(uploads, &upload, &value, 0, 1000).await;
        for start in [0, 999, 2000] {
            assert_eq!(
                refusal(uploads.part(&anyone(), &upload, start, 10)),
                format!(
                    "part does not start where the upload is. Upload: {upload}, Received: 1000, Start: {start}"
                )
            );
        }
        send(uploads, &upload, &value, 1000, 5000).await;
    })
    .unwrap();
}

#[test]
fn a_part_past_the_size_is_refused() {
    workers::block_on(async {
        let db = node().await;
        let uploads = db.blob_uploads();
        let value = bytes(5000);
        let upload = begin(&db, uploads, 5000).await;
        send(uploads, &upload, &value, 0, 4000).await;
        let over = format!(
            "upload is over its declared size. Upload: {upload}, Received: 4000, Size: 5000"
        );
        assert_eq!(refusal(uploads.part(&anyone(), &upload, 4000, 1001)), over);
        assert_eq!(
            refusal(uploads.part(&anyone(), &upload, 4000, u64::MAX)),
            over
        );

        let mut part = uploads.part(&anyone(), &upload, 4000, 1000).unwrap();
        assert_eq!(refusal(part.write(&[7; 1001]).await), over);
        assert_eq!(part.progress().received, 4000);
        part.write(&value[4000..]).await.unwrap();
        drop(part);
        let written = uploads.commit(&anyone(), &upload).await.unwrap();
        assert_eq!(written.id, ValueId::of(&value));
    })
    .unwrap();
}

#[test]
fn a_second_part_at_once_is_refused() {
    workers::block_on(async {
        let db = node().await;
        let uploads = db.blob_uploads();
        let value = bytes(5000);
        let upload = begin(&db, uploads, 5000).await;
        let first = uploads.part(&anyone(), &upload, 0, 5000).unwrap();
        let busy = format!("another part of the upload is arriving. Upload: {upload}");
        assert_eq!(refusal(uploads.part(&anyone(), &upload, 0, 5000)), busy);
        assert_eq!(refusal(uploads.commit(&anyone(), &upload).await), busy);
        drop(first);
        send(uploads, &upload, &value, 0, 5000).await;
    })
    .unwrap();
}

#[test]
fn an_early_commit_is_refused_and_the_upload_goes_on() {
    workers::block_on(async {
        let db = node().await;
        let uploads = db.blob_uploads();
        let value = bytes(5000);
        let upload = begin(&db, uploads, 5000).await;
        send(uploads, &upload, &value, 0, 1000).await;
        assert_eq!(
            refusal(uploads.commit(&anyone(), &upload).await),
            format!("upload is not complete. Upload: {upload}, Received: 1000, Size: 5000")
        );
        send(uploads, &upload, &value, 1000, 5000).await;
        uploads.commit(&anyone(), &upload).await.unwrap();
    })
    .unwrap();
}

#[test]
fn a_second_commit_is_refused() {
    workers::block_on(async {
        let db = node().await;
        let uploads = db.blob_uploads();
        let upload = begin(&db, uploads, 5000).await;
        send(uploads, &upload, &bytes(5000), 0, 5000).await;
        uploads.commit(&anyone(), &upload).await.unwrap();
        let committed = format!("upload already committed. Upload: {upload}");
        assert_eq!(refusal(uploads.commit(&anyone(), &upload).await), committed);
        assert_eq!(refusal(uploads.part(&anyone(), &upload, 0, 1)), committed);
        assert_eq!(progress(uploads, &upload).received, 5000);
    })
    .unwrap();
}

#[test]
fn an_aborted_upload_is_gone() {
    workers::block_on(async {
        let db = node().await;
        let uploads = db.blob_uploads();
        let upload = begin(&db, uploads, 5000).await;
        let mut part = uploads.part(&anyone(), &upload, 0, 5000).unwrap();
        uploads.abort(&anyone(), &upload).unwrap();
        // The part that was arriving ends without bringing the upload back.
        part.write(&[1; 100]).await.unwrap();
        drop(part);
        assert_eq!(
            refusal(uploads.progress(&anyone(), &upload)),
            format!("upload not found: {upload}")
        );
    })
    .unwrap();
}

#[test]
fn another_identity_does_not_see_the_upload() {
    workers::block_on(async {
        let db = node().await;
        let uploads = db.blob_uploads();
        let upload = begin(&db, uploads, 10).await;
        let other = RequestContext::default().with_identity(Some("did:key:zOther".into()));
        let missing = format!("upload not found: {upload}");
        assert_eq!(refusal(uploads.part(&other, &upload, 0, 10)), missing);
        assert_eq!(refusal(uploads.progress(&other, &upload)), missing);
        assert_eq!(refusal(uploads.commit(&other, &upload).await), missing);
        assert_eq!(refusal(uploads.abort(&other, &upload)), missing);
        send(uploads, &upload, &bytes(10), 0, 10).await;
    })
    .unwrap();
}

#[test]
fn an_idle_upload_ends() {
    workers::block_on(async {
        let db = node().await;
        let uploads = BlobUploads::default();
        let upload = begin(&db, &uploads, 10).await;
        let uploads = uploads.with_idle_age(Some(Duration::ZERO));
        assert_eq!(
            refusal(uploads.progress(&anyone(), &upload)),
            format!("upload not found: {upload}")
        );
        // Gone, not only hidden.
        let uploads = uploads.with_idle_age(None);
        assert!(uploads.progress(&anyone(), &upload).is_err());
    })
    .unwrap();
}

#[test]
fn the_option_sets_the_idle_age() {
    workers::block_on(async {
        for (age, kept) in [(Duration::from_millis(1), false), (Duration::ZERO, true)] {
            let store = storage::RegolithStore::in_memory().unwrap();
            let options = db::DbOptions::default().with_blob_upload_idle_age(age);
            let db = Arc::new(DB::with_options(store, options).unwrap());
            db.add_collection(&RequestContext::ambient(), SDL)
                .await
                .unwrap();
            let upload = begin(&db, db.blob_uploads(), 10).await;

            std::thread::sleep(Duration::from_millis(20));

            let found = db.blob_uploads().progress(&anyone(), &upload);
            assert_eq!(found.is_ok(), kept, "idle age {age:?}");
        }
    })
    .unwrap();
}

#[test]
fn an_upload_with_a_part_arriving_is_not_idle() {
    workers::block_on(async {
        let db = node().await;
        let uploads = BlobUploads::default();
        let upload = begin(&db, &uploads, 10).await;
        let mut part: UploadPart = uploads.part(&anyone(), &upload, 0, 10).unwrap();
        let uploads = uploads.with_idle_age(Some(Duration::ZERO));
        assert_eq!(progress(&uploads, &upload).received, 0);
        part.write(&bytes(10)).await.unwrap();
        assert_eq!(progress(&uploads, &upload).received, 10);
        drop(part);
        assert!(uploads.progress(&anyone(), &upload).is_err());
    })
    .unwrap();
}

#[test]
fn a_field_that_is_no_blob_is_refused() {
    workers::block_on(async {
        let db = node().await;
        for field in ["title", "missing"] {
            let begun = db
                .blob_uploads()
                .begin(&db, &anyone(), "Recording", field, 10)
                .await;
            assert_eq!(
                refusal(begun),
                format!("field is not a Blob. Field: Recording.{field}")
            );
        }
        assert!(db
            .blob_uploads()
            .begin(&db, &anyone(), "Missing", "audio", 10)
            .await
            .is_err());
    })
    .unwrap();
}

#[test]
fn begin_stops_at_the_open_limit() {
    workers::block_on(async {
        let db = node().await;
        let uploads = db.blob_uploads();
        let mut open = Vec::with_capacity(MAX_OPEN);
        for _ in 0..MAX_OPEN {
            open.push(begin(&db, uploads, 10).await);
        }
        let begun = uploads
            .begin(&db, &anyone(), "Recording", "audio", 10)
            .await;
        assert_eq!(refusal(begun), "too many uploads are open. Limit: 256");

        // A committed upload and an aborted one each give their place back.
        send(uploads, &open[0], &bytes(10), 0, 10).await;
        uploads.commit(&anyone(), &open[0]).await.unwrap();
        uploads.abort(&anyone(), &open[1]).unwrap();
        begin(&db, uploads, 10).await;
        begin(&db, uploads, 10).await;
        assert!(uploads
            .begin(&db, &anyone(), "Recording", "audio", 10)
            .await
            .is_err());
    })
    .unwrap();
}
