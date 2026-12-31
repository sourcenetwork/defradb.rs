//! A `Blob` field whose block is encrypted is cut over its sealed bytes: the
//! pieces and their list hold the value's sealed blocks, the piece key is
//! stored under the value's root, and the value's identity stays the plain
//! value's.

use std::sync::Arc;

use db::{AutoCommitMutator, DbDocMutator, DB};
use defra_core::encryption::EncryptionConfig;
use defra_core::{BlobValue, ListRoot, RequestContext};
use document::{DocID, Document, NormalValue};
use pieces::{PieceSizes, PieceWriter};
use query::mutator::DocMutator;
use query::MutationBatchController;
use rapidhash::RapidHashSet;
use storage::corekv::{IterOptions, Iterator as _, Store as _};
use storage::RegolithStore;

use crate::common::race_store::RaceStore;
use crate::common::schema::parsed;

const SDL: &str = "type Recording { title: String audio: Blob }";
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

/// A request that encrypts the whole document.
fn encrypted_doc() -> RequestContext {
    RequestContext::default().with_encryption(Some(EncryptionConfig {
        encrypt_doc: true,
        encrypt_fields: Vec::new(),
    }))
}

/// A request that encrypts only the named fields.
fn encrypted_fields(fields: &[&str]) -> RequestContext {
    RequestContext::default().with_encryption(Some(EncryptionConfig {
        encrypt_doc: false,
        encrypt_fields: fields.iter().map(|field| (*field).to_owned()).collect(),
    }))
}

/// The `audio` blob value a document currently holds.
async fn audio_blob(db: &Arc<DB>, doc_id: &DocID) -> BlobValue {
    let doc = AutoCommitMutator::new(Arc::clone(db))
        .get_for_update("Recording", doc_id)
        .await
        .unwrap()
        .expect("the document is stored");
    match doc.get("audio") {
        Some(NormalValue::Blob(blob)) => blob.clone(),
        other => panic!("audio is not a blob: {other:?}"),
    }
}

/// The list root of the `audio` value a document currently holds.
async fn audio_root(db: &Arc<DB>, doc_id: &DocID) -> ListRoot {
    audio_blob(db, doc_id)
        .await
        .pieces_root()
        .expect("the audio value is cut")
}

/// Whether the document records itself as an owner of `root`.
async fn owns(db: &Arc<DB>, root: &ListRoot, doc_id: &DocID) -> bool {
    let txn = db.new_txn(true).await.unwrap();
    let owned = db::docid::map::owns_pieces(&txn.systemstore().unwrap(), root, &doc_id.to_string())
        .await
        .unwrap();
    let _ = txn.discard();
    owned
}

/// The stored `(key, value)` pairs whose key begins with `prefix`: piece keys
/// begin `f`, list keys `l` and seal keys `k`.
async fn keys_with_prefix(db: &Arc<DB>, prefix: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let txn = db.store().new_txn(true).await.unwrap();
    let mut iterator = txn
        .iterator(IterOptions::new().with_prefix(prefix.to_vec()))
        .await
        .unwrap();
    let mut pairs = Vec::new();
    while let Some(pair) = iterator.next().await.unwrap() {
        let value: &[u8] = &pair.value;
        pairs.push((pair.key, value.to_vec()));
    }
    txn.discard();
    pairs
}

/// The pieces of `root`'s list, joined in list order.
async fn joined_pieces(db: &Arc<DB>, root: ListRoot) -> Vec<u8> {
    let list = db.piece_store().require_list(root).await.unwrap();
    let mut joined = Vec::new();
    for entry in list.entries() {
        let piece = db
            .piece_store()
            .get(entry.hash())
            .await
            .unwrap()
            .expect("the piece is stored");
        joined.extend_from_slice(&piece);
    }
    joined
}

/// The `audio` value of the document is sealed with a key stored under its
/// seal, and that key opens its pieces back to `plain`.
async fn assert_sealed(db: &Arc<DB>, doc_id: &DocID, plain: &[u8]) {
    assert_opens(db, doc_id, plain).await;
    let window = &plain[1000..1064];
    for (name, value) in keys_with_prefix(db, b"f").await {
        assert!(
            !value.windows(window.len()).any(|part| part == window),
            "a piece record holds plain bytes: {name:?}"
        );
    }
}

