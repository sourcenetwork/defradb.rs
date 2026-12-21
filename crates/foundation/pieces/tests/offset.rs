//! Where a byte or a range of a value lies in its pieces: the arithmetic a
//! reader uses to fetch the fewest pieces a read needs, and the edges of it.

mod common;

use common::{cut, noise, sizes};
use pieces::{CutSpec, Offsets, Piece, PieceList, Region};

/// Offsets of pieces of `lens`, in order.
fn offsets_of(lens: &[u32]) -> Offsets {
    let mut offsets = Offsets::default();
    for &len in lens {
        offsets.push(len);
    }
    offsets
}

/// `total` bytes as `len` a piece, so a range past the end can be tried.
fn uniform(total: u32, len: u32) -> Offsets {
    let mut offsets = Offsets::default();
    for _ in 0..total / len {
        offsets.push(len);
    }
    offsets
}

#[test]
fn no_pieces_hold_no_bytes() {
    let offsets = Offsets::default();
    assert_eq!(offsets.total(), 0);
    assert_eq!(offsets.locate(0), None);
    assert_eq!(offsets.locate(1), None);
    assert_eq!(offsets.range(0, 1), None);
}

#[test]
fn a_piece_starts_where_the_pieces_before_it_end() {
    let offsets = offsets_of(&[10, 20, 5]);
    assert_eq!(offsets.total(), 35);
}

#[test]
fn a_byte_is_in_the_piece_that_holds_it() {
    let offsets = offsets_of(&[10, 20, 5]);

    // The edges of each piece: first and last byte, and the byte either side.
    assert_eq!(offsets.locate(0), Some((0, 0)));
    assert_eq!(offsets.locate(9), Some((0, 9)));
    assert_eq!(offsets.locate(10), Some((1, 0)));
    assert_eq!(offsets.locate(29), Some((1, 19)));
    assert_eq!(offsets.locate(30), Some((2, 0)));
    assert_eq!(offsets.locate(34), Some((2, 4)));

    // At and past the end there is no piece holding it.
    assert_eq!(offsets.locate(35), None);
    assert_eq!(offsets.locate(u64::MAX), None);
}

#[test]
fn a_range_lies_in_the_pieces_it_covers_and_no_others() {
    let offsets = offsets_of(&[10, 20, 5]);

    // Well inside one piece: that piece alone, two bytes in, kept to the fifth.
    assert_eq!(
        offsets.range(2, 3),
        Some(Region {
            from: 0,
            to: 0,
            skip: 2,
            keep: 5,
        })
    );

    // Crossing one boundary: two pieces, the first from its ninth byte, the
    // second keeping four.
    assert_eq!(
        offsets.range(9, 5),
        Some(Region {
            from: 0,
            to: 1,
            skip: 9,
            keep: 4,
        })
    );

    // Starting and ending on a boundary keeps each piece whole.
    assert_eq!(
        offsets.range(10, 20),
        Some(Region {
            from: 1,
            to: 1,
            skip: 0,
            keep: 20,
        })
    );

    // Every piece.
    assert_eq!(
        offsets.range(0, 35),
        Some(Region {
            from: 0,
            to: 2,
            skip: 0,
            keep: 5,
        })
    );

    // The last byte of the value: the last piece kept whole, read from its
    // fifth byte, which is the pair `[skip..keep]` on that one piece.
    assert_eq!(
        offsets.range(34, 1),
        Some(Region {
            from: 2,
            to: 2,
            skip: 4,
            keep: 5,
        })
    );
}

#[test]
fn a_range_past_the_end_stops_at_it() {
    let offsets = offsets_of(&[10, 20, 5]);

    // As long as the value, so all of it.
    assert_eq!(
        offsets.range(0, 35),
        offsets.range(0, u64::MAX),
        "a range of every byte there is"
    );
    assert_eq!(
        offsets.range(15, u64::from(u32::MAX)),
        Some(Region {
            from: 1,
            to: 2,
            skip: 5,
            keep: 5,
        })
    );
    assert_eq!(
        offsets.range(0, u64::MAX),
        Some(Region {
            from: 0,
            to: 2,
            skip: 0,
            keep: 5,
        })
    );
    // A length that overflows a `u64` when added: the end saturates, not wraps.
    assert_eq!(
        offsets.range(30, u64::MAX),
        Some(Region {
            from: 2,
            to: 2,
            skip: 0,
            keep: 5,
        })
    );
}

#[test]
fn a_range_of_no_bytes_or_a_range_past_the_end_covers_nothing() {
    let offsets = offsets_of(&[10, 20, 5]);
    assert_eq!(offsets.range(0, 0), None, "a range of no bytes");
    assert_eq!(offsets.range(35, 1), None, "a range starting at the end");
    assert_eq!(offsets.range(36, 5), None, "a range starting past the end");
    assert_eq!(
        offsets.range(u64::MAX, u64::MAX),
        None,
        "a range at the far end of the number line"
    );
}

