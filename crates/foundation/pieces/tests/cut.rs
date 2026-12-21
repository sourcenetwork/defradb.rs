//! The cut itself: the pieces of a value cover it exactly, stay inside the
//! sizes, and are the same whatever slices the bytes arrive in.

mod common;

use common::{cut, hashes, joined, lengths, noise, prose, sizes, Stream};
use pieces::{CutSpec, Piece, PieceCutter, PieceHash, PieceList, PieceSizes};
use rapidhash::RapidHashSet;

#[test]
fn an_empty_value_has_no_piece() {
    let mut cutter = PieceCutter::new(sizes());
    assert!(cutter.push(&[]).is_empty());
    assert!(cutter.finish().is_empty());
    assert_eq!(cutter.held(), 0);
    assert!(cut(&[], sizes()).is_empty());
}

#[test]
fn a_value_below_the_minimum_is_one_short_piece() {
    let bytes = noise(1_000);
    let pieces = cut(&bytes, sizes());
    assert_eq!(lengths(&pieces), [1_000]);
    assert_eq!(pieces[0].bytes(), &bytes[..]);
    assert_eq!(pieces[0].index(), 0);
    assert_eq!(pieces[0].offset(), 0);
}

#[test]
fn a_value_of_exactly_the_minimum_is_one_piece() {
    let bytes = noise(4 * 1024);
    let pieces = cut(&bytes, sizes());
    assert_eq!(lengths(&pieces), [4 * 1024]);
}

#[test]
fn the_pieces_cover_the_value_exactly() {
    for bytes in [noise(200_000), prose(200_000)] {
        let pieces = cut(&bytes, sizes());
        assert!(pieces.len() > 1, "a long value is cut more than once");
        assert_eq!(joined(&pieces), bytes);

        let mut offset = 0;
        for (index, piece) in pieces.iter().enumerate() {
            assert_eq!(piece.index(), index as u64);
            assert_eq!(piece.offset(), offset);
            assert!(!piece.is_empty());
            assert_eq!(piece.len() as usize, piece.bytes().len());
            offset += u64::from(piece.len());
        }
        assert_eq!(offset as usize, bytes.len());
    }
}

#[test]
fn every_piece_but_the_last_is_at_least_the_minimum() {
    let sizes = sizes();
    let created = |bytes: &[u8]| {
        let pieces = cut(bytes, sizes);
        let (last, rest) = pieces.split_last().expect("a long value is cut");
        for piece in rest {
            assert!(
                piece.len() >= sizes.min(),
                "piece of {} bytes is below the {} byte minimum",
                piece.len(),
                sizes.min()
            );
        }
        // The last piece is whatever the stream ended on, so only the cutter
        // can say it is short, never the loop above.
        assert!(last.len() <= sizes.max());
    };
    created(&noise(300_000));
    created(&prose(300_000));
}

#[test]
fn no_piece_is_longer_than_the_maximum() {
    let sizes = sizes();
    for bytes in [noise(400_000), prose(400_000), vec![0u8; 200_000]] {
        for piece in cut(&bytes, sizes) {
            assert!(
                piece.len() <= sizes.max(),
                "piece of {} bytes is past the {} byte maximum",
                piece.len(),
                sizes.max()
            );
        }
    }
}

#[test]
fn a_piece_is_hashed_from_its_own_bytes_alone() {
    for piece in cut(&noise(150_000), sizes()) {
        assert_eq!(piece.hash(), PieceHash::of(piece.bytes()));
    }
}

#[test]
fn the_mean_piece_is_near_the_configured_average() {
    let sizes = sizes();
    let pieces = cut(&noise(4 * 1024 * 1024), sizes);
    let mean = 4 * 1024 * 1024 / pieces.len();
    let avg = sizes.avg() as usize;
    assert!(
        mean > avg / 2 && mean < avg * 2,
        "mean piece of {mean} bytes is far from the configured {avg}"
    );
}

#[test]
fn the_cut_does_not_depend_on_the_slices() {
    let bytes = noise(150_000);
    let one_call = cut(&bytes, sizes());
    for step in [1, 2, 3, 7, 64, 997, 60_000] {
        let mut cutter = PieceCutter::new(sizes());
        let mut pieces = Vec::new();
        for slice in bytes.chunks(step) {
            pieces.extend(cutter.push(slice));
        }
        pieces.extend(cutter.finish());
        assert_eq!(pieces, one_call, "sliced by {step} bytes");
    }
}