/// The `audio` value of the document is sealed with a key stored under its
/// seal, and that key opens its pieces back to `plain`.
async fn assert_opens(db: &Arc<DB>, doc_id: &DocID, plain: &[u8]) -> ListRoot {
    let seal = audio_blob(db, doc_id)
        .await
        .seal()
        .expect("the audio value is sealed");
    let root = seal.root;
    assert!(
        db.piece_store().seal(seal).await.unwrap().is_some(),
        "the sealed value has its key stored"
    );
    let list = db.piece_store().require_list(root).await.unwrap();
    assert_eq!(
        list.total_len(),
        storage::stores::sealed_range::sealed_len(plain.len() as u64),
        "the list holds the sealed blocks"
    );
    let opened =
        storage::stores::sealed_range::read_sealed(db.piece_store(), seal, 0, plain.len() as u64)
            .await
            .expect("the key opens the sealed blocks");
    assert_eq!(opened, plain, "the sealed blocks open to the plain value");
    root
}

/// The `audio` value of the document is cut in the clear.
async fn assert_clear(db: &Arc<DB>, doc_id: &DocID, plain: &[u8]) {
    let blob = audio_blob(db, doc_id).await;
    let root = blob.pieces_root().expect("the audio value is cut");
    assert_eq!(blob.seal(), None, "a clear value names no seal");
    let prefix = [b"k".as_slice(), root.to_cid().to_bytes().as_slice()].concat();
    assert!(
        keys_with_prefix(db, &prefix).await.is_empty(),
        "a clear value stores no seal key"
    );
    assert_eq!(joined_pieces(db, root).await, plain);
}

#[test]
fn an_encrypted_create_stores_a_sealed_value() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let created = AutoCommitMutator::new(Arc::clone(&db))
            .create_as(
                &encrypted_doc(),
                "Recording",
                recording(SDL, "talk", &plain),
            )
            .await
            .unwrap();
        assert_sealed(&db, &created.doc_id, &plain).await;

        let stored = AutoCommitMutator::new(Arc::clone(&db))
            .get_for_update("Recording", &created.doc_id)
            .await
            .unwrap()
            .expect("the document is stored");
        let Some(NormalValue::Blob(blob)) = stored.get("audio") else {
            panic!("audio is not a blob: {:?}", stored.get("audio"));
        };
        assert_eq!(blob.size(), LARGE as u64);
        assert_eq!(blob.id(), BlobValue::inline(plain.clone()).id());
        let root = blob.pieces_root().expect("the audio value is cut");
        assert!(owns(&db, &root, &created.doc_id).await);
    })
    .unwrap();
}

#[test]
fn only_an_encrypted_field_is_sealed() {
    workers::block_on(async {
        let plain = bytes(LARGE);

        let db = node(SDL).await;
        let created = AutoCommitMutator::new(Arc::clone(&db))
            .create_as(
                &encrypted_fields(&["audio"]),
                "Recording",
                recording(SDL, "talk", &plain),
            )
            .await
            .unwrap();
        assert_sealed(&db, &created.doc_id, &plain).await;

        let db = node(SDL).await;
        let created = AutoCommitMutator::new(Arc::clone(&db))
            .create_as(
                &encrypted_fields(&["title"]),
                "Recording",
                recording(SDL, "talk", &plain),
            )
            .await
            .unwrap();
        assert_clear(&db, &created.doc_id, &plain).await;
    })
    .unwrap();
}

#[test]
fn two_encrypted_creates_of_one_value_share_nothing() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let first = mutator
            .create_as(&encrypted_doc(), "Recording", recording(SDL, "one", &plain))
            .await
            .unwrap()
            .doc_id;
        let first_root = audio_root(&db, &first).await;
        let after_first: RapidHashSet<Vec<u8>> = keys_with_prefix(&db, b"f")
            .await
            .into_iter()
            .map(|(key, _)| key)
            .collect();

        let second = mutator
            .create_as(&encrypted_doc(), "Recording", recording(SDL, "two", &plain))
            .await
            .unwrap()
            .doc_id;
        let second_root = audio_root(&db, &second).await;
        assert_ne!(first_root, second_root);
        let after_second: RapidHashSet<Vec<u8>> = keys_with_prefix(&db, b"f")
            .await
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        let fresh: Vec<&Vec<u8>> = after_second.difference(&after_first).collect();
        assert!(
            !fresh.is_empty(),
            "the second sealed value reuses the first one's pieces"
        );
        assert_eq!(
            keys_with_prefix(&db, b"k").await.len(),
            2,
            "each sealed value keeps its own key"
        );
    })
    .unwrap();
}

