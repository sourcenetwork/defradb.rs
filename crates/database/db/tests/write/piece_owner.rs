//! A write that cuts a large Blob value records its document as an owner of
//! the value's pieces, in the same transaction as the cut.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use db::write::autocommit::batch::BatchMutator;
use db::{AutoCommitMutator, DbDocMutator, DB};
use defra_core::{BlobValue, RequestContext};
use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use storage::corekv::{IterOptions, Iterator as _};
use storage::keys::PieceOwnerKey;
use storage::RegolithStore;

use crate::common::race_store::RaceStore;
use crate::common::schema::parsed;

const SDL: &str = "type Recording { title: String audio: Blob }";
const INLINE_LIMIT: usize = 64 * 1024;
const LARGE: usize = 200 * 1024;

fn bytes(len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    (0..len)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u8
        })
        .collect()
}

async fn node(sdl: &str) -> Arc<DB> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&RequestContext::ambient(), sdl)
        .await
        .unwrap();
    db
}

fn recording(sdl: &str, title: &str, audio: &[u8]) -> Document {
    let mut doc = Document::new(parsed(sdl));
    doc.set("title", NormalValue::String(title.to_owned()))
        .unwrap();
    doc.set(
        "audio",
        NormalValue::Blob(BlobValue::inline(audio.to_vec())),
    )
    .unwrap();
    doc
}

async fn create_recording(db: &Arc<DB>, sdl: &str, title: &str, audio: &[u8]) -> DocID {
    AutoCommitMutator::new(Arc::clone(db))
        .create("Recording", recording(sdl, title, audio))
        .await
        .unwrap()
        .doc_id
}

/// The list root of the `audio` value a document currently holds.
async fn audio_root(db: &Arc<DB>, doc_id: &DocID) -> defra_core::ListRoot {
    let doc = AutoCommitMutator::new(Arc::clone(db))
        .get_for_update("Recording", doc_id)
        .await
        .unwrap()
        .expect("the document is stored");
    match doc.get("audio") {
        Some(NormalValue::Blob(blob)) => blob.pieces_root().expect("the audio value is cut"),
        other => panic!("audio is not a blob: {other:?}"),
    }
}

async fn owns(db: &Arc<DB>, root: &defra_core::ListRoot, doc_id: &DocID) -> bool {
    let txn = db.new_txn(true).await.unwrap();
    let owned = db::docid::map::owns_pieces(&txn.systemstore().unwrap(), root, &doc_id.to_string())
        .await
        .unwrap();
    let _ = txn.discard();
    owned
}

async fn owners(db: &Arc<DB>, root: &defra_core::ListRoot) -> Vec<String> {
    let txn = db.new_txn(true).await.unwrap();
    let ids = db::docid::map::piece_owners(&txn.systemstore().unwrap(), root)
        .await
        .unwrap();
    let _ = txn.discard();
    ids
}

