//! The writer an embedding program feeds a `Blob` value to.

use db::write::blob_writer::WrittenBlob;
use db::DB;
use defra_core::RequestContext;
use pieces::ValueId;

use crate::blob_pieces_read::{bytes, SDL};
use crate::common::fixture::make_test_db_with_bus;

async fn write<'a, C>(db: &DB, chunks: C) -> WrittenBlob
where
    C: IntoIterator<Item = &'a [u8]>,
{
    let mut stream = db
        .write_blob(&RequestContext::default(), "Recording", "audio")
        .await
        .unwrap();
    for chunk in chunks {
        stream.write(chunk.to_vec()).await.unwrap();
    }
    stream.finish().await.unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.writer")]
fn a_writer_and_an_upload_name_one_value() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        let anyone = RequestContext::default();
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();

        let written = write(&db, [&b"012"[..], b"3456", b"789"]).await;
        assert_eq!(written.id, ValueId::of(b"0123456789"));

        let uploads = db.blob_uploads();
        let upload = uploads
            .begin(&db, &anyone, "Recording", "audio", 10)
            .await
            .unwrap()
            .upload;
        let mut part = uploads.part(&anyone, &upload, 0, 10).unwrap();
        part.write(b"0123456789").await.unwrap();
        drop(part);
        assert_eq!(uploads.commit(&anyone, &upload).await.unwrap(), written);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.writer")]
fn where_a_chunk_ends_changes_nothing() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let value = bytes(300 * 1024);

        let whole = write(&db, [&value[..]]).await;

        assert_eq!(whole.id, ValueId::of(&value));
        assert_eq!(write(&db, value.chunks(1000)).await, whole);
        assert_eq!(
            write(&db, []).await.id,
            ValueId::of(b""),
            "no chunk is the empty value"
        );
    })
    .unwrap();
}

#[test]
fn a_field_that_is_no_blob_is_refused() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();

        let opened = db
            .write_blob(&RequestContext::default(), "Recording", "title")
            .await;

        assert_eq!(
            opened.err().unwrap().to_string(),
            "field is not a Blob. Field: Recording.title"
        );
    })
    .unwrap();
}