/// An update of an encrypted document with a context that asks for no
/// encryption leaves the new value sealed.
#[test]
fn an_autocommit_update_without_encryption_keeps_the_value_sealed() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let doc_id = mutator
            .create_as(
                &encrypted_doc(),
                "Recording",
                recording(SDL, "talk", &plain),
            )
            .await
            .unwrap()
            .doc_id;
        assert_sealed(&db, &doc_id, &plain).await;

        let mut doc = mutator
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        let next = bytes(LARGE + 1024);
        doc.set("audio", NormalValue::Blob(BlobValue::inline(next.clone())))
            .unwrap();
        mutator
            .update_as(
                &RequestContext::default(),
                "Recording",
                doc,
                RapidHashSet::from_iter(["audio".to_string()]),
            )
            .await
            .unwrap();
        assert_sealed(&db, &doc_id, &next).await;
    })
    .unwrap();
}

#[test]
fn an_explicit_transaction_update_without_encryption_keeps_the_value_sealed() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let created = AutoCommitMutator::new(Arc::clone(&db))
            .create_as(
                &encrypted_doc(),
                "Recording",
                recording(SDL, "talk", &plain),
            )
            .await
            .unwrap();
        let doc_id = created.doc_id;
        assert_sealed(&db, &doc_id, &plain).await;

        let txn = db.new_txn(false).await.unwrap();
        let mutator = DbDocMutator::new(Arc::clone(&db), txn);
        let mut doc = mutator
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        let next = bytes(LARGE + 2048);
        doc.set("audio", NormalValue::Blob(BlobValue::inline(next.clone())))
            .unwrap();
        mutator
            .update_as(
                &RequestContext::default(),
                "Recording",
                doc,
                RapidHashSet::from_iter(["audio".to_string()]),
            )
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().commit().await.unwrap();
        assert_sealed(&db, &doc_id, &next).await;
    })
    .unwrap();
}

#[test]
fn a_batch_update_without_encryption_keeps_the_value_sealed() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let created = AutoCommitMutator::new(Arc::clone(&db))
            .create_as(
                &encrypted_doc(),
                "Recording",
                recording(SDL, "talk", &plain),
            )
            .await
            .unwrap();
        let doc_id = created.doc_id;
        assert_sealed(&db, &doc_id, &plain).await;

        let (batch, fetcher) = AutoCommitMutator::new(Arc::clone(&db))
            .new_batch_components()
            .await
            .unwrap();
        let mut doc = AutoCommitMutator::new(Arc::clone(&db))
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        let next = bytes(LARGE + 4096);
        doc.set("audio", NormalValue::Blob(BlobValue::inline(next.clone())))
            .unwrap();
        batch
            .update_as(
                &RequestContext::default(),
                "Recording",
                doc,
                RapidHashSet::from_iter(["audio".to_string()]),
            )
            .await
            .unwrap();
        drop(fetcher);
        batch.commit().await.unwrap();
        assert_sealed(&db, &doc_id, &next).await;
    })
    .unwrap();
}

#[test]
fn an_update_of_a_clear_document_without_encryption_stays_clear() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let doc_id = mutator
            .create("Recording", recording(SDL, "talk", &plain))
            .await
            .unwrap()
            .doc_id;
        assert_clear(&db, &doc_id, &plain).await;

        let mut doc = mutator
            .get_for_update("Recording", &doc_id)
            .await
            .unwrap()
            .unwrap();
        let next = bytes(LARGE + 1024);
        doc.set("audio", NormalValue::Blob(BlobValue::inline(next.clone())))
            .unwrap();
        mutator
            .update_as(
                &RequestContext::default(),
                "Recording",
                doc,
                RapidHashSet::from_iter(["audio".to_string()]),
            )
            .await
            .unwrap();
        assert_clear(&db, &doc_id, &next).await;
    })
    .unwrap();
}