#[test]
fn a_range_of_a_value_is_the_pieces_the_cut_made() {
    let bytes = noise(120_000);
    let pieces: Vec<Piece> = cut(&bytes, sizes());
    let total = bytes.len() as u64;
    let list =
        PieceList::from_pieces(CutSpec::fastcdc_v1(sizes()), &pieces).expect("pieces in order");
    assert!(pieces.len() > 4, "{} pieces", pieces.len());

    // Both arithmetic and the list agree about every piece's edges.
    for (index, piece) in pieces.iter().enumerate() {
        assert_eq!(list.locate(piece.offset()), Some((index, 0)));
        let last = piece.offset() + u64::from(piece.len()) - 1;
        assert_eq!(list.locate(last), Some((index, piece.len() - 1)));
    }

    // A read that spans the whole value covers every piece whole, which is what
    // a reader that wants the value does after it has the root.
    assert_eq!(
        list.range(0, total),
        Some(Region {
            from: 0,
            to: pieces.len() - 1,
            skip: 0,
            keep: pieces.last().expect("a piece").len(),
        })
    );

    // A read of a few bytes at a piece boundary names the two pieces it needs,
    // which is the point: a read that spans a boundary pays for two pieces and
    // no more.
    let boundary = pieces[1].offset();
    let region = list
        .range(boundary - 1, 3)
        .expect("three bytes inside the value");
    assert_eq!(region.from, 0);
    assert_eq!(region.to, 1);
    assert_eq!(region.skip, pieces[0].len() - 1);
    assert_eq!(region.keep, 2);
}

#[test]
fn a_range_that_starts_before_the_end_and_runs_past_it_is_the_tail() {
    let offsets = uniform(100, 10);
    assert_eq!(offsets.total(), 100);
    assert_eq!(
        offsets.range(95, 50),
        Some(Region {
            from: 9,
            to: 9,
            skip: 5,
            keep: 10,
        })
    );
    assert_eq!(
        offsets.range(50, 1_000),
        Some(Region {
            from: 5,
            to: 9,
            skip: 0,
            keep: 10,
        })
    );
}

#[test]
fn every_byte_of_a_value_is_in_exactly_one_piece_and_one_range() {
    let offsets = uniform(60, 10);

    // Walking byte by byte: locate names one piece each time, and the piece it
    // names is exactly the one the one-byte range covers.
    for offset in 0..60u64 {
        let (index, inside) = offsets.locate(offset).expect("a byte inside the value");
        assert!(inside < 10, "{offset} is {inside} bytes into piece {index}");
        assert_eq!(
            offsets.range(offset, 1),
            Some(Region {
                from: index,
                to: index,
                skip: inside,
                keep: inside + 1,
            }),
            "the byte at {offset}"
        );
    }
    assert_eq!(offsets.locate(60), None);
}

#[test]
fn a_lookup_over_a_cut_value_adds_up_the_pieces_before_it() {
    // Every byte of a real cut, against the sum the model's walk is: the pieces
    // before the located one, then how far into it the byte is, is the byte. A
    // lookup that answered an earlier piece fails here on the first byte past
    // that piece's end.
    let bytes = noise(120_000);
    let pieces = cut(&bytes, sizes());
    let list =
        PieceList::from_pieces(CutSpec::fastcdc_v1(sizes()), &pieces).expect("pieces in order");

    let mut start = 0u64;
    for (index, entry) in list.entries().iter().enumerate() {
        let len = u64::from(entry.len());
        for inside in 0..len {
            assert_eq!(
                list.locate(start + inside),
                Some((index, inside as u32)),
                "byte {} of the value",
                start + inside
            );
        }
        start += len;
    }
    assert_eq!(start, list.total_len());
    assert_eq!(list.locate(start), None);
}

#[test]
fn a_whole_piece_range_keeps_the_piece_whole() {
    let offsets = offsets_of(&[10, 20, 5]);

    // Each piece taken on its own: what a reader that has one piece and wants
    // all of it asks for.
    for (start, len) in [(0u64, 10u32), (10, 20), (30, 5)] {
        let region = offsets.range(start, u64::from(len)).expect("a piece");
        assert_eq!(region.from, region.to);
        assert_eq!(region.skip, 0);
        assert_eq!(region.keep, len);
    }
}

#[test]
fn offsets_of_the_pieces_a_list_holds_are_the_offsets_the_list_reports() {
    let bytes = noise(120_000);
    let pieces = cut(&bytes, sizes());
    let list =
        PieceList::from_pieces(CutSpec::fastcdc_v1(sizes()), &pieces).expect("pieces in order");
    let from_pieces = offsets_of(&common::lengths(&pieces));
    assert_eq!(from_pieces.total(), list.total_len());
    for offset in (0..list.total_len()).step_by(97) {
        assert_eq!(from_pieces.locate(offset), list.locate(offset));
    }
}

#[test]
fn offsets_says_what_it_holds_when_printed() {
    let offsets = offsets_of(&[10, 20, 5]);
    assert_eq!(format!("{offsets:?}"), "Offsets(3 pieces, 35 bytes)");
    assert_eq!(
        format!("{:?}", Offsets::default()),
        "Offsets(0 pieces, 0 bytes)"
    );
}

#[test]
fn two_offsets_are_equal_when_they_hold_the_same_pieces() {
    assert_eq!(offsets_of(&[10, 20]), offsets_of(&[10, 20]));
    assert_ne!(offsets_of(&[10, 20]), offsets_of(&[15, 15]));
    assert_ne!(offsets_of(&[10, 20]), offsets_of(&[10]));
}
