//! A sweep removes the pieces no stored version names, and nothing else. Every
//! value here is 131072 bytes in 32 pieces, so with its list it is 33 things.

use std::future::Future;
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use db::write::piece_sweep::SweptPieces;
use db::{AutoCommitMutator, DbDocMutator, DbOptions, DB};
use defra_core::{BlobBody, BlobValue, RequestContext};
use document::{DocID, Document, NormalValue};
use query::fetcher::{read_blob_bytes, BlobSource};
use query::mutator::DocMutator;
use rapidhash::RapidHashSet;
use storage::corekv::{IterOptions, Iterator as _, Store as _};
use storage::stores::piece_keys::piece_key;
use storage::RegolithStore;

use crate::common::schema::parsed;

pub(crate) const SDL: &str = "type Recording @retention(maxDepth: 1) { title: String audio: Blob @pieces(min: 4, avg: 4, max: 4) }";
const SIZE: usize = 128 * 1024;
pub(crate) const WHOLE_VALUE: u64 = 33;

fn anyone() -> RequestContext {
    RequestContext::default()
}

pub(crate) fn bytes(seed: u64) -> Vec<u8> {
    let mut state = seed;
    (0..SIZE)
        .map(|_| {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (state >> 33) as u8
        })
        .collect()
}

async fn node() -> Arc<DB> {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&RequestContext::ambient(), SDL)
        .await
        .unwrap();
    db
}

pub(crate) fn recording(title: &str, audio: NormalValue) -> Document {
    let mut doc = Document::new(parsed(SDL));
    doc.set("title", NormalValue::String(title.into())).unwrap();
    doc.set("audio", audio).unwrap();
    doc
}

pub(crate) fn inline(plain: &[u8]) -> NormalValue {
    NormalValue::Blob(BlobValue::inline(plain.to_vec()))
}

pub(crate) async fn create(db: &Arc<DB>, audio: NormalValue) -> DocID {
    titled(db, "talk", audio).await
}

async fn titled(db: &Arc<DB>, title: &str, audio: NormalValue) -> DocID {
    AutoCommitMutator::new(Arc::clone(db))
        .create("Recording", recording(title, audio))
        .await
        .unwrap()
        .doc_id
}

async fn stored(db: &Arc<DB>, id: &DocID) -> Document {
    AutoCommitMutator::new(Arc::clone(db))
        .get_for_update("Recording", id)
        .await
        .unwrap()
        .expect("the document is stored")
}

pub(crate) async fn replace(db: &Arc<DB>, id: &DocID, plain: &[u8]) {
    let mut doc = stored(db, id).await;
    doc.set("audio", inline(plain)).unwrap();
    let written = RapidHashSet::from_iter(["audio".to_owned()]);
    AutoCommitMutator::new(Arc::clone(db))
        .update("Recording", doc, written)
        .await
        .unwrap();
}

/// The bytes the document's value reads as.
pub(crate) async fn read(db: &Arc<DB>, id: &DocID) -> Vec<u8> {
    let doc = stored(db, id).await;
    let Some(NormalValue::Blob(audio)) = doc.get("audio") else {
        panic!("audio is not a blob");
    };
    let source = BlobSource::Clear(audio.pieces_root().unwrap());
    read_blob_bytes(db.piece_store(), source, 0, SIZE as u64)
        .await
        .unwrap()
}

pub(crate) async fn sweep(db: &Arc<DB>) -> SweptPieces {
    db.sweep_pieces_as(&RequestContext::ambient())
        .await
        .unwrap()
}

/// Uploads `plain` and answers the upload, not committed.
async fn sent(db: &DB, plain: &[u8]) -> String {
    let uploads = db.blob_uploads();
    let upload = uploads
        .begin(db, &anyone(), "Recording", "audio", plain.len() as u64)
        .await
        .unwrap()
        .upload;
    let mut part = uploads
        .part(&anyone(), &upload, 0, plain.len() as u64)
        .unwrap();
    part.write(plain).await.unwrap();
    upload
}