#[test]
fn a_clear_create_names_the_same_root_the_cutter_gives() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let created = AutoCommitMutator::new(Arc::clone(&db))
            .create("Recording", recording(SDL, "talk", &plain))
            .await
            .unwrap();
        let mut writer = PieceWriter::with_sizes(PieceSizes::DEFAULT, Vec::new()).unwrap();
        writer.write(&plain).unwrap();
        let (_, _, list, _) = writer.finish_with_sink().unwrap();
        assert_eq!(audio_root(&db, &created.doc_id).await, list.root());
    })
    .unwrap();
}

#[test]
fn a_batch_create_with_encryption_stores_a_sealed_value() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let (batch, fetcher) = AutoCommitMutator::new(Arc::clone(&db))
            .new_batch_components()
            .await
            .unwrap();
        let created = batch
            .create_as(
                &encrypted_doc(),
                "Recording",
                recording(SDL, "talk", &plain),
            )
            .await
            .unwrap();
        drop(fetcher);
        batch.commit().await.unwrap();
        assert_sealed(&db, &created.doc_id, &plain).await;
    })
    .unwrap();
}

fn audio_only() -> RapidHashSet<String> {
    RapidHashSet::from_iter(["audio".to_string()])
}

/// The root `plain` has when it is cut in the clear.
fn clear_root(plain: &[u8]) -> ListRoot {
    let mut writer = PieceWriter::with_sizes(PieceSizes::DEFAULT, Vec::new()).unwrap();
    writer.write(plain).unwrap();
    writer.finish_with_sink().unwrap().2.root()
}

async fn stored(db: &Arc<DB>, doc_id: &DocID) -> Document {
    AutoCommitMutator::new(Arc::clone(db))
        .get_for_update("Recording", doc_id)
        .await
        .unwrap()
        .expect("the document is stored")
}

async fn clear_recording(db: &Arc<DB>, plain: &[u8]) -> DocID {
    let doc_id = AutoCommitMutator::new(Arc::clone(db))
        .create("Recording", recording(SDL, "talk", plain))
        .await
        .unwrap()
        .doc_id;
    assert_clear(db, &doc_id, plain).await;
    doc_id
}

#[test]
fn a_value_is_sealed_when_another_update_encrypts_its_field_first() {
    workers::block_on(async {
        let store = RaceStore::new();
        let control = store.control.clone();
        let db = Arc::new(DB::new(store).unwrap());
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let doc_id = clear_recording(&db, &bytes(LARGE)).await;

        let next = bytes(LARGE + 1024);
        let mut doc = stored(&db, &doc_id).await;
        doc.set("audio", NormalValue::Blob(BlobValue::inline(next.clone())))
            .unwrap();
        let (rival_db, rival_id) = (Arc::clone(&db), doc_id.clone());
        control.rival.push(Box::pin(async move {
            let mut doc = stored(&rival_db, &rival_id).await;
            let other = BlobValue::inline(bytes(LARGE + 2048));
            doc.set("audio", NormalValue::Blob(other)).unwrap();
            AutoCommitMutator::new(rival_db)
                .update_as(
                    &encrypted_fields(&["audio"]),
                    "Recording",
                    doc,
                    audio_only(),
                )
                .await
                .unwrap();
        }));
        AutoCommitMutator::new(Arc::clone(&db))
            .update_as(&RequestContext::default(), "Recording", doc, audio_only())
            .await
            .unwrap();

        assert!(control.rival.pop().is_none(), "the rival update ran");
        let root = assert_opens(&db, &doc_id, &next).await;
        assert!(owns(&db, &root, &doc_id).await);
        assert!(
            !owns(&db, &clear_root(&next), &doc_id).await,
            "the replaced clear pieces have no owner"
        );
    })
    .unwrap();
}

