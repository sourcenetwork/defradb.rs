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
//! `cut` and `hash` are byte rates over the value itself. The `list` group is a
//! byte rate over the list's own encoding instead — forty bytes per piece at
//! these sizes, where a length spends its full five bytes, so tens of bytes to a
//! kilobyte for a value of megabytes — which keeps its figures meaningful at
//! that size but out of step with the two above.

use std::hint::black_box;

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion, Throughput};
use pieces::{CutSpec, PieceCutter, PieceHash, PieceList, PieceSizes};

const SIZES: [usize; 3] = [1 << 20, 4 << 20, 16 << 20];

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

criterion_group!(benches, cut, hash, list);
criterion_main!(benches);
