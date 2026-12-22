//! The value range reader over a real in-memory engine: a range inside one
//! piece, across three, a whole piece beside a split one, the exact end, past
//! the end, a missing piece, a repeated read and a whole value read start to
//! end.

use std::sync::Arc;

use pieces::{CutSpec, PieceCutter, PieceList, PieceSizes};
use regolith::sync::SegQueue;
use regolith::{Statistics, Ticker};

use super::{RangeError, ValueRange};
use crate::backends::{RegolithStore, RegolithStoreOptions};
use crate::corekv::{engine_retry_options, Store};
use crate::stores::piece_keys::piece_key;
use crate::stores::piece_layout::{cid_bytes, PART_LEN};
use crate::stores::piece_store::PieceStore;

fn store_with_statistics(name: &str) -> (Arc<RegolithStore>, Arc<Statistics>) {
    let statistics = Arc::new(Statistics::new());
    let mut options = RegolithStoreOptions::memory();
    options.engine = options.engine.statistics(Some(Arc::clone(&statistics)));
    let store =
        Arc::new(RegolithStore::open_with_options(name, options).expect("a store in memory"));
    (store, statistics)
}

fn pieces<S>(store: Arc<S>) -> PieceStore
where
    S: Store + 'static,
{
    PieceStore::new(store, engine_retry_options(5)).expect("a store that takes a part")
}

/// A store over a real engine that records the keys its read transactions ask
/// for: the engine's `Ticker::KeysRead` counts its own database lookups, and a
/// piece read's `txn.get` is not one of them. Scans and writes forward
/// uncounted, since a piece read does point reads only.
struct CountingStore {
    inner: Arc<RegolithStore>,
    keys: Arc<SegQueue<Vec<u8>>>,
}

impl CountingStore {
    fn new(inner: Arc<RegolithStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            keys: Arc::new(SegQueue::new()),
        })
    }

    /// The keys `txn` read by point since the last call, oldest first.
    fn take_read_keys(&self) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| self.keys.pop()).collect()
    }
}

impl crate::corekv::private::Sealed for CountingStore {}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl Store for CountingStore {
    fn crdts(&self) -> &crdt::Crdts {
        self.inner.crdts()
    }

    fn max_value_size(&self) -> Option<usize> {
        self.inner.max_value_size()
    }

    async fn allocate(
        &self,
        key: &[u8],
        count: u64,
    ) -> crate::corekv::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> crate::corekv::Result<Box<dyn crate::corekv::Txn>> {
        Ok(Box::new(CountingTxn {
            inner: self.inner.new_txn(readonly).await?,
            keys: Arc::clone(&self.keys),
        }))
    }

    async fn transact_retry(
        &self,
        options: crate::corekv::RetryOptions,
        attempt: crate::corekv::RetryAttempt,
    ) -> std::result::Result<crate::corekv::RetryAttemptValue, crate::corekv::RetryAttemptError>
    {
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> crate::corekv::Result<()> {
        self.inner.close().await
    }
}

/// A transaction of [`CountingStore`] that notes every key it reads by point.
struct CountingTxn {
    inner: Box<dyn crate::corekv::Txn>,
    keys: Arc<SegQueue<Vec<u8>>>,
}

impl CountingTxn {
    fn note(&self, key: &[u8]) {
        self.keys.push(key.to_vec());
    }
}

impl crate::corekv::private::Sealed for CountingTxn {}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl crate::corekv::Reader for CountingTxn {
    async fn get(&self, key: &[u8]) -> crate::corekv::Result<Option<bytes::Bytes>> {
        self.note(key);
        self.inner.get(key).await
    }

    async fn get_parts(
        &self,
        key: &[u8],
        parts: &[u32],
    ) -> crate::corekv::Result<Option<bytes::Bytes>> {
        self.note(key);
        self.inner.get_parts(key, parts).await
    }

    async fn has(&self, key: &[u8]) -> crate::corekv::Result<bool> {
        self.note(key);
        self.inner.has(key).await
    }

    async fn get_size(&self, key: &[u8]) -> crate::corekv::Result<Option<usize>> {
        self.note(key);
        self.inner.get_size(key).await
    }