#[test]
fn a_clear_value_is_sealed_when_an_update_encrypts_it() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let doc_id = clear_recording(&db, &plain).await;
        let doc = stored(&db, &doc_id).await;
        AutoCommitMutator::new(Arc::clone(&db))
            .update_as(
                &encrypted_fields(&["audio"]),
                "Recording",
                doc,
                audio_only(),
            )
            .await
            .unwrap();
        let root = assert_opens(&db, &doc_id, &plain).await;
        assert!(owns(&db, &root, &doc_id).await);
    })
    .unwrap();
}

#[test]
fn a_clear_value_is_sealed_when_a_batch_update_encrypts_it() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let doc_id = clear_recording(&db, &plain).await;
        let doc = stored(&db, &doc_id).await;
        let (batch, fetcher) = AutoCommitMutator::new(Arc::clone(&db))
            .new_batch_components()
            .await
            .unwrap();
        batch
            .update_as(
                &encrypted_fields(&["audio"]),
                "Recording",
                doc,
                audio_only(),
            )
            .await
            .unwrap();
        drop(fetcher);
        batch.commit().await.unwrap();
        let root = assert_opens(&db, &doc_id, &plain).await;
        assert!(owns(&db, &root, &doc_id).await);
    })
    .unwrap();
}

#[test]
fn a_clear_value_is_sealed_when_an_explicit_transaction_encrypts_it() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let doc_id = clear_recording(&db, &plain).await;
        let doc = stored(&db, &doc_id).await;
        let txn = db.new_txn(false).await.unwrap();
        let mutator = DbDocMutator::new(Arc::clone(&db), txn);
        mutator
            .update_as(
                &encrypted_fields(&["audio"]),
                "Recording",
                doc,
                audio_only(),
            )
            .await
            .unwrap();
        mutator.take_txn().await.unwrap().commit().await.unwrap();
        let root = assert_opens(&db, &doc_id, &plain).await;
        assert!(owns(&db, &root, &doc_id).await);
    })
    .unwrap();
}

#[test]
fn an_encrypted_update_of_another_field_leaves_a_clear_value_clear() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let doc_id = clear_recording(&db, &plain).await;
        let mut doc = stored(&db, &doc_id).await;
        doc.set("title", NormalValue::String("renamed".to_owned()))
            .unwrap();
        AutoCommitMutator::new(Arc::clone(&db))
            .update_as(
                &encrypted_doc(),
                "Recording",
                doc,
                RapidHashSet::from_iter(["title".to_string()]),
            )
            .await
            .unwrap();
        assert_clear(&db, &doc_id, &plain).await;
    })
    .unwrap();
}

#[test]
fn the_same_bytes_written_again_keep_the_sealed_value() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let doc_id = mutator
            .create_as(
                &encrypted_doc(),
                "Recording",
                recording(SDL, "talk", &plain),
            )
            .await
            .unwrap()
            .doc_id;
        let before = audio_blob(&db, &doc_id).await.seal();
        let mut doc = stored(&db, &doc_id).await;
        doc.set("audio", NormalValue::Blob(BlobValue::inline(plain.clone())))
            .unwrap();
        let updated = mutator
            .update_as(&RequestContext::default(), "Recording", doc, audio_only())
            .await
            .unwrap();
        assert_eq!(updated.fields_modified, 0);
        assert_eq!(audio_blob(&db, &doc_id).await.seal(), before);
    })
    .unwrap();
}

/// Deletes the owner record `doc_id` holds for `root`, as reading a document
/// from a peer leaves it.
async fn forget_owner(db: &Arc<DB>, root: &ListRoot, doc_id: &DocID) {
    let txn = db.new_txn(false).await.unwrap();
    txn.systemstore()
        .unwrap()
        .delete(&storage::keys::PieceOwnerKey::bytes_for(
            &root.to_cid().to_string(),
            &doc_id.to_string(),
        ))
        .await
        .unwrap();
    txn.commit().await.unwrap();
}