async fn forget_owner(db: &Arc<DB>, root: &defra_core::ListRoot, doc_id: &DocID) {
    let txn = db.new_txn(false).await.unwrap();
    txn.systemstore()
        .unwrap()
        .delete(&PieceOwnerKey::bytes_for(
            &root.to_cid().to_string(),
            &doc_id.to_string(),
        ))
        .await
        .unwrap();
    txn.commit().await.unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.access.owner")]
fn a_create_with_a_large_value_records_its_owner_and_an_inline_one_records_none() {
    workers::block_on(async {
        let db = node(SDL).await;
        let doc_id = create_recording(&db, SDL, "talk", &bytes(LARGE)).await;
        let root = audio_root(&db, &doc_id).await;
        assert!(owns(&db, &root, &doc_id).await);
        assert_eq!(owners(&db, &root).await, vec![doc_id.to_string()]);

        let inline = create_recording(&db, SDL, "inline", &bytes(INLINE_LIMIT)).await;
        let txn = db.new_txn(true).await.unwrap();
        let stored = txn
            .systemstore()
            .unwrap()
            .get(&PieceOwnerKey::bytes_for(
                &root.to_cid().to_string(),
                &inline.to_string(),
            ))
            .await
            .unwrap();
        let _ = txn.discard();
        assert!(stored.is_none(), "an inline value records no owner");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.access.owner")]
fn two_documents_with_the_same_value_are_both_owners() {
    workers::block_on(async {
        let db = node(SDL).await;
        let data = bytes(LARGE);
        let first = create_recording(&db, SDL, "one", &data).await;
        let second = create_recording(&db, SDL, "two", &data).await;
        let root = audio_root(&db, &first).await;
        assert_eq!(audio_root(&db, &second).await, root);
        let mut ids = owners(&db, &root).await;
        ids.sort();
        let mut expected = vec![first.to_string(), second.to_string()];
        expected.sort();
        assert_eq!(ids, expected);
    })
    .unwrap();
}

#[test]
fn an_update_to_another_large_value_keeps_the_old_record() {
    workers::block_on(async {
        let db = node(SDL).await;
        let doc_id = create_recording(&db, SDL, "talk", &bytes(LARGE)).await;
        let old_root = audio_root(&db, &doc_id).await;

        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let mut doc = mutator
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set(
            "audio",
            NormalValue::Blob(BlobValue::inline(bytes(LARGE + 1024))),
        )
        .unwrap();
        mutator
            .update(
                "Recording",
                doc,
                RapidHashSet::from_iter(["audio".to_string()]),
            )
            .await
            .unwrap();

        let new_root = audio_root(&db, &doc_id).await;
        assert_ne!(new_root, old_root);
        assert!(owns(&db, &old_root, &doc_id).await);
        assert!(owns(&db, &new_root, &doc_id).await);
    })
    .unwrap();
}

#[test]
fn a_document_written_again_as_another_owns_only_what_it_names() {
    workers::block_on(async {
        let db = node(SDL).await;
        let first = create_recording(&db, SDL, "one", &bytes(LARGE)).await;
        let second = create_recording(&db, SDL, "two", &bytes(LARGE + 1024)).await;
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let audio = || RapidHashSet::from_iter(["audio".to_string()]);
        let value = |len| NormalValue::Blob(BlobValue::inline(bytes(len)));

        let mut doc = mutator
            .get_for_update("Recording", &first)
            .await
            .unwrap()
            .unwrap();
        doc.set("audio", value(LARGE + 2048)).unwrap();
        let mut doc = mutator
            .update("Recording", doc, audio())
            .await
            .unwrap()
            .document;
        let left_behind = audio_root(&db, &first).await;

        doc.set_id(second.clone());
        doc.set("audio", value(LARGE + 4096)).unwrap();
        mutator.update("Recording", doc, audio()).await.unwrap();

        let named = audio_root(&db, &second).await;
        assert!(owns(&db, &named, &second).await);
        assert!(!owns(&db, &left_behind, &second).await);
    })
    .unwrap();
}

#[test]
fn an_update_of_another_field_adds_no_record() {
    workers::block_on(async {
        let db = node(SDL).await;
        let doc_id = create_recording(&db, SDL, "talk", &bytes(LARGE)).await;
        let root = audio_root(&db, &doc_id).await;
        forget_owner(&db, &root, &doc_id).await;
        assert!(!owns(&db, &root, &doc_id).await);

        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let mut doc = mutator
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set("title", NormalValue::String("renamed".into()))
            .unwrap();
        mutator
            .update(
                "Recording",
                doc,
                RapidHashSet::from_iter(["title".to_string()]),
            )
            .await
            .unwrap();

        assert!(
            !owns(&db, &root, &doc_id).await,
            "editing another field never claims ownership of the stored pieces"
        );
        assert!(owners(&db, &root).await.is_empty());
    })
    .unwrap();
}

#[test]
fn explicit_transaction_records_the_owner_and_a_discard_records_none() {
    workers::block_on(async {
        let db = node(SDL).await;

        let txn = db.new_txn(false).await.unwrap();
        let mutator = DbDocMutator::new(Arc::clone(&db), txn);
        let created = mutator
            .create("Recording", recording(SDL, "created", &bytes(LARGE)))
            .await
            .unwrap();
        let doc_id = created.doc_id;
        mutator.take_txn().await.unwrap().commit().await.unwrap();
        let root = audio_root(&db, &doc_id).await;
        assert!(owns(&db, &root, &doc_id).await);

        let txn = db.new_txn(false).await.unwrap();
        let mutator = DbDocMutator::new(Arc::clone(&db), txn);
        let mut doc = mutator
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set(
            "audio",
            NormalValue::Blob(BlobValue::inline(bytes(LARGE + 1024))),
        )
        .unwrap();
        mutator
            .update(
                "Recording",
                doc,
                RapidHashSet::from_iter(["audio".to_string()]),
            )
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().commit().await.unwrap();
        let new_root = audio_root(&db, &doc_id).await;
        assert_ne!(new_root, root);
        assert!(owns(&db, &new_root, &doc_id).await);

        let txn = db.new_txn(false).await.unwrap();
        let mutator = DbDocMutator::new(Arc::clone(&db), txn);
        let discarded = mutator
            .create("Recording", recording(SDL, "discarded", &bytes(LARGE * 2)))
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().discard().unwrap();
        let discarded_owner_keys = {
            let txn = db.new_txn(true).await.unwrap();
            let mut iterator = txn
                .systemstore()
                .unwrap()
                .iterator(IterOptions::new().with_prefix(b"/blob/owner/".to_vec()))
                .await
                .unwrap();
            let mut found = Vec::new();
            while let Some(kv) = iterator.next().await.unwrap() {
                if String::from_utf8(kv.key.clone())
                    .unwrap()
                    .ends_with(&discarded.doc_id.to_string())
                {
                    found.push(kv.key);
                }
            }
            let _ = txn.discard();
            found
        };
        assert!(
            discarded_owner_keys.is_empty(),
            "the discarded transaction recorded nothing"
        );
    })
    .unwrap();
}

#[test]
fn a_batch_create_records_each_document() {
    workers::block_on(async {
        let db = node(SDL).await;
        let txn = Arc::new(db.new_txn(false).await.unwrap());
        let batch = BatchMutator::new(Arc::clone(&db), txn).await;
        let first = batch
            .create("Recording", recording(SDL, "one", &bytes(LARGE)))
            .await
            .unwrap()
            .doc_id;
        let second = batch
            .create("Recording", recording(SDL, "two", &bytes(LARGE + 512)))
            .await
            .unwrap()
            .doc_id;
        batch.take_txn().await.unwrap().commit().await.unwrap();

        let first_root = audio_root(&db, &first).await;
        let second_root = audio_root(&db, &second).await;
        assert!(owns(&db, &first_root, &first).await);
        assert!(owns(&db, &second_root, &second).await);
    })
    .unwrap();
}

#[test]
fn a_retried_create_leaves_one_owner_record() {
    workers::block_on(async {
        let store = RaceStore::new();
        let control = store.control.clone();
        let db = Arc::new(DB::new(store).unwrap());
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();

        control.armed.store(true, Ordering::SeqCst);
        let doc_id = create_recording(&db, SDL, "talk", &bytes(LARGE)).await;
        assert!(control.raced.load(Ordering::SeqCst));
        assert_eq!(control.document_attempts.load(Ordering::SeqCst), 2);
        let root = audio_root(&db, &doc_id).await;
        let owners = owners(&db, &root).await;
        assert_eq!(owners, vec![doc_id.to_string()]);
    })
    .unwrap();
}

#[test]
fn the_same_bytes_written_to_a_document_without_its_pieces_are_a_real_write() {
    workers::block_on(async {
        let db = node(SDL).await;
        let audio = bytes(LARGE);
        let doc_id = create_recording(&db, SDL, "talk", &audio).await;
        let root = audio_root(&db, &doc_id).await;
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let modified: RapidHashSet<String> = ["audio".to_string()].into_iter().collect();

        let mut same = mutator
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        same.set("audio", NormalValue::Blob(BlobValue::inline(audio.clone())))
            .unwrap();
        let skipped = mutator
            .update("Recording", same.clone(), modified.clone())
            .await
            .unwrap();
        assert_eq!(skipped.fields_modified, 0);

        forget_owner(&db, &root, &doc_id).await;
        let read_back = mutator
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        let skipped = mutator
            .update("Recording", read_back, modified.clone())
            .await
            .unwrap();
        assert_eq!(skipped.fields_modified, 0);
        assert!(!owns(&db, &root, &doc_id).await);

        let written = mutator.update("Recording", same, modified).await.unwrap();
        assert_eq!(written.fields_modified, 1);
        assert!(owns(&db, &audio_root(&db, &doc_id).await, &doc_id).await);
    })
    .unwrap();
}

#[test]
fn the_same_bytes_written_in_a_batch_to_a_document_without_its_pieces_are_a_real_write() {
    workers::block_on(async {
        let db = node(SDL).await;
        let audio = bytes(LARGE);
        let doc_id = create_recording(&db, SDL, "talk", &audio).await;
        let root = audio_root(&db, &doc_id).await;
        forget_owner(&db, &root, &doc_id).await;

        let txn = Arc::new(db.new_txn(false).await.unwrap());
        let batch = BatchMutator::new(Arc::clone(&db), txn).await;
        let mut doc = batch
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set("audio", NormalValue::Blob(BlobValue::inline(audio.clone())))
            .unwrap();
        let written = batch
            .update(
                "Recording",
                doc,
                RapidHashSet::from_iter(["audio".to_string()]),
            )
            .await
            .unwrap();
        batch.take_txn().await.unwrap().commit().await.unwrap();

        assert_eq!(written.fields_modified, 1);
        assert!(owns(&db, &audio_root(&db, &doc_id).await, &doc_id).await);
    })
    .unwrap();
}

#[test]
fn the_same_bytes_written_in_a_transaction_to_a_document_without_its_pieces_are_a_real_write() {
    workers::block_on(async {
        let db = node(SDL).await;
        let audio = bytes(LARGE);
        let doc_id = create_recording(&db, SDL, "talk", &audio).await;
        let root = audio_root(&db, &doc_id).await;
        forget_owner(&db, &root, &doc_id).await;

        let txn = db.new_txn(false).await.unwrap();
        let mutator = DbDocMutator::new(Arc::clone(&db), txn);
        let mut doc = mutator
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set("audio", NormalValue::Blob(BlobValue::inline(audio.clone())))
            .unwrap();
        let written = mutator
            .update(
                "Recording",
                doc,
                RapidHashSet::from_iter(["audio".to_string()]),
            )
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().commit().await.unwrap();

        assert_eq!(written.fields_modified, 1);
        assert!(owns(&db, &audio_root(&db, &doc_id).await, &doc_id).await);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.access.owner")]
fn a_document_without_history_owns_the_values_it_is_created_and_updated_with() {
    workers::block_on(async {
        let sdl = "type Recording @dagless { title: String audio: Blob }";
        let db = node(sdl).await;
        let doc_id = create_recording(&db, sdl, "talk", &bytes(LARGE)).await;
        let created = audio_root(&db, &doc_id).await;
        assert!(owns(&db, &created, &doc_id).await);

        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let mut doc = mutator
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .expect("the document is stored");
        doc.set(
            "audio",
            NormalValue::Blob(BlobValue::inline(bytes(LARGE + 1))),
        )
        .unwrap();
        mutator
            .update(
                "Recording",
                doc,
                RapidHashSet::from_iter(["audio".to_owned()]),
            )
            .await
            .unwrap();
        let root = audio_root(&db, &doc_id).await;
        assert_ne!(root, created);
        assert!(owns(&db, &root, &doc_id).await);
    })
    .unwrap();
}