    async fn iterator(
        &self,
        opts: crate::corekv::IterOptions,
    ) -> crate::corekv::Result<Box<dyn crate::corekv::Iterator>> {
        self.inner.iterator(opts).await
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl crate::corekv::Writer for CountingTxn {
    async fn merge_shared(&self, key: &[u8], operand: &[u8]) -> crate::corekv::Result<()> {
        self.inner.merge_shared(key, operand).await
    }

    async fn append_shared(
        &self,
        log: &crate::corekv::AppendLog,
        entry: &[u8],
        once_key: Option<&[u8]>,
    ) -> crate::corekv::Result<()> {
        self.inner.append_shared(log, entry, once_key).await
    }

    async fn truncate_log_shared(
        &self,
        log: &crate::corekv::AppendLog,
        positions: std::ops::RangeInclusive<u64>,
    ) -> crate::corekv::Result<()> {
        self.inner.truncate_log_shared(log, positions).await
    }

    async fn appended(
        &self,
        log: &crate::corekv::AppendLog,
    ) -> crate::corekv::Result<Vec<Vec<u8>>> {
        self.inner.appended(log).await
    }

    async fn set_shared(&self, key: &[u8], value: &[u8]) -> crate::corekv::Result<()> {
        self.inner.set_shared(key, value).await
    }

    async fn delete_shared(&self, key: &[u8]) -> crate::corekv::Result<()> {
        self.inner.delete_shared(key).await
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl crate::corekv::Txn for CountingTxn {
    async fn commit(self: Box<Self>) -> crate::corekv::Result<()> {
        self.inner.commit().await
    }

    fn set_savepoint(&mut self) -> crate::corekv::Result<()> {
        self.inner.set_savepoint()
    }

    fn rollback_to_savepoint(&mut self) -> crate::corekv::Result<()> {
        self.inner.rollback_to_savepoint()
    }

    fn release_savepoint(&mut self) -> crate::corekv::Result<()> {
        self.inner.release_savepoint()
    }

    fn discard(self: Box<Self>) {
        self.inner.discard()
    }

    fn on_commit(&mut self, callback: crate::corekv::OnCommit) -> crate::corekv::Result<()> {
        self.inner.on_commit(callback)
    }

    fn on_abort(&mut self, callback: crate::corekv::OnAbort) {
        self.inner.on_abort(callback)
    }

    fn before_commit(&mut self, callback: crate::corekv::BeforeCommit) {
        self.inner.before_commit(callback)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn is_readonly(&self) -> bool {
        self.inner.is_readonly()
    }

    fn callback_count(&self) -> usize {
        self.inner.callback_count()
    }
}

/// Bytes no compressor could shrink, so a piece is never a long repeated run.
fn value(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// Small pieces, all stored whole, so a range crosses several of them.
fn small_sizes() -> PieceSizes {
    PieceSizes::new(4096, 4096, 8192).unwrap()
}

/// A value cut to `sizes` with every piece stored, its list and its pieces.
async fn stored_value(
    pieces: &PieceStore,
    bytes: &[u8],
    sizes: PieceSizes,
) -> (PieceList, Vec<u32>) {
    let cut = PieceCutter::cut(bytes, sizes);
    for piece in &cut {
        pieces.put(piece.bytes()).await.unwrap();
    }
    let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut).unwrap();
    let lens = cut.iter().map(|piece| piece.len()).collect();
    (list, lens)
}

/// The range reader's own cause of a refusal, wrapped by the storage crate.
fn cause(error: &crate::Error) -> &RangeError {
    let crate::Error::Range(failure) = error else {
        panic!("a range read refusal keeps its range cause: {error}");
    };
    failure.cause()
}

fn refusal<T>(result: crate::Result<T>) -> crate::Error {
    result.err().expect("the range read is refused")
}

#[test]
#[mantra_macros::req_test("defra.blob.range.pieces")]
fn a_range_inside_one_piece_reads_that_piece_only() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let counting = CountingStore::new(store);
        let pieces = pieces(Arc::clone(&counting));
        let bytes = value(300_000, 0x1111_2222_3333_4444);
        let (list, lens) = stored_value(&pieces, &bytes, small_sizes()).await;
        assert!(lens.len() >= 8, "the value cut into {} pieces", lens.len());
        let (index, _) = list.locate(70_000).expect("70_000 is in the value");
        let held = piece_key(&cid_bytes(&list.entries()[index].hash()));
        let range = ValueRange::new(pieces, list);
        assert_eq!(range.size(), bytes.len() as u64);

        counting.take_read_keys();
        let got = range.read(70_000, 1000).await.unwrap();
        assert_eq!(got, bytes[70_000..71_000]);
        assert_eq!(
            counting.take_read_keys(),
            vec![held],
            "a range inside one piece read a key outside that piece"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.stitch")]
fn a_range_across_three_pieces_stitches_in_order() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let pieces = pieces(store);
        let whole = value(200_000, 0xaaaa_bbbb_cccc_dddd);
        let sizes = small_sizes();
        let cut = PieceCutter::cut(&whole, sizes);
        assert!(cut.len() >= 4, "the value cut into {} pieces", cut.len());
        for piece in &cut {
            pieces.put(piece.bytes()).await.unwrap();
        }
        let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut).unwrap();
        let range = ValueRange::new(pieces, list);

        // from 10 bytes into the second piece to 5 bytes into the fourth
        let start = cut[1].offset() + 10;
        let end = cut[3].offset() + 5;
        let len = end - start;
        let first_end = cut[1].offset() + cut[1].len() as u64;
        let last_start = cut[3].offset();

        let mut chunks = range.chunks(start, len).unwrap();
        let mut got = Vec::new();
        let mut sizes_seen = Vec::new();
        while let Some(chunk) = chunks.next().await.unwrap() {
            sizes_seen.push(chunk.len() as u64);
            got.extend_from_slice(&chunk);
        }
        // three pieces, each read once, in list order
        assert_eq!(
            sizes_seen,
            vec![first_end - start, cut[2].len() as u64, end - last_start]
        );
        assert_eq!(got, whole[start as usize..end as usize]);
        assert_eq!(range.read(start, len).await.unwrap(), got);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.stitch")]
fn a_range_between_a_whole_piece_and_a_split_one_reads_both() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let pieces = pieces(store);
        let first = value(8192, 0x0102_0304_0506_0708);
        // past the 192 KiB part length, so it is stored as parts
        let second = value(2 * PART_LEN + 3, 0x0f0e_0d0c_0b0a_0908);
        let first_hash = pieces.put(&first).await.unwrap();
        let second_hash = pieces.put(&second).await.unwrap();
        let mut list = PieceList::with_spec(CutSpec::default());
        list.push(first_hash, first.len() as u32).unwrap();
        list.push(second_hash, second.len() as u32).unwrap();

        let mut whole = first.clone();
        whole.extend_from_slice(&second);
        let range = ValueRange::new(pieces, list);
        assert_eq!(range.size(), whole.len() as u64);

        // the last bytes of the whole piece and the first of the split one
        let start = 8192 - 10;
        assert_eq!(
            range.read(start as u64, 20).await.unwrap(),
            whole[start..start + 20]
        );
        // a window over a part boundary inside the split piece
        let start = 8192 + PART_LEN - 5;
        assert_eq!(
            range.read(start as u64, 10).await.unwrap(),
            whole[start..start + 10]
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.past_end")]
fn a_range_ending_at_the_value_end_is_served_and_past_it_refused() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let pieces = pieces(store);
        let bytes = value(100_000, 0x5555_6666_7777_8888);
        let (list, _) = stored_value(&pieces, &bytes, small_sizes()).await;
        let range = ValueRange::new(pieces, list);
        let size = bytes.len() as u64;

        // ends exactly at the last byte
        assert_eq!(
            range.read(size - 1000, 1000).await.unwrap(),
            bytes[bytes.len() - 1000..]
        );
        // starts inside and ends past the end: served to the end
        assert_eq!(
            range.read(size - 10, 5000).await.unwrap(),
            bytes[bytes.len() - 10..]
        );
        // an empty range inside the value answers no bytes
        assert!(range.read(0, 0).await.unwrap().is_empty());

        let error = refusal(range.chunks(size, 1));
        assert!(matches!(
            cause(&error),
            RangeError::PastEnd { offset, size: s } if *offset == size && *s == size
        ));
        let error = refusal(range.chunks(size + 7, 0));
        assert!(matches!(cause(&error), RangeError::PastEnd { .. }));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.pieces")]
fn a_missing_piece_is_refused_with_its_index_and_hash() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let pieces = pieces(store);
        let sizes = small_sizes();
        let cut = PieceCutter::cut(&value(100_000, 0x1234_5678_9abc_def0), sizes);
        assert!(cut.len() >= 2);
        // store only the first piece, then ask across the boundary
        pieces.put(cut[0].bytes()).await.unwrap();
        let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut).unwrap();
        let missing_hash = cut[1].hash();
        let range = ValueRange::new(pieces, list);

        let error = refusal(range.read(cut[1].offset() - 5, 20).await);
        assert!(matches!(
            cause(&error),
            RangeError::MissingPiece { index: 1, hash } if *hash == missing_hash
        ));
        assert!(error.to_string().contains(&missing_hash.to_string()));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.pieces")]
fn a_missing_piece_ends_the_iteration_without_skipping_it() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let pieces = pieces(store);
        let first = value(3000, 0x1111);
        let missing = value(3000, 0x2222);
        let last = value(3000, 0x3333);
        let first_hash = pieces.put(&first).await.unwrap();
        let last_hash = pieces.put(&last).await.unwrap();
        let missing_hash = pieces::PieceHash::of(&missing);
        let mut list = PieceList::with_spec(CutSpec::default());
        list.push(first_hash, first.len() as u32).unwrap();
        list.push(missing_hash, missing.len() as u32).unwrap();
        list.push(last_hash, last.len() as u32).unwrap();
        let range = ValueRange::new(pieces, list);

        let mut chunks = range.chunks(0, 9000).unwrap();
        assert_eq!(
            chunks.next().await.unwrap().as_deref(),
            Some(first.as_slice())
        );
        let error = refusal(chunks.next().await);
        assert!(matches!(
            cause(&error),
            RangeError::MissingPiece { index: 1, hash } if *hash == missing_hash
        ));
        // the failed piece is not skipped over on the next call
        assert!(chunks.next().await.unwrap().is_none());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.pieces")]
fn a_missing_last_piece_is_reported_not_an_early_end() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let pieces = pieces(store);
        let first = value(3000, 0x4444);
        let missing = value(3000, 0x5555);
        let first_hash = pieces.put(&first).await.unwrap();
        let missing_hash = pieces::PieceHash::of(&missing);
        let mut list = PieceList::with_spec(CutSpec::default());
        list.push(first_hash, first.len() as u32).unwrap();
        list.push(missing_hash, missing.len() as u32).unwrap();
        let range = ValueRange::new(pieces, list);

        let mut chunks = range.chunks(0, 6000).unwrap();
        assert_eq!(
            chunks.next().await.unwrap().as_deref(),
            Some(first.as_slice())
        );
        let error = refusal(chunks.next().await);
        assert!(matches!(
            cause(&error),
            RangeError::MissingPiece { index: 1, .. }
        ));
        assert!(chunks.next().await.unwrap().is_none());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.stitch")]
fn a_piece_shorter_than_its_list_entry_is_refused() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let pieces = pieces(store);
        let held = value(500, 0x6666);
        let hash = pieces.put(&held).await.unwrap();
        let mut list = PieceList::with_spec(CutSpec::default());
        list.push(hash, 1000).unwrap();
        let range = ValueRange::new(pieces, list);

        let error = refusal(range.read(0, 1000).await);
        assert!(matches!(
            cause(&error),
            RangeError::ShortPiece {
                index: 0,
                expected: 1000,
                found: 500,
                ..
            }
        ));
        let error = refusal(range.read(600, 100).await);
        assert!(matches!(
            cause(&error),
            RangeError::ShortPiece { index: 0, .. }
        ));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.past_end")]
fn an_empty_value_serves_an_empty_range() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let pieces = pieces(store);
        let range = ValueRange::new(pieces, PieceList::empty());
        assert_eq!(range.size(), 0);

        assert!(range.read(0, 0).await.unwrap().is_empty());
        let mut chunks = range.chunks(0, 0).unwrap();
        assert!(chunks.next().await.unwrap().is_none());
        let error = refusal(range.chunks(0, 1));
        assert!(matches!(
            cause(&error),
            RangeError::PastEnd { offset: 0, size: 0 }
        ));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.repeat")]
fn a_repeated_range_read_returns_the_same_bytes_and_writes_nothing() {
    workers::block_on(async {
        let (store, statistics) = store_with_statistics("range-repeat");
        let counting = CountingStore::new(store);
        let pieces = pieces(Arc::clone(&counting));
        let bytes = value(300_000, 0xfeed_face_dead_beef);
        let (list, lens) = stored_value(&pieces, &bytes, small_sizes()).await;
        assert!(lens.len() >= 8, "the value cut into {} pieces", lens.len());
        let (index, inside) = list.locate(2048).expect("2048 is in the value");
        let len = (list.entries()[index].len() as u64 - inside as u64).min(4096);
        let range = ValueRange::new(pieces, list);

        // the range lies inside one piece, which the store already holds
        counting.take_read_keys();
        let first = range.read(2048, len).await.unwrap();
        let first_reads = counting.take_read_keys();
        assert_eq!(first, bytes[2048..2048 + len as usize]);
        assert_eq!(
            first_reads.len(),
            1,
            "the first read touched a piece outside the range"
        );

        let written = statistics.get_ticker(Ticker::KeysWritten);
        let second = range.read(2048, len).await.unwrap();
        assert_eq!(second, first);
        assert_eq!(
            statistics.get_ticker(Ticker::KeysWritten),
            written,
            "a repeated range read wrote a key"
        );
        assert_eq!(
            counting.take_read_keys(),
            first_reads,
            "a repeated range read read another piece"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.whole")]
fn a_whole_value_reads_start_to_end_in_order() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let pieces = pieces(store);
        let bytes = value(1_000_000, 0x0bad_c0de_0bad_c0de);
        let (list, _) = stored_value(&pieces, &bytes, PieceSizes::DEFAULT).await;
        let range = ValueRange::new(pieces, list);
        let size = range.size();
        assert_eq!(range.read(0, size).await.unwrap(), bytes);

        // a walk in ranges joins to the value byte for byte
        let mut walked = Vec::new();
        let mut offset = 0;
        while offset < size {
            let len = (size - offset).min(100_000);
            walked.extend_from_slice(&range.read(offset, len).await.unwrap());
            offset += len;
        }
        assert_eq!(walked, bytes);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.blob.range.memory")]
fn a_four_mebibyte_value_read_in_64_kib_ranges_holds_one_piece_at_a_time() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let counting = CountingStore::new(store);
        let pieces = pieces(Arc::clone(&counting));
        let bytes = value(4 * 1024 * 1024, 0xabcd_ef01_2345_6789);
        let (list, lens) = stored_value(&pieces, &bytes, PieceSizes::DEFAULT).await;
        let range = ValueRange::new(pieces, list);
        let size = range.size();
        let step = 64 * 1024u64;

        let longest_piece = *lens.iter().max().unwrap() as usize;
        let mut peak_chunk = 0usize;
        let mut most_chunks = 0u64;
        let mut most_keys = 0u64;
        let mut total_keys = 0u64;
        let mut offset = 0;
        while offset < size {
            let len = (size - offset).min(step);
            counting.take_read_keys();
            let mut chunks = range.chunks(offset, len).unwrap();
            let mut out = Vec::new();
            let mut touched = 0u64;
            while let Some(chunk) = chunks.next().await.unwrap() {
                touched += 1;
                peak_chunk = peak_chunk.max(chunk.len());
                out.extend_from_slice(&chunk);
            }
            assert_eq!(out, bytes[offset as usize..(offset + len) as usize]);
            let keys = counting.take_read_keys().len() as u64;
            most_chunks = most_chunks.max(touched);
            most_keys = most_keys.max(keys);
            total_keys += keys;
            offset += len;
        }
        println!(
            "4 MiB in 64 KiB ranges: {} ranges over {} pieces, most pieces per range \
             {most_chunks}, most keys read per range {most_keys}, {total_keys} keys read in \
             all, peak bytes held {peak_chunk}, longest piece {longest_piece}",
            size / step,
            lens.len()
        );
        // a 64 KiB range reaches into no more than the two pieces at its ends
        assert!(most_chunks <= 2);
        assert!(most_keys >= most_chunks);
        assert!(peak_chunk <= longest_piece);

        // one whole-value range, which spans several pieces: each piece is
        // handed back on its own, so a larger-than-one-piece range still holds
        // no more than one piece at a time.
        let mut chunks = range.chunks(0, size).unwrap();
        let mut chunks_seen = 0u64;
        let mut whole_peak = 0usize;
        let mut joined = Vec::new();
        while let Some(chunk) = chunks.next().await.unwrap() {
            chunks_seen += 1;
            whole_peak = whole_peak.max(chunk.len());
            joined.extend_from_slice(&chunk);
        }
        assert_eq!(joined, bytes);
        assert!(
            chunks_seen > 1,
            "a whole-value range came back in one chunk"
        );
        assert!(
            whole_peak <= longest_piece,
            "a chunk of {whole_peak} bytes is longer than the {longest_piece}-byte longest piece"
        );
    })
    .unwrap();
}