#[test]
fn encrypting_a_value_whose_pieces_are_another_documents_is_refused() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let doc_id = clear_recording(&db, &plain).await;
        let root = audio_root(&db, &doc_id).await;
        let txn = db.new_txn(false).await.unwrap();
        txn.systemstore()
            .unwrap()
            .delete(format!("/blob/owner/{}/{doc_id}", root.to_cid()).as_bytes())
            .await
            .unwrap();
        txn.commit().await.unwrap();
        assert!(!owns(&db, &root, &doc_id).await);

        let doc = stored(&db, &doc_id).await;
        let error = AutoCommitMutator::new(Arc::clone(&db))
            .update_as(
                &encrypted_fields(&["audio"]),
                "Recording",
                doc,
                audio_only(),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("not available offline. Field: Recording.audio"),
            "{error}"
        );
    })
    .unwrap();
}

#[test]
fn the_same_bytes_written_without_the_owner_record_are_sealed_again() {
    workers::block_on(async {
        let db = node(SDL).await;
        let plain = bytes(LARGE);
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let doc_id = mutator
            .create_as(
                &encrypted_doc(),
                "Recording",
                recording(SDL, "talk", &plain),
            )
            .await
            .unwrap()
            .doc_id;
        let before = audio_blob(&db, &doc_id).await.seal();
        let old_root = audio_root(&db, &doc_id).await;
        forget_owner(&db, &old_root, &doc_id).await;

        let mut doc = stored(&db, &doc_id).await;
        doc.set("audio", NormalValue::Blob(BlobValue::inline(plain.clone())))
            .unwrap();
        let updated = mutator
            .update_as(&RequestContext::default(), "Recording", doc, audio_only())
            .await
            .unwrap();

        assert_eq!(updated.fields_modified, 1);
        let after = audio_blob(&db, &doc_id).await.seal();
        assert!(after.is_some(), "the value is still sealed");
        assert_ne!(after, before);
        assert_sealed(&db, &doc_id, &plain).await;
        let new_root = audio_root(&db, &doc_id).await;
        assert_ne!(new_root, old_root);
        assert!(owns(&db, &new_root, &doc_id).await);
    })
    .unwrap();
}

#[test]
fn an_immutable_value_written_again_with_encryption_keeps_its_seal() {
    workers::block_on(async {
        const FIXED: &str = "type Recording { title: String audio: Blob @immutable }";
        let db = node(FIXED).await;
        let plain = bytes(LARGE);
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let doc_id = mutator
            .create_as(
                &encrypted_doc(),
                "Recording",
                recording(FIXED, "talk", &plain),
            )
            .await
            .unwrap()
            .doc_id;
        let before = audio_blob(&db, &doc_id).await;
        let mut same = stored(&db, &doc_id).await;
        same.set("audio", NormalValue::Blob(BlobValue::inline(plain.clone())))
            .unwrap();
        let mut other = same.clone();
        other
            .set(
                "audio",
                NormalValue::Blob(BlobValue::inline(plain[1..].to_vec())),
            )
            .unwrap();

        mutator
            .update_as(&encrypted_doc(), "Recording", same, audio_only())
            .await
            .unwrap();
        let refused = mutator
            .update_as(&encrypted_doc(), "Recording", other, audio_only())
            .await
            .unwrap_err()
            .to_string();

        let after = audio_blob(&db, &doc_id).await;
        assert_eq!(after, before);
        assert_eq!(after.seal(), before.seal());
        assert!(after.sealed_key() == before.sealed_key(), "the key is kept");
        assert_opens(&db, &doc_id, &plain).await;
        assert!(
            refused.contains("immutable field 'audio' cannot be changed"),
            "{refused}"
        );
    })
    .unwrap();
}

#[test]
fn a_clear_immutable_value_written_again_with_encryption_stays_clear() {
    workers::block_on(async {
        const FIXED: &str = "type Recording { title: String audio: Blob @immutable }";
        let db = node(FIXED).await;
        let plain = bytes(LARGE);
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let doc_id = mutator
            .create("Recording", recording(FIXED, "talk", &plain))
            .await
            .unwrap()
            .doc_id;
        let mut same = stored(&db, &doc_id).await;
        same.set("audio", NormalValue::Blob(BlobValue::inline(plain.clone())))
            .unwrap();

        mutator
            .update_as(&encrypted_doc(), "Recording", same, audio_only())
            .await
            .unwrap();

        assert_clear(&db, &doc_id, &plain).await;
    })
    .unwrap();
}
