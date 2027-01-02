//! A write holds the pieces of its Blob value until its transaction ends, so a
//! sweep in between leaves them.

use std::sync::Arc;

use db::{AutoCommitMutator, DbDocMutator, DB};
use defra_core::{BlobBody, BlobValue, RequestContext};
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use storage::corekv::{IterOptions, Iterator as _};
use storage::RegolithStore;

use crate::blob_pieces_read::{bytes, LARGE, SDL};
use crate::common::schema::parsed;

async fn node() -> Arc<DB> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    db
}

fn audio(len: usize) -> NormalValue {
    NormalValue::Blob(BlobValue::inline(bytes(len)))
}

fn recording(len: usize) -> Document {
    let mut doc = Document::new(parsed(SDL));
    doc.set("audio", audio(len)).unwrap();
    doc
}

/// How many stored holds there are, and how many of a writer that still runs.
async fn holds(db: &DB) -> (usize, usize) {
    let txn = db.new_txn(true).await.unwrap();
    let mut iterator = txn
        .systemstore()
        .unwrap()
        .iterator(IterOptions::new().with_prefix(b"/blob/hold/".to_vec()))
        .await
        .unwrap();
    let (mut stored, mut running) = (0, 0);
    while let Some(pair) = iterator.next().await.unwrap() {
        let key = String::from_utf8(pair.key.to_vec()).unwrap();
        let writer = key.rsplit('/').next().unwrap();
        stored += 1;
        running += usize::from(db.piece_store().writers().runs(writer));
    }
    drop(iterator);
    txn.discard().unwrap();
    (stored, running)
}

#[test]
fn a_create_holds_its_pieces_until_its_transaction_commits() {
    workers::block_on(async {
        let db = node().await;
        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        drop(mutator.create("Recording", recording(LARGE)).await.unwrap());

        let (stored, running) = holds(&db).await;
        assert!(stored > 1);
        assert_eq!(running, stored);

        mutator.take_txn().await.unwrap().commit().await.unwrap();
        assert_eq!(holds(&db).await, (stored, 0));
    })
    .unwrap();
}

#[test]
fn a_discarded_transaction_holds_nothing() {
    workers::block_on(async {
        let db = node().await;
        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        drop(mutator.create("Recording", recording(LARGE)).await.unwrap());

        mutator.take_txn().await.unwrap().discard().unwrap();
        drop(mutator);

        let (stored, running) = holds(&db).await;
        assert!(stored > 1);
        assert_eq!(running, 0);
    })
    .unwrap();
}

#[test]
fn an_update_holds_its_pieces_until_its_transaction_commits() {
    workers::block_on(async {
        let db = node().await;
        let created = AutoCommitMutator::new(Arc::clone(&db))
            .create("Recording", recording(LARGE))
            .await
            .unwrap()
            .doc_id;
        assert_eq!(holds(&db).await.1, 0);

        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        let mut doc = mutator
            .get_for_update("Recording", &created)
            .await
            .unwrap()
            .unwrap();
        doc.set("audio", audio(LARGE + 1024)).unwrap();
        let written = RapidHashSet::from_iter(["audio".to_owned()]);
        drop(mutator.update("Recording", doc, written).await.unwrap());
        assert!(holds(&db).await.1 > 1);

        mutator.take_txn().await.unwrap().commit().await.unwrap();
        assert_eq!(holds(&db).await.1, 0);
    })
    .unwrap();
}

/// Finishes an upload of a large value and answers the input that names it.
async fn uploaded(db: &DB) -> NormalValue {
    let mut stream = db
        .write_blob(&RequestContext::default(), "Recording", "audio")
        .await
        .unwrap();
    stream.write(bytes(LARGE)).await.unwrap();
    let written = stream.finish().await.unwrap();
    let named = BlobValue::with_body(written.id, BlobBody::Identity).unwrap();
    NormalValue::Blob(named)
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.committed")]
fn a_finished_upload_is_held_until_a_document_names_it() {
    workers::block_on(async {
        let db = node().await;
        let value = uploaded(&db).await;
        assert!(holds(&db).await.1 > 1);

        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        let mut doc = Document::new(parsed(SDL));
        doc.set("audio", value).unwrap();
        drop(mutator.create("Recording", doc).await.unwrap());
        assert!(holds(&db).await.1 > 1);

        mutator.take_txn().await.unwrap().commit().await.unwrap();
        assert_eq!(holds(&db).await.1, 0);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.committed")]
fn an_upload_is_still_held_when_the_write_that_named_it_is_discarded() {
    workers::block_on(async {
        let db = node().await;
        let value = uploaded(&db).await;
        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        let mut doc = Document::new(parsed(SDL));
        doc.set("audio", value).unwrap();
        drop(mutator.create("Recording", doc).await.unwrap());

        mutator.take_txn().await.unwrap().discard().unwrap();
        drop(mutator);

        assert!(holds(&db).await.1 > 1);
    })
    .unwrap();
}
