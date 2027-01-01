//! A reader with a position fetches ahead of itself, and lets go when it seeks.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use db::read::blob::BlobSupply;
use db::write::blob_edit::BlobEdit;
use db::{BlobSeekReader, DB};
use defra_core::RequestContext;
use query::fetcher::{BlobFetch, BlobFetched, BlobMissing};

use super::blob_fetch::FakePeer;
use super::blob_pieces_read::{bytes, disown};
use super::blob_reader::{node_of, reader, stored};

const PIECE: u64 = 4096;
const SMALL_PIECES: &str =
    "type Recording { title: String audio: Blob @pieces(min: 4, avg: 4, max: 4) }";

/// A node that knows a value of 32 pieces and holds none of them.
async fn without_pieces(ahead: usize) -> (Arc<DB>, BlobSeekReader, Vec<u8>) {
    let (db, rest) = node_of(SMALL_PIECES).await;
    let plain = bytes(32 * PIECE as usize);
    let id = stored(&db, &plain, &RequestContext::default()).await;
    assert_eq!(disown(&db, &id).await, 1);
    let reader = BlobSeekReader::new(reader(&db, &rest, &id).await).with_read_ahead(ahead);
    (db, reader, plain)
}

trait Count: Fn() -> usize {}

impl<F> Count for F where F: Fn() -> usize {}

/// Waits until `count` answers `wanted`, and a little longer for it to go past.
fn settles_at<F>(wanted: usize, count: F)
where
    F: Count,
{
    let deadline = Instant::now() + Duration::from_secs(20);
    while count() < wanted && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(count(), wanted);
}

#[test]
fn a_read_leaves_the_pieces_ahead_of_it_local() {
    workers::block_on(async {
        for (ahead, local) in [(4, 5), (1, 2), (0, 1), (9, 10), (100, 32)] {
            let (db, mut reader, plain) = without_pieces(ahead).await;
            let peer = FakePeer::bound_to(&db, true);

            let read = reader.read(PIECE).await.unwrap();

            assert!(read == plain[..PIECE as usize]);
            settles_at(local, || peer.brought().1);
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.partial.read_ahead")]
fn a_reader_of_a_range_fetches_nothing_past_it() {
    workers::block_on(async {
        for (end, local) in [
            (1, 1),
            (PIECE, 1),
            (PIECE + 1, 2),
            (3 * PIECE, 3),
            (u64::MAX, 5),
        ] {
            let (db, reader, plain) = without_pieces(4).await;
            let mut reader = reader.with_read_ahead_until(end);
            let peer = FakePeer::bound_to(&db, true);

            let read = reader.read(PIECE.min(end)).await.unwrap();

            assert!(read == plain[..PIECE.min(end) as usize]);
            settles_at(local, || peer.brought().1);
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.range.reader")]
fn a_value_read_to_its_end_comes_whole_and_each_piece_once() {
    workers::block_on(async {
        let (db, mut reader, plain) = without_pieces(4).await;
        let peer = FakePeer::bound_to(&db, true);
        let mut read = Vec::new();
        loop {
            // Not the size of a piece, so reads end inside one.
            let next = reader.read(3000).await.unwrap();
            if next.is_empty() {
                break;
            }
            read.extend(next);
        }

        assert!(read == plain);
        assert_eq!(reader.position(), reader.size());
        assert!(peer.brought().1 >= 32);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.range.reader")]
fn a_seek_reads_from_there_and_a_seek_past_the_end_reads_nothing() {
    workers::block_on(async {
        let (db, mut reader, plain) = without_pieces(4).await;
        let _peer = FakePeer::bound_to(&db, true);
        for at in [126_976_u64, 0, 5000, 131_071] {
            reader.seek(at);
            let read = reader.read(PIECE).await.unwrap();
            let end = (at + PIECE).min(reader.size()) as usize;
            assert!(read == plain[at as usize..end], "from {at}");
            assert_eq!(reader.position(), end as u64);
        }
        reader.seek(200_000);
        assert!(reader.read(PIECE).await.unwrap().is_empty());
    })
    .unwrap()
}

/// Brings what a read waits for, and never answers a fetch of pieces ahead.
struct StuckAhead {
    peer: Arc<FakePeer>,
    first_ahead: usize,
    under_way: Arc<AtomicUsize>,
}

struct UnderWay(Arc<AtomicUsize>);

impl Drop for UnderWay {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[async_trait]
impl BlobSupply for StuckAhead {
    async fn bring(&self, wanted: &BlobFetch) -> BlobFetched {
        if let BlobMissing::Pieces(places) = &wanted.missing {
            if places.contains(&self.first_ahead) {
                self.under_way.fetch_add(1, Ordering::SeqCst);
                let _held = UnderWay(Arc::clone(&self.under_way));
                std::future::pending::<()>().await;
            }
        }
        self.peer.bring(wanted).await
    }
}

fn stuck_after_the_first_piece(db: &Arc<DB>) -> Arc<AtomicUsize> {
    let under_way = Arc::new(AtomicUsize::new(0));
    db.set_blob_supply(Arc::new(StuckAhead {
        peer: FakePeer::unbound(Arc::downgrade(db)),
        first_ahead: 1,
        under_way: Arc::clone(&under_way),
    }));
    under_way
}

#[test]
fn a_seek_away_ends_the_fetches_ahead_and_a_near_one_keeps_them() {
    workers::block_on(async {
        let (db, mut reader, plain) = without_pieces(4).await;
        let under_way = stuck_after_the_first_piece(&db);
        reader.read(PIECE).await.unwrap();
        settles_at(1, || under_way.load(Ordering::SeqCst));

        reader.seek(100);
        reader.seek(2 * PIECE);
        settles_at(1, || under_way.load(Ordering::SeqCst));

        reader.seek(31 * PIECE);
        let deadline = Instant::now() + Duration::from_secs(20);
        while under_way.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            under_way.load(Ordering::SeqCst),
            0,
            "a fetch was left behind"
        );
        let last = reader.read(PIECE).await.unwrap();
        assert!(last == plain[31 * PIECE as usize..]);
    })
    .unwrap()
}

#[test]
fn a_dropped_reader_ends_its_fetches() {
    workers::block_on(async {
        let (db, mut reader, _) = without_pieces(4).await;
        let under_way = stuck_after_the_first_piece(&db);
        reader.read(PIECE).await.unwrap();
        settles_at(1, || under_way.load(Ordering::SeqCst));

        drop(reader);

        let deadline = Instant::now() + Duration::from_secs(20);
        while under_way.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(under_way.load(Ordering::SeqCst), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.blob.writer.edit")]
fn an_edit_fetches_only_the_pieces_it_keeps() {
    workers::block_on(async {
        for (at, resume, kept) in [(0, 32, 0), (3, 32, 3), (0, 30, 2), (3, 30, 5)] {
            let (db, reader, plain) = without_pieces(4).await;
            let peer = FakePeer::bound_to(&db, true);
            let context = RequestContext::default();
            let stream = db.write_blob(&context, "Recording", "audio").await.unwrap();

            let edit = BlobEdit::open(reader, stream, at * PIECE, resume * PIECE)
                .await
                .unwrap();
            let written = edit.finish().await.unwrap();

            let kept_bytes = [
                &plain[..(at * PIECE) as usize],
                &plain[(resume * PIECE) as usize..],
            ]
            .concat();
            assert_eq!(written.id, defra_core::ValueId::of(&kept_bytes));
            settles_at(kept, || peer.brought().1);
        }
    })
    .unwrap()
}