#[test]
fn the_cut_does_not_depend_on_random_slices() {
    let bytes = noise(150_000);
    let one_call = cut(&bytes, sizes());
    let mut stream = Stream::new(11);
    let mut cutter = PieceCutter::new(sizes());
    let mut pieces = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let step = 1 + (stream.next_u64() % 4_096) as usize;
        let end = (at + step).min(bytes.len());
        pieces.extend(cutter.push(&bytes[at..end]));
        at = end;
    }
    pieces.extend(cutter.finish());
    assert_eq!(pieces, one_call);
}

#[test]
fn the_cutter_holds_no_more_than_a_piece() {
    let sizes = sizes();
    let bytes = noise(200_000);
    let mut cutter = PieceCutter::new(sizes);
    for slice in bytes.chunks(3_001) {
        cutter.push(slice);
        assert!(cutter.held() <= sizes.max() as usize);
    }
}

#[test]
fn a_piece_is_cut_from_its_own_bytes_alone() {
    let sizes = sizes();
    let bytes = noise(300_000);
    let pieces = cut(&bytes, sizes);

    // Whatever came before it, a piece that starts at a boundary is cut the
    // same way as a value that begins there: the cut reads only its own bytes.
    for start in [pieces[1].offset(), pieces[pieces.len() / 2].offset()] {
        let suffix = &bytes[start as usize..];
        let expected: Vec<_> = pieces
            .iter()
            .filter(|piece| piece.offset() >= start)
            .map(|piece| (piece.len(), piece.hash()))
            .collect();
        let actual: Vec<_> = cut(suffix, sizes)
            .iter()
            .map(|piece| (piece.len(), piece.hash()))
            .collect();
        assert_eq!(actual, expected, "a suffix from {start}");
    }
}

#[test]
fn a_join_re_cuts_only_the_piece_it_falls_in() {
    let sizes = sizes();
    let head = noise(90_000);
    let tail = prose(120_000);
    let head_pieces = cut(&head, sizes);

    let mut whole = head.clone();
    whole.extend_from_slice(&tail);
    let pieces = cut(&whole, sizes);

    // Every piece the head had closed before the join is the joined value's
    // piece too, and the pieces past the join are the tail's own from there on.
    let shared = head_pieces
        .iter()
        .zip(&pieces)
        .take_while(|(left, right)| left.hash() == right.hash())
        .count();
    assert!(shared > 0, "the join keeps the head's closed pieces");

    let after_join = pieces
        .iter()
        .find(|piece| piece.offset() + u64::from(piece.len()) > head.len() as u64)
        .expect("a piece holds the join");
    let suffix_start = (after_join.offset() + u64::from(after_join.len())) as usize;
    let suffix = &whole[suffix_start..];
    let rest_of_whole: Vec<_> = pieces
        .iter()
        .filter(|piece| piece.offset() >= suffix_start as u64)
        .map(|piece| (piece.len(), piece.hash()))
        .collect();
    let rest_of_suffix: Vec<_> = cut(suffix, sizes)
        .iter()
        .map(|piece| (piece.len(), piece.hash()))
        .collect();
    assert_eq!(rest_of_whole, rest_of_suffix);
}

#[test]
fn an_edit_re_cuts_only_the_pieces_around_it() {
    let sizes = sizes();
    let mut original = noise(300_000);
    let before = cut(&original, sizes);

    let at = 150_000;
    original[at] ^= 0xff;
    let after = cut(&original, sizes);

    let unchanged = before
        .iter()
        .zip(&after)
        .take_while(|(left, right)| left.hash() == right.hash())
        .count();
    assert!(unchanged > 0, "pieces before the edit survive it");
    let unchanged_from_the_end = before
        .iter()
        .rev()
        .zip(after.iter().rev())
        .take_while(|(left, right)| left.hash() == right.hash())
        .count();
    assert!(
        unchanged_from_the_end > 0,
        "pieces after the edit survive it"
    );
}

#[test]
fn appending_bytes_leaves_the_earlier_pieces_alone() {
    let sizes = sizes();
    let head = noise(120_000);
    let before = cut(&head, sizes);

    let mut whole = head.clone();
    whole.extend_from_slice(&noise(120_000));
    let after = cut(&whole, sizes);

    let shared = before
        .iter()
        .zip(&after)
        .take_while(|(left, right)| left.hash() == right.hash())
        .count();
    assert!(
        shared > 0,
        "an append re-cuts no piece the cut had already closed"
    );
}

#[test]
fn a_stream_the_hash_never_cuts_is_cut_at_the_maximum() {
    let sizes = sizes();
    let bytes = vec![0u8; 100];
    let pieces = cut(&bytes, sizes);
    assert_eq!(lengths(&pieces), [100]);

    // The fallback, not the hash: every position below the maximum was tested
    // and none closed the piece, so the piece is a full maximum wide.
    let bytes = vec![0u8; sizes.max() as usize * 2 + 17];
    let pieces = cut(&bytes, sizes);
    assert_eq!(joined(&pieces), bytes);
    assert!(pieces.len() >= 2);
    for piece in &pieces {
        assert!(piece.len() <= sizes.max());
    }
}

