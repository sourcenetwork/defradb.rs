//! The bounds every cut keeps, at every size set the crate publishes: the
//! pieces of a value are its bytes in order, no piece is outside the sizes it
//! was cut at, and every byte falls in exactly one piece.

mod common;

use common::{joined, lengths, Stream};
use pieces::{CutSpec, PieceCutter, PieceHash, PieceList, PieceSizes};
use proptest::prelude::*;

/// The three size sets a node is expected to run: a small one, the default a
/// node ships with, and one whose average is far from its bounds.
fn published() -> [PieceSizes; 3] {
    [
        PieceSizes::new(16 * 1024, 32 * 1024, 128 * 1024)
            .expect("sizes above the floor and in order"),
        PieceSizes::DEFAULT,
        PieceSizes::new(256 * 1024, 1024 * 1024, 4096 * 1024)
            .expect("sizes above the floor and in order"),
    ]
}

/// `len` bytes of `seed`, and for every seventh seed a run the gear hash never
/// cuts, so the maximum fallback is walked too.
fn value(seed: u64, len: usize) -> Vec<u8> {
    if seed.is_multiple_of(7) {
        vec![0u8; len]
    } else {
        Stream::new(seed).bytes(len)
    }
}

/// What every cut of every size set must hold, asserted for one value.
fn assert_bounds(bytes: &[u8], sizes: PieceSizes, seed: u64) {
    let pieces = PieceCutter::cut(bytes, sizes);
    let case = || format!("seed {seed}, {} bytes at {sizes:?}", bytes.len());

    // Nothing is lost and nothing is invented: the pieces are the value.
    assert_eq!(joined(&pieces), bytes, "{}", case());

    // Every piece but the last is inside the sizes it was cut at, and the last
    // is whatever the value ended on, so only its maximum binds.
    let (last, rest) = match pieces.split_last() {
        Some(split) => split,
        None => {
            assert!(bytes.is_empty(), "{}", case());
            return;
        }
    };
    for piece in rest {
        assert!(
            piece.len() >= sizes.min() && piece.len() <= sizes.max(),
            "a piece of {} bytes is outside {}..={} ({})",
            piece.len(),
            sizes.min(),
            sizes.max(),
            case()
        );
    }
    assert!(
        !last.is_empty() && last.len() <= sizes.max(),
        "the last piece is {} bytes ({})",
        last.len(),
        case()
    );

    // The pieces follow each other: index and offset are where the cut put
    // them, and each is addressed by the hash of its own bytes alone.
    let mut offset = 0;
    for (index, piece) in pieces.iter().enumerate() {
        assert_eq!(piece.index(), index as u64, "{}", case());
        assert_eq!(piece.offset(), offset, "{}", case());
        assert_eq!(piece.hash(), PieceHash::of(piece.bytes()), "{}", case());
        offset += u64::from(piece.len());
    }
    assert_eq!(offset as usize, bytes.len(), "{}", case());

    // The list is the same cut, and every byte of the value is in exactly one
    // of its pieces.
    let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &pieces)
        .expect("a cutter emits its pieces in order");
    assert_eq!(list.total_len() as usize, bytes.len(), "{}", case());
    assert_eq!(
        list.entries()
            .iter()
            .map(|entry| entry.len())
            .collect::<Vec<_>>(),
        lengths(&pieces),
        "{}",
        case()
    );
    for (place, piece) in pieces.iter().enumerate() {
        assert_eq!(list.locate(piece.offset()), Some((place, 0)), "{}", case());
    }
}

proptest! {
    // Enough seeds to walk every branch of the mask and the fallback, few
    // enough that the widest size set still runs the suite in a second.
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    #[test]
    fn every_piece_of_every_published_size_set_is_inside_its_bounds(
        seed in any::<u64>(),
        extra in 0usize..=(2 * 16 * 1024),
    ) {
        for sizes in published() {
            // Short of a piece's worth of bytes for the small set, a handful of
            // pieces for the wide one: every set sees a cut, none sees a value
            // so long the widest set costs more than the rest of the suite.
            let len = sizes.min() as usize * 2 + extra;
            assert_bounds(&value(seed, len), sizes, seed);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 8, ..ProptestConfig::default() })]

    #[test]
    fn a_value_cut_at_the_widest_set_is_cut_the_same_however_it_is_fed(
        seed in any::<u64>(),
        first in 1usize..=8 * 1024,
        step in 1usize..=4 * 1024,
    ) {
        let sizes = published()[2];
        let bytes = value(seed, sizes.min() as usize * 5 + first);
        let one_call = PieceCutter::cut(&bytes, sizes);

        let mut cutter = PieceCutter::new(sizes);
        let mut pieces = Vec::new();
        for slice in bytes.chunks(step) {
            pieces.extend(cutter.push(slice));
        }
        pieces.extend(cutter.finish());
        prop_assert_eq!(pieces, one_call);
    }
}
