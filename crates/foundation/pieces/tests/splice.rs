//! An edit of a value: the new list is exactly the cut of the whole new value, and
//! only the old pieces around the change are read.

mod common;

use std::ops::Range;

use common::{cut, noise, prose, sizes, Stream};
use pieces::{CutSpec, Error, Piece, PieceList, PieceSizes, PieceSplice};
use rapidhash::RapidHashSet;

/// Splices `old[..at]` with `new` and `old[resume..]`, returning the new list and
/// every old range the splice read. Every piece the list names must be an old one
/// or one the splice handed out, or a store would miss it.
fn spliced(
    old: &[u8],
    at: u64,
    resume: u64,
    new: &[u8],
    sizes: PieceSizes,
) -> (PieceList, Vec<Range<u64>>) {
    let old_pieces = cut(old, sizes);
    let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &old_pieces).expect("a list");
    let mut splice = PieceSplice::new(list, at, resume).expect("a splice inside the value");
    let mut reads = Vec::new();
    let mut closed = Vec::new();
    let lead = splice.lead();
    if !lead.is_empty() {
        let bytes = &old[lead.start as usize..lead.end as usize];
        closed.extend(splice.write(bytes).expect("the lead"));
        reads.push(lead);
    }
    for slice in new.chunks(1_000) {
        closed.extend(splice.write(slice).expect("new bytes"));
    }
    while let Some(range) = splice.wants() {
        let bytes = &old[range.start as usize..range.end as usize];
        closed.extend(splice.feed(bytes).expect("the bytes wanted"));
        reads.push(range);
    }
    let (open, list) = splice.finish().expect("nothing is wanted any more");
    closed.extend(open);
    let known: RapidHashSet<_> = old_pieces.iter().chain(&closed).map(Piece::hash).collect();
    assert!(list
        .entries()
        .iter()
        .all(|entry| known.contains(&entry.hash())));
    (list, reads)
}

/// The list the new value gives when cut whole.
fn whole(old: &[u8], at: u64, resume: u64, new: &[u8], sizes: PieceSizes) -> PieceList {
    let mut value = Vec::new();
    value.extend_from_slice(&old[..at as usize]);
    value.extend_from_slice(new);
    value.extend_from_slice(&old[resume as usize..]);
    PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut(&value, sizes))
        .expect("a cut is a list")
}

/// The offsets where the pieces of `list` start, each followed by its end.
fn boundaries(list: &PieceList) -> Vec<u64> {
    let mut offsets = vec![0];
    for entry in list.entries() {
        offsets.push(offsets[offsets.len() - 1] + u64::from(entry.len()));
    }
    offsets
}

#[test]
#[mantra_macros::req_test("defra.piece.edit")]
fn a_write_in_the_middle_gives_the_cut_of_the_whole() {
    let sizes = sizes();
    let old = noise(600_000);
    let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut(&old, sizes))
        .expect("a cut is a list");
    let edges = boundaries(&list);
    let end = old.len() as u64;
    let mut stream = Stream::new(0xed17);
    for n in 0..200u64 {
        let at = match n % 4 {
            0 => {
                let edge = edges[(stream.next_u64() % edges.len() as u64) as usize];
                (edge + stream.next_u64() % 4).saturating_sub(1).min(end)
            }
            _ => stream.next_u64() % end,
        };
        let len = match n % 7 {
            0 => 0,
            _ => stream.next_u64() % 4_000,
        };
        let resume = (at + len).min(end);
        let new = Stream::new(stream.next_u64()).bytes(len as usize);
        let (got, _) = spliced(&old, at, resume, &new, sizes);
        assert_eq!(
            got,
            whole(&old, at, resume, &new, sizes),
            "at {at}, len {len}"
        );
        assert_eq!(got.spec(), &CutSpec::fastcdc_v1(sizes));
    }
}

#[test]
#[mantra_macros::req_test("defra.piece.edit")]
fn an_append_cuts_the_old_last_piece_again() {
    let sizes = sizes();
    for old in [noise(600_000), prose(600_000)] {
        let end = old.len() as u64;
        let new = noise(9_000);
        let (got, _) = spliced(&old, end, end, &new, sizes);
        assert_eq!(got, whole(&old, end, end, &new, sizes));
    }
}