pub(crate) async fn prune(db: &Arc<DB>) -> usize {
    db.prune_history_as(&RequestContext::ambient(), "Recording")
        .await
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.sweep")]
fn a_dropped_value_goes_whole_and_only_once() {
    workers::block_on(async {
        let db = node().await;
        let mutator = DbDocMutator::new(Arc::clone(&db), db.new_txn(false).await.unwrap());
        let discarded = recording("talk", inline(&bytes(1)));
        drop(mutator.create("Recording", discarded).await.unwrap());
        assert_eq!(sweep(&db).await.removed, 0, "an open transaction holds it");

        mutator.take_txn().await.unwrap().discard().unwrap();
        drop(mutator);

        let swept = sweep(&db).await;
        assert_eq!(swept.removed, WHOLE_VALUE);
        assert!(swept.freed >= SIZE as u64);
        assert_eq!(sweep(&db).await, SweptPieces::default());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.dagless")]
fn a_document_without_history_keeps_the_value_it_holds_and_no_other() {
    workers::block_on(async {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let sdl = SDL.replace("@retention(maxDepth: 1)", "@dagless");
        db.add_collection(&RequestContext::ambient(), &sdl)
            .await
            .unwrap();
        let mut doc = Document::new(parsed(&sdl));
        doc.set("title", NormalValue::String("talk".into()))
            .unwrap();
        doc.set("audio", inline(&bytes(1))).unwrap();
        let mutator = AutoCommitMutator::new(Arc::clone(&db));
        let id = mutator.create("Recording", doc).await.unwrap().doc_id;
        assert_eq!(sweep(&db).await.removed, 0);
        assert_eq!(read(&db, &id).await, bytes(1));

        replace(&db, &id, &bytes(2)).await;
        assert_eq!(sweep(&db).await.removed, WHOLE_VALUE);
        assert_eq!(read(&db, &id).await, bytes(2));

        replace(&db, &id, &bytes(1)).await;
        assert_eq!(sweep(&db).await.removed, WHOLE_VALUE);
        assert_eq!(read(&db, &id).await, bytes(1));

        mutator.delete("Recording", &id).await.unwrap();
        assert_eq!(sweep(&db).await.removed, WHOLE_VALUE);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.streaming")]
fn a_sweep_beside_an_upload_keeps_it_until_it_is_aborted() {
    workers::block_on(async {
        let db = node().await;
        let kept = create(&db, inline(&bytes(1))).await;
        let upload = sent(&db, &bytes(2)).await;
        assert_eq!(sweep(&db).await.removed, 0);

        db.blob_uploads().abort(&anyone(), &upload).unwrap();

        // Only a commit stores the list.
        assert_eq!(sweep(&db).await.removed, WHOLE_VALUE - 1);
        assert!(read(&db, &kept).await == bytes(1));
    })
    .unwrap();
}

#[test]
fn a_committed_upload_waits_for_the_document_that_names_it() {
    workers::block_on(async {
        let db = node().await;
        let plain = bytes(3);
        let upload = sent(&db, &plain).await;
        let value = db.blob_uploads().commit(&anyone(), &upload).await.unwrap();
        assert_eq!(sweep(&db).await.removed, 0);

        let named = BlobValue::with_body(value.id, BlobBody::Identity).unwrap();
        let id = create(&db, NormalValue::Blob(named)).await;

        assert_eq!(sweep(&db).await.removed, 0);
        assert!(read(&db, &id).await == plain);
    })
    .unwrap();
}

#[test]
fn a_replaced_value_goes_once_its_version_is_pruned() {
    workers::block_on(async {
        let db = node().await;
        let id = create(&db, inline(&bytes(4))).await;
        replace(&db, &id, &bytes(5)).await;
        assert_eq!(sweep(&db).await.removed, 0, "the old version is kept");

        assert_eq!(prune(&db).await, 1);

        assert_eq!(sweep(&db).await.removed, WHOLE_VALUE);
        assert!(read(&db, &id).await == bytes(5));
    })
    .unwrap();
}

#[test]
fn a_value_two_documents_name_stays_while_one_does() {
    workers::block_on(async {
        let db = node().await;
        let (first, second) = (
            titled(&db, "first", inline(&bytes(6))).await,
            titled(&db, "second", inline(&bytes(6))).await,
        );
        replace(&db, &first, &bytes(7)).await;
        assert_eq!(prune(&db).await, 1);

        assert_eq!(sweep(&db).await.removed, 0);
        assert!(read(&db, &second).await == bytes(6));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.keeps")]
fn pieces_two_values_share_stay_with_the_one_that_is_kept() {
    workers::block_on(async {
        let db = node().await;
        let old = bytes(8);
        let mut new = old.clone();
        new[0] ^= 1;
        let id = create(&db, inline(&old)).await;
        replace(&db, &id, &new).await;
        assert_eq!(prune(&db).await, 1);

        // Only the first piece and the list were the old value's alone.
        assert_eq!(sweep(&db).await.removed, 2);
        assert!(read(&db, &id).await == new);
    })
    .unwrap();
}

#[test]
fn a_swept_value_can_be_written_again() {
    workers::block_on(async {
        let db = node().await;
        let id = create(&db, inline(&bytes(9))).await;
        replace(&db, &id, &bytes(10)).await;
        prune(&db).await;
        sweep(&db).await;

        let again = titled(&db, "again", inline(&bytes(9))).await;

        assert_eq!(sweep(&db).await.removed, 0);
        assert!(read(&db, &again).await == bytes(9));
    })
    .unwrap();
}

/// Threads, because on one thread an in-memory write never stops halfway.
#[test]
#[mantra_macros::req_test("defra.piece.gc.keeps")]
fn sweeps_beside_writers_of_the_same_value_lose_nothing() {
    const ROUNDS: u64 = 40;
    let db = workers::block_on(node()).unwrap();
    std::thread::scope(|scope| {
        let writers = [0, 1].map(|writer| {
            let db = &db;
            scope.spawn(move || {
                workers::block_on(async {
                    let mut written = Vec::new();
                    for round in 0..ROUNDS {
                        let title = format!("{writer} {round}");
                        written.push(titled(db, &title, inline(&bytes(100 + round))).await);
                    }
                    written
                })
                .unwrap()
            })
        });
        while !writers.iter().all(|writer| writer.is_finished()) {
            workers::block_on(sweep(&db)).unwrap();
        }
        for written in writers.map(|writer| writer.join().unwrap()) {
            for (round, id) in (0..ROUNDS).zip(written) {
                let plain = workers::block_on(read(&db, &id)).unwrap();
                assert!(plain == bytes(100 + round), "round {round}");
            }
        }
    });
    workers::block_on(async {
        sweep(&db).await;
        assert_eq!(sweep(&db).await, SweptPieces::default());
    })
    .unwrap();
}

async fn stored_pieces(db: &Arc<DB>) -> u64 {
    // Waits for the commit of a stopped sweep to land.
    db.new_txn(true).await.unwrap().discard().unwrap();
    let txn = db.store().new_txn(true).await.unwrap();
    let options = IterOptions::new()
        .with_prefix(piece_key(&[]))
        .with_keys_only(true);
    let mut pieces = txn.iterator(options).await.unwrap();
    let mut count = 0;
    while pieces.next().await.unwrap().is_some() {
        count += 1;
    }
    pieces.close().await.unwrap();
    count
}

/// Polls `work` this many times, then drops it unfinished.
async fn stopped_after<Work>(polls: usize, work: Work)
where
    Work: Future,
{
    let mut work = std::pin::pin!(work);
    let mut left = polls;
    std::future::poll_fn(|context| {
        let ended = work.as_mut().poll(context).is_ready();
        assert!(!ended, "the work ended within {polls} polls");
        left -= 1;
        if left == 0 {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.interrupted")]
fn a_sweep_stopped_part_way_leaves_the_rest_to_the_next() {
    const VALUE: u64 = WHOLE_VALUE - 1;
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(DB::new(RegolithStore::open(dir.path()).unwrap()).unwrap());
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let kept = create(&db, inline(&bytes(1))).await;
        let upload = sent(&db, &bytes(2)).await;
        db.blob_uploads().abort(&anyone(), &upload).unwrap();
        assert_eq!(stored_pieces(&db).await, 2 * VALUE);

        let mut polls = 0;
        while stored_pieces(&db).await == 2 * VALUE {
            polls += 1;
            stopped_after(polls, sweep(&db)).await;
        }
        db.close().await.unwrap();
        drop(db);
        let db = Arc::new(
            DB::open(RegolithStore::open(dir.path()).unwrap())
                .await
                .unwrap(),
        );

        let left = stored_pieces(&db).await - VALUE;
        assert!(0 < left && left < VALUE, "{left} pieces left");
        assert_eq!(sweep(&db).await.removed, left);
        assert_eq!(sweep(&db).await, SweptPieces::default());
        assert!(read(&db, &kept).await == bytes(1));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.piece.gc.when")]
fn a_database_sweeps_by_itself_only_when_told_to() {
    let with =
        |options| Arc::new(DB::with_options(RegolithStore::in_memory().unwrap(), options).unwrap());
    workers::block_on(async {
        for off in [
            DbOptions::new(),
            DbOptions::new().with_blob_sweep_interval(Duration::ZERO),
        ] {
            assert!(with(off).start_piece_sweeps().is_none());
        }
        let db = with(DbOptions::new().with_blob_sweep_interval(Duration::from_millis(10)));
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        let kept = create(&db, inline(&bytes(1))).await;
        let upload = sent(&db, &bytes(2)).await;
        db.blob_uploads().abort(&anyone(), &upload).unwrap();

        let sweeps = Arc::clone(&db).start_piece_sweeps().unwrap();

        let started = Instant::now();
        while stored_pieces(&db).await != WHOLE_VALUE - 1 {
            assert!(started.elapsed() < Duration::from_secs(30), "not swept");
            workers::delay(Duration::from_millis(5))
                .unwrap()
                .await
                .unwrap();
        }
        sweeps.abort();
        assert!(read(&db, &kept).await == bytes(1));
    })
    .unwrap();
}