#[test]
fn an_edit_in_32_mib_leaves_ninety_percent_of_the_pieces_alone() {
    let sizes = PieceSizes::DEFAULT;
    let mut bytes = noise(32 * 1024 * 1024);
    let before = cut(&bytes, sizes);

    // Sixteen bytes flipped in the middle: a word, against a piece of a hundred
    // and twenty-eight kilobytes on average.
    let at = bytes.len() / 2;
    for byte in &mut bytes[at..at + 16] {
        *byte ^= 0xff;
    }
    let after = cut(&bytes, sizes);

    let head = before
        .iter()
        .zip(&after)
        .take_while(|(left, right)| left.hash() == right.hash())
        .count();
    let tail = before
        .iter()
        .rev()
        .zip(after.iter().rev())
        .take_while(|(left, right)| left.hash() == right.hash())
        .count();
    // A cut that re-synchronized before the end cannot have counted the same
    // piece from both sides.
    let tail = tail.min(before.len() - head);

    // The whole claim of content-defined cutting: the cut returns to the same
    // boundaries a piece or two past the edit, so a sixteen-byte change costs
    // a few hundred kilobytes of re-upload, not thirty-two megabytes.
    let shared: u64 = before[..head]
        .iter()
        .chain(&before[before.len() - tail..])
        .map(|piece| u64::from(piece.len()))
        .sum();
    let shared_fraction = shared as f64 / bytes.len() as f64;
    assert!(
        shared_fraction >= 0.90,
        "only {:.1}% of the bytes of a 32 MiB value survived a sixteen-byte edit\
         ({} of {} pieces)",
        shared_fraction * 100.0,
        head + tail,
        before.len()
    );
    assert!(
        (head + tail) as f64 / before.len() as f64 >= 0.90,
        "only {} of {} pieces survived a sixteen-byte edit",
        head + tail,
        before.len()
    );

    // The edit is still in the value, cut the same way twice.
    assert_eq!(joined(&after), bytes);
    assert_eq!(after, cut(&bytes, sizes));
}

#[test]
fn one_write_emits_every_piece_its_bytes_close() {
    // 32 KiB at 4/8/32 KiB closes three pieces well before the input ends; a
    // caller that settles what `push` returns must get all three now, not one
    // now and the others whenever more bytes happen to arrive.
    let sizes = PieceSizes::new(4 * 1024, 8 * 1024, 32 * 1024).expect("sizes in order");
    let bytes = noise(32 * 1024);
    let whole = cut(&bytes, sizes);
    assert!(
        whole.len() >= 3,
        "32 KiB is several pieces at these sizes, not {}",
        whole.len()
    );
    let closed = whole.len() - 1;

    let mut cutter = PieceCutter::new(sizes);
    let emitted = cutter.push(&bytes);
    assert_eq!(
        lengths(&emitted),
        lengths(&whole)[..closed],
        "one write emits every piece whose bytes it holds"
    );

    // The pieces are the cut's own, in order, and only the last one waits: what
    // the write emitted and what `finish` hands over are the whole cut, split.
    let rest = cutter.finish();
    assert_eq!(lengths(&rest), lengths(&whole)[closed..]);
    assert_eq!(
        joined(&rest),
        bytes[whole[..closed]
            .iter()
            .map(|p| p.len() as usize)
            .sum::<usize>()..]
    );
    let all: Vec<Piece> = emitted.into_iter().chain(rest).collect();
    assert_eq!(lengths(&all), lengths(&whole));
    assert_eq!(joined(&all), bytes);
    for (index, piece) in all.iter().enumerate() {
        assert_eq!(piece.index(), index as u64, "the pieces keep their place");
    }
}

#[test]
fn a_writer_hands_every_closed_piece_to_its_sink_before_a_write_returns() {
    // The sink is the observable: with a 32 KiB write and the same sizes, the
    // pieces closed by those bytes must already be in it.
    let sizes = PieceSizes::new(4 * 1024, 8 * 1024, 32 * 1024).expect("sizes in order");
    let bytes = noise(32 * 1024);
    let whole = cut(&bytes, sizes);

    let mut writer = pieces::PieceWriter::with_sizes(sizes, Vec::new()).expect("sizes in order");
    writer.write(&bytes).expect("a sink that never fails");
    let closed = writer.pieces();
    assert_eq!(
        closed,
        whole.len() - 1,
        "every piece the write closed reached the sink"
    );

    let (_, _, list, kept) = writer.finish_with_sink().expect("a sink that never fails");
    assert_eq!(list.len(), whole.len());
    assert_eq!(lengths(&kept), lengths(&whole));
    assert_eq!(joined(&kept), bytes);
}

