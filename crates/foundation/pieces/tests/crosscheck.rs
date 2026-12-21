//! Holds the crate's pinned gear table and cutting rule to the reference
//! implementation. The table lives in this crate so a dependency upgrade can
//! never move a boundary; this is what makes that claim checkable — every piece
//! length below must be the one `fastcdc` 3.2.1's 2020 cutter emits for the
//! same bytes at the same sizes.

mod common;

use common::{lengths, noise, prose};
use fastcdc::v2020::{FastCDC, Normalization};
use pieces::{PieceCutter, PieceSizes};

/// The reference cutter's piece lengths: the 2020 algorithm at normalization
/// level 1, the level this crate cuts at.
fn reference(bytes: &[u8], sizes: PieceSizes) -> Vec<u32> {
    FastCDC::with_level(
        bytes,
        sizes.min(),
        sizes.avg(),
        sizes.max(),
        Normalization::Level1,
    )
    .map(|chunk| chunk.length as u32)
    .collect()
}

/// The sizes the cross-check walks: the test sizes, the default, and averages
/// that are not a power of two, where the two roundings of `log2` could part.
fn size_sets() -> Vec<PieceSizes> {
    [
        (4 * 1024, 8 * 1024, 32 * 1024),
        (4 * 1024, 6 * 1024, 16 * 1024),
        (8 * 1024, 20 * 1024, 64 * 1024),
        (64 * 1024, 128 * 1024, 512 * 1024),
        (4 * 1024, 4 * 1024 * 1024, 4 * 1024 * 1024),
    ]
    .into_iter()
    .map(|(min, avg, max)| {
        PieceSizes::new(min, avg, max).expect("sizes above the floor and in order")
    })
    .collect()
}

#[test]
fn the_pieces_are_the_reference_cutters() {
    for sizes in size_sets() {
        for bytes in [noise(400_000), prose(400_000), vec![0u8; 300_000]] {
            assert_eq!(
                lengths(&PieceCutter::cut(&bytes, sizes)),
                reference(&bytes, sizes),
                "the cut of {} bytes at {}/{} bytes parts from the reference",
                bytes.len(),
                sizes.min(),
                sizes.max()
            );
        }
    }
}

#[test]
fn a_stream_under_the_minimum_is_one_piece_both_ways() {
    let sizes = PieceSizes::new(4 * 1024, 8 * 1024, 32 * 1024).expect("sizes in order");
    for len in [0, 1, 17, 4 * 1024 - 1, 4 * 1024] {
        let bytes = noise(len);
        assert_eq!(
            lengths(&PieceCutter::cut(&bytes, sizes)),
            reference(&bytes, sizes),
            "a value of {len} bytes"
        );
    }
}

#[test]
fn an_all_zero_stream_falls_back_to_the_maximum_both_ways() {
    let sizes = PieceSizes::new(4 * 1024, 8 * 1024, 32 * 1024).expect("sizes in order");
    let bytes = vec![0u8; 200_000];
    let lengths = lengths(&PieceCutter::cut(&bytes, sizes));
    assert!(lengths.iter().any(|&len| len == sizes.max()));
    assert_eq!(lengths, reference(&bytes, sizes));
}

#[test]
fn the_masks_are_the_reference_masks() {
    // The reference picks its masks from `logarithm2`; this crate rounds the
    // same way with integers. A disagreement shows up as a different cut, so
    // the check is that every average in range cuts alike.
    for bits in 12..=22u32 {
        let avg = 1u32 << bits;
        let sizes = PieceSizes::new(4 * 1024, avg, 4 * 1024 * 1024).expect("sizes in order");
        let bytes = noise(1 << 19);
        assert_eq!(
            lengths(&PieceCutter::cut(&bytes, sizes)),
            reference(&bytes, sizes),
            "an average of 2^{bits} bytes"
        );
    }
}
