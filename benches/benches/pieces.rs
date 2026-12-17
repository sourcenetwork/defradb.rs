//! Cutting a value into content-defined pieces, hashing it, and the piece list
//! a node exchanges before any piece.
//!
//! ```text
//! cargo bench -p benches --bench pieces
//! ```
//!
//! Everything here is a byte-rate operation on the write path and the read
//! path: a value is cut once when it is released, every piece is hashed as it
//! is cut, and its list is encoded, hashed for a root and decoded on the other
//! side. Swept by value size because the cost of a piece is paid per boundary
//! and the boundaries are a fixed distance apart, so a small value is mostly
//! the one piece.
//!
//! The `store` group is the piece store over the engine: a piece put that is new
//! to the store, the same piece put again once it is stored, and a 4 KiB window
//! of a three-part piece read across the part boundary it straddles.
//!
//! `cut` and `hash` are byte rates over the value itself. The `list` group is a
//! byte rate over the list's own encoding instead — forty bytes per piece at
//! these sizes, where a length spends its full five bytes, so tens of bytes to a
//! kilobyte for a value of megabytes — which keeps its figures meaningful at
//! that size but out of step with the two above.

use std::hint::black_box;
use std::sync::Arc;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use pieces::{CutSpec, PieceCutter, PieceHash, PieceList, PieceSizes};
use storage::corekv::engine_retry_options;
use storage::stores::piece_store::PieceStore;
use storage::RegolithStore;

const SIZES: [usize; 3] = [1 << 20, 4 << 20, 16 << 20];

/// The bytes each part of a split piece holds, as the store lays pieces out.
const PART_LEN: usize = storage::stores::piece_layout::PART_LEN;

/// A piece of a size past the part the store lays pieces out at, so a put
/// writes a header and two parts.
const PIECE: usize = PART_LEN + 1;

/// The piece a range read is taken from: three parts, so a window can straddle
/// a part boundary without reaching the piece's end.
const READ_PIECE: usize = 3 * PART_LEN;

/// The bytes a range read of a piece returning to a client touches.
const WINDOW: usize = 4 * 1024;

/// A value no compressor could shrink, so the cut sees real entropy rather than
/// a long repeated run a content-defined boundary would never fall inside.
fn value(len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

fn cut(c: &mut Criterion) {
    let mut group = c.benchmark_group("pieces_cut");
    for len in SIZES {
        let bytes = value(len);
        group.throughput(Throughput::Bytes(len as u64));
        group.bench_with_input(BenchmarkId::from_parameter(len), &bytes, |b, bytes| {
            b.iter(|| black_box(PieceCutter::cut(black_box(bytes), PieceSizes::DEFAULT)))
        });
    }
    group.finish();
}

fn hash(c: &mut Criterion) {
    let mut group = c.benchmark_group("pieces_hash");
    for len in SIZES {
        let bytes = value(len);
        group.throughput(Throughput::Bytes(len as u64));
        group.bench_with_input(BenchmarkId::from_parameter(len), &bytes, |b, bytes| {
            b.iter(|| black_box(PieceHash::of(black_box(bytes))))
        });
    }
    group.finish();
}

/// What a node exchanges to agree on a value before asking for any of its
/// bytes: the list's encoding, its root, and the same list read back.
fn list(c: &mut Criterion) {
    let mut group = c.benchmark_group("pieces_list");
    for len in SIZES {
        let pieces = PieceCutter::cut(&value(len), PieceSizes::DEFAULT);
        let list = PieceList::from_pieces(CutSpec::fastcdc_v1(PieceSizes::DEFAULT), &pieces)
            .expect("the cutter emits pieces in order");
        let encoded = list.encode();
        group.throughput(Throughput::Bytes(encoded.len() as u64));
        group.bench_with_input(BenchmarkId::new("encode", len), &list, |b, list| {
            b.iter(|| black_box(black_box(list).encode()))
        });
        group.bench_with_input(BenchmarkId::new("root", len), &list, |b, list| {
            b.iter(|| black_box(black_box(list).root()))
        });
        group.bench_with_input(BenchmarkId::new("decode", len), &encoded, |b, encoded| {
            b.iter(|| black_box(PieceList::decode(black_box(encoded)).expect("a list it wrote")))
        });
    }
    group.finish();
}

/// A piece new to the store put, the same piece put again once stored, and a
/// window of a split piece read across a part boundary, over an in-memory
/// engine.
fn store(c: &mut Criterion) {
    let store = Arc::new(RegolithStore::in_memory().expect("an in-memory store"));
    let pieces =
        PieceStore::new(store, engine_retry_options(5)).expect("an in-memory store takes a part");
    let bytes = value(PIECE);
    let stored = workers::block_on(pieces.put(&bytes))
        .expect("the store to run")
        .expect("a piece");
    let read_bytes = value(READ_PIECE);
    let read_hash = workers::block_on(pieces.put(&read_bytes))
        .expect("the store to run")
        .expect("a piece");
    // The window straddles the first part boundary: a read of it reaches two
    // parts, which is the path a client's range read takes.
    let window = PART_LEN - WINDOW / 2..PART_LEN + WINDOW / 2;

    let mut group = c.benchmark_group("piece_store");
    group.throughput(Throughput::Bytes(PIECE as u64));
    // A store of its own and a piece it does not hold, per iteration: a reused
    // store or a reused piece would measure the has-first skip instead.
    let mut seed = 0u64;
    group.bench_function("put", |b| {
        b.iter_batched(
            || {
                seed += 1;
                let store = Arc::new(RegolithStore::in_memory().expect("an in-memory store"));
                let pieces = PieceStore::new(store, engine_retry_options(5))
                    .expect("an in-memory store takes a part");
                let mut piece = value(PIECE);
                piece[..8].copy_from_slice(&seed.to_le_bytes());
                (pieces, piece)
            },
            // The store is handed back so its teardown is billed to the
            // batch's output, dropped after the measurement ends.
            |(pieces, piece)| {
                workers::block_on(pieces.put(black_box(&piece)))
                    .expect("the store to run")
                    .expect("a piece");
                pieces
            },
            criterion::BatchSize::PerIteration,
        )
    });
    // The other side of the same call: a piece the store holds, rewritten.
    group.bench_function("put_stored", |b| {
        b.iter(|| {
            workers::block_on(pieces.put(black_box(&bytes)))
                .expect("the store to run")
                .expect("a piece")
        })
    });
    debug_assert!(stored == PieceHash::of(&bytes));
    group.throughput(Throughput::Bytes(WINDOW as u64));
    group.bench_function("read_range", |b| {
        b.iter(|| {
            workers::block_on(pieces.read_range(read_hash, black_box(window.clone())))
                .expect("the store to run")
                .expect("a window")
        })
    });
    group.finish();
}

criterion_group!(benches, cut, hash, list, store);
criterion_main!(benches);