#[test]
fn sizes_are_what_the_cutter_was_built_with() {
    let sizes = PieceSizes::DEFAULT;
    assert_eq!(PieceCutter::new(sizes).sizes(), sizes);
    assert_eq!(PieceCutter::default().sizes(), PieceSizes::DEFAULT);
}

#[test]
fn the_default_cut_matches_the_small_sizes_cut_in_kind() {
    let bytes = noise(3 * 1024 * 1024);
    let pieces = cut(&bytes, PieceSizes::DEFAULT);
    assert!(pieces.len() > 3, "3 MiB is cut into several pieces");
    assert_eq!(joined(&pieces), bytes);
    for piece in &pieces[..pieces.len() - 1] {
        assert!(piece.len() >= PieceSizes::DEFAULT.min());
        assert!(piece.len() <= PieceSizes::DEFAULT.max());
    }
    // The whole cut, lengths and hashes, against the reference cutter's lengths
    // and slices of the value taken here: an answer built outside this crate,
    // not the cut compared with itself. A cutter that hashed other bytes, or
    // moved a boundary, fails on a hash of the reference's own slice.
    let reference = reference_lengths(&bytes, PieceSizes::DEFAULT);
    assert_eq!(
        lengths(&pieces),
        reference,
        "the default cut is the reference cutter's"
    );
    let mut at = 0usize;
    let expected: Vec<PieceHash> = reference
        .iter()
        .map(|len| {
            let slice = &bytes[at..at + *len as usize];
            at += *len as usize;
            PieceHash::of(slice)
        })
        .collect();
    assert_eq!(at, bytes.len(), "the reference cut covers the value");
    assert_eq!(hashes(&pieces), expected);
}

/// The piece lengths `fastcdc` 3.2.1's 2020 cutter emits for `bytes`: the
/// independent answer the crate's own cut must agree with.
fn reference_lengths(bytes: &[u8], sizes: PieceSizes) -> Vec<u32> {
    fastcdc::v2020::FastCDC::with_level(
        bytes,
        sizes.min(),
        sizes.avg(),
        sizes.max(),
        fastcdc::v2020::Normalization::Level1,
    )
    .map(|chunk| chunk.length as u32)
    .collect()
}

#[test]
fn ten_insertions_in_32_mib_rewrite_only_the_pieces_around_them() {
    let sizes = PieceSizes::DEFAULT;
    let mut bytes = noise(32 * 1024 * 1024);
    let before = cut(&bytes, sizes);

    // Ten kilobytes of other bytes, at ten offsets evenly spread through the
    // value: the spread is what a single edit cannot show, and ten insertions
    // that each re-cut for good would take the value's whole tail with them.
    const INSERTS: usize = 10;
    const INSERTED: usize = 1_024;
    let mut insertions = Stream::new(0x1_5557);
    for index in 1..=INSERTS {
        let at = index * bytes.len() / (INSERTS + 1);
        bytes.splice(at..at, insertions.bytes(INSERTED));
    }
    let after = cut(&bytes, sizes);

    let old: RapidHashSet<PieceHash> = before.iter().map(Piece::hash).collect();
    let new: RapidHashSet<PieceHash> = after.iter().map(Piece::hash).collect();
    let absent = after
        .iter()
        .filter(|piece| !old.contains(&piece.hash()))
        .count();
    let survived = before
        .iter()
        .filter(|piece| new.contains(&piece.hash()))
        .count();

    // What a peer that holds the old version fetches to take the new one: the
    // pieces it lacks and the list naming them.
    let fetched: u64 = after
        .iter()
        .filter(|piece| !old.contains(&piece.hash()))
        .map(|piece| u64::from(piece.len()))
        .sum();
    let listed = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes), &after)
        .expect("a list of one cut")
        .encode()
        .len();
    let fetched_with_list = fetched + listed as u64;

    assert!(
        absent <= 30,
        "ten insertions of 1 KiB re-cut {absent} of {} pieces of a 32 MiB value",
        after.len()
    );
    assert!(
        survived as f64 / before.len() as f64 >= 0.90,
        "only {survived} of {} pieces survived ten insertions",
        before.len()
    );
    println!(
        "32 MiB + 10 x 1 KiB: {} pieces before, {} after, {absent} new, {survived} survived; \
         a peer fetches {fetched_with_list} bytes: {fetched} of pieces and a {listed} byte list",
        before.len(),
        after.len()
    );
    assert_eq!(joined(&after), bytes);
}
