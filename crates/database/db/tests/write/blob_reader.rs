//! A handle on a Blob value reads any range of it, and brings what the node lacks.

use std::sync::Arc;

use db::{
    AutoCommitMutator, BlobReader, DbCollectionProvider, DbTransactionRegistry,
    LensedAutoCommitFetcher, DB,
};
use defra_core::encryption::EncryptionConfig;
use defra_core::{BlobValue, RequestContext};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use query::rest::{RestOperations, RestOperationsImpl};
use query::QueryRunner;

use super::blob_fetch::FakePeer;
use super::blob_pieces_read::{bytes, disown, LARGE, SDL};
use crate::common::fixture::make_test_db_with_bus;
use crate::common::schema::parsed;

async fn node() -> (Arc<DB>, RestOperationsImpl) {
    node_of(SDL).await
}

pub(crate) async fn node_of(sdl: &str) -> (Arc<DB>, RestOperationsImpl) {
    let (db, _) = make_test_db_with_bus().await;
    db.add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    let rest = rest_of(&db);
    (db, rest)
}

pub(crate) fn rest_of(db: &Arc<DB>) -> RestOperationsImpl {
    RestOperationsImpl::new(Arc::new(QueryRunner::with_arc_registry_and_provider(
        LensedAutoCommitFetcher::new(Arc::clone(db)),
        DbCollectionProvider::new_arc(Arc::clone(db)),
        Arc::new(DbTransactionRegistry::new(Arc::clone(db))),
    )))
}

/// Stores a recording and answers its ID.
pub(crate) async fn stored(db: &Arc<DB>, audio: &[u8], context: &RequestContext) -> String {
    let mut doc = Document::new(parsed(SDL));
    doc.set("title", NormalValue::String("talk".to_owned()))
        .unwrap();
    doc.set(
        "audio",
        NormalValue::Blob(BlobValue::inline(audio.to_vec())),
    )
    .unwrap();
    AutoCommitMutator::new(Arc::clone(db))
        .create_as(context, "Recording", doc)
        .await
        .unwrap()
        .doc_id
        .to_string()
}

pub(crate) async fn reader(db: &Arc<DB>, rest: &RestOperationsImpl, id: &str) -> BlobReader {
    let handle = rest
        .get_blob("Recording", id, "audio", None, None)
        .await
        .unwrap();
    BlobReader::new(Arc::clone(db), handle)
}

/// Every range worth asking for of a value of these bytes.
async fn assert_reads(reader: &BlobReader, plain: &[u8]) {
    let size = plain.len() as u64;
    assert_eq!(reader.size(), size);
    let starts = [
        0,
        1,
        size / 3,
        size / 2,
        size.saturating_sub(5),
        size,
        size + 9,
    ];
    for start in starts {
        for len in [0, 1, 10, 1024, 100 * 1024, size, u64::MAX] {
            let from = start.min(size) as usize;
            let to = start.saturating_add(len).min(size) as usize;
            let read = reader.read(start, len).await.unwrap();
            assert!(read == plain[from..to], "{len} bytes from {start}");
        }
    }
}

#[test]
fn a_reader_answers_any_range_of_a_cut_value() {
    workers::block_on(async {
        let (db, rest) = node().await;
        let plain = bytes(LARGE);
        let id = stored(&db, &plain, &RequestContext::default()).await;

        assert_reads(&reader(&db, &rest, &id).await, &plain).await;
    })
    .unwrap()
}

#[test]
fn an_inline_and_an_empty_value_read_the_same_way() {
    workers::block_on(async {
        let (db, rest) = node().await;
        for plain in [bytes(100), Vec::new()] {
            let id = stored(&db, &plain, &RequestContext::default()).await;
            assert_reads(&reader(&db, &rest, &id).await, &plain).await;
        }
    })
    .unwrap()
}

#[test]
fn an_encrypted_value_reads_by_range() {
    workers::block_on(async {
        let (db, rest) = node().await;
        let context = RequestContext::default().with_encryption(Some(EncryptionConfig {
            encrypt_doc: true,
            encrypt_fields: Vec::new(),
        }));
        for plain in [bytes(LARGE), bytes(100)] {
            let id = stored(&db, &plain, &context).await;
            assert_reads(&reader(&db, &rest, &id).await, &plain).await;
        }
    })
    .unwrap()
}

#[test]
fn a_missing_piece_is_brought_once() {
    workers::block_on(async {
        let (db, rest) = node().await;
        let plain = bytes(LARGE);
        let id = stored(&db, &plain, &RequestContext::default()).await;
        assert_eq!(disown(&db, &id).await, 1);
        let peer = FakePeer::bound_to(&db, true);
        let reader = reader(&db, &rest, &id).await;

        assert!(reader.read(0, 1024).await.unwrap() == plain[..1024]);
        assert_eq!(peer.brought(), (1, 1), "the list and the one piece read");

        assert!(reader.read(0, 1024).await.unwrap() == plain[..1024]);
        assert_eq!(peer.brought(), (1, 1), "the second read asked again");
    })
    .unwrap()
}

#[test]
fn a_value_nobody_holds_is_an_offline_refusal() {
    workers::block_on(async {
        let (db, rest) = node().await;
        let id = stored(&db, &bytes(LARGE), &RequestContext::default()).await;
        assert_eq!(disown(&db, &id).await, 1);
        let reader = reader(&db, &rest, &id).await;

        let refused = reader.read(0, 1024).await.unwrap_err().to_string();

        assert!(
            refused.starts_with("not available offline. Field: Recording.audio"),
            "{refused}"
        );
    })
    .unwrap()
}