#[test]
#[mantra_macros::req_test("defra.piece.edit")]
fn a_value_cut_short_keeps_every_piece_before_the_end() {
    let sizes = sizes();
    let old = noise(600_000);
    let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut(&old, sizes))
        .expect("a cut is a list");
    let edges = boundaries(&list);
    let edge = edges[edges.len() / 2];
    let end = old.len() as u64;
    for at in [edge - 1, edge, edge + 1, edge + 2, 0] {
        let (got, _) = spliced(&old, at, end, &[], sizes);
        assert_eq!(got, whole(&old, at, end, &[], sizes), "cut to {at}");
        // the cutter looks two bytes past a piece before it closes it
        let kept = list.locate(at.saturating_sub(2));
        let before = kept.expect("inside the value").0;
        assert_eq!(
            got.entries()[..before],
            list.entries()[..before],
            "cut to {at}"
        );
    }
    // nothing is left of the old value, and no piece is kept before the end
    let (got, _) = spliced(&old, 0, old.len() as u64, &[], sizes);
    assert!(got.is_empty(), "a value cut to nothing has no piece");
}

#[test]
#[mantra_macros::req_test("defra.piece.edit")]
fn an_insert_and_a_removal_give_the_cut_of_the_whole() {
    let sizes = sizes();
    let old = noise(600_000);
    let mut stream = Stream::new(0x5e1ec7);
    for _ in 0..40u64 {
        let at = stream.next_u64() % (old.len() as u64 - 5_000);
        let removed = stream.next_u64() % 5_000;
        let added = if stream.next_u64() % 2 == 0 {
            removed + 1 + stream.next_u64() % 200
        } else {
            removed / 2
        };
        let resume = at + removed;
        assert_ne!(resume - at, added);
        let new = Stream::new(stream.next_u64()).bytes(added as usize);
        let (got, _) = spliced(&old, at, resume, &new, sizes);
        assert_eq!(
            got,
            whole(&old, at, resume, &new, sizes),
            "at {at}, removed {removed}, added {added}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.piece.edit")]
fn an_edit_reads_only_the_pieces_around_it() {
    let sizes = sizes();
    let old = noise(600_000);
    let at = 300_000u64;
    let resume = at + 100;
    let new = noise(100);
    let (got, reads) = spliced(&old, at, resume, &new, sizes);
    assert_eq!(got, whole(&old, at, resume, &new, sizes));
    assert!(
        reads.len() <= 8,
        "a 100 byte change read {} old pieces",
        reads.len()
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.edit")]
fn an_empty_old_value_takes_an_append() {
    let sizes = sizes();
    let new = noise(40_000);
    let (got, reads) = spliced(&[], 0, 0, &new, sizes);
    assert!(reads.is_empty(), "nothing of the old value to read");
    assert_eq!(got, whole(&[], 0, 0, &new, sizes));
}

#[test]
#[mantra_macros::req_test("defra.piece.edit")]
fn a_splice_outside_the_value_is_refused() {
    let sizes = sizes();
    let old = noise(600_000);
    let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut(&old, sizes))
        .expect("a cut is a list");
    let end = old.len() as u64;
    assert!(matches!(
        PieceSplice::new(list.clone(), 10, 5),
        Err(Error::SpliceOutside { .. })
    ));
    assert!(matches!(
        PieceSplice::new(list.clone(), end, end + 1),
        Err(Error::SpliceOutside { .. })
    ));
    assert!(matches!(
        PieceSplice::new(list, end + 1, end + 1),
        Err(Error::SpliceOutside { .. })
    ));
}

#[test]
#[mantra_macros::req_test("defra.piece.edit")]
fn a_splice_out_of_order_is_refused() {
    let sizes = sizes();
    let old = noise(600_000);
    let list = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &cut(&old, sizes))
        .expect("a cut is a list");
    let splice = PieceSplice::new(list.clone(), 300_000, 300_100).expect("inside the value");
    assert!(
        !splice.lead().is_empty(),
        "the change starts inside a piece"
    );
    assert!(matches!(
        splice.finish(),
        Err(Error::SpliceUnfinished { .. })
    ));

    let mut splice = PieceSplice::new(list, 300_000, 300_100).expect("inside the value");
    let lead = splice.lead();
    let bytes = &old[lead.start as usize..lead.end as usize];
    splice.write(bytes).expect("the lead");
    let range = splice.wants().expect("old bytes follow");
    assert!(matches!(
        splice.feed(&old[..1]),
        Err(Error::SpliceFeed { got: 1, .. })
    ));
    let bytes = &old[range.start as usize..range.end as usize];
    splice.feed(bytes).expect("the bytes wanted");
    assert!(matches!(splice.write(&[1]), Err(Error::SpliceFed)));
}
