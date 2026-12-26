//! A `Blob` value written a chunk at a time is the value written whole.

use db::write::blob_writer::{BlobWriter, WrittenBlob};
use pieces::{CutSpec, PieceCutter, PieceList, PieceSizes, ValueId};
use storage::stores::piece_range::ValueRange;

use crate::blob_pieces_read::bytes;
use crate::common::fixture::make_test_db_with_bus;

/// A whole parity value for the chunking tests.
const MB: usize = 1024 * 1024;

async fn write_chunks(db: &db::DB, value: &[u8], step: usize) -> WrittenBlob {
    let mut writer = BlobWriter::new(db.piece_store().clone(), PieceSizes::DEFAULT).unwrap();
    for chunk in value.chunks(step) {
        writer.write(chunk).await.unwrap();
    }
    writer.finish().await.unwrap()
}

#[test]
fn the_chunks_do_not_change_the_value() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        let value = bytes(MB);
        let whole = write_chunks(&db, &value, value.len()).await;
        let near = write_chunks(&db, &value, 64 * 1024 - 1).await;
        let odd = write_chunks(&db, &value, 7_777).await;
        assert_eq!(whole, near);
        assert_eq!(whole, odd);
        assert_eq!(whole.id, ValueId::of(&value));

        let list = db
            .piece_store()
            .get_list(whole.root)
            .await
            .unwrap()
            .expect("the list of a finished value");
        let range = ValueRange::new(db.piece_store().clone(), list);
        let read = range.read(0, value.len() as u64).await.unwrap();
        assert_eq!(read, value);
    })
    .unwrap();
}

#[test]
fn received_counts_every_byte_taken() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        let value = bytes(40);
        let mut writer = BlobWriter::new(db.piece_store().clone(), PieceSizes::DEFAULT).unwrap();
        assert_eq!(writer.received(), 0);
        writer.write(&value[..10]).await.unwrap();
        assert_eq!(writer.received(), 10);
        writer.write(&value[10..25]).await.unwrap();
        assert_eq!(writer.received(), 25);
        writer.write(&value[25..30]).await.unwrap();
        assert_eq!(writer.received(), 30);
        let written = writer.finish().await.unwrap();
        assert_eq!(written.id, ValueId::of(&value[..30]));
    })
    .unwrap();
}

#[test]
fn a_piece_is_stored_before_the_value_ends() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        let value = bytes(MB);
        let cut = PieceCutter::cut(&value, PieceSizes::DEFAULT);
        let list = PieceList::from_pieces(CutSpec::fastcdc_v1(PieceSizes::DEFAULT), &cut).unwrap();
        let mut writer = BlobWriter::new(db.piece_store().clone(), PieceSizes::DEFAULT).unwrap();
        writer.write(&value).await.unwrap();
        assert!(db.piece_store().has(cut[0].hash()).await.unwrap());
        assert!(db
            .piece_store()
            .get_list(list.root())
            .await
            .unwrap()
            .is_none());

        let written = writer.finish().await.unwrap();
        assert_eq!(written.root, list.root());
        assert!(db
            .piece_store()
            .get_list(list.root())
            .await
            .unwrap()
            .is_some());
    })
    .unwrap();
}

#[test]
fn an_empty_value_has_an_id() {
    workers::block_on(async {
        let (db, _) = make_test_db_with_bus().await;
        let writer = BlobWriter::new(db.piece_store().clone(), PieceSizes::DEFAULT).unwrap();
        let written = writer.finish().await.unwrap();
        assert_eq!(written.id, ValueId::of(&[]));
    })
    .unwrap();
}
