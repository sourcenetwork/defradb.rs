//! The streaming writer: a value cut as its bytes arrive is cut exactly as the
//! whole value is, a sink's error stops it, and an empty value is the empty
//! list's root.

mod common;

use std::cell::Cell;
use std::collections::VecDeque;
use std::rc::Rc;

use common::{noise, prose, sizes, Stream};
use pieces::{
    CutSpec, Error, Piece, PieceCutter, PieceList, PieceSink, PieceSizes, PieceWriter, Result,
    ValueId,
};

#[test]
fn the_streamed_root_is_the_root_of_the_whole_cut() {
    for bytes in [noise(300_000), prose(300_000)] {
        let whole = PieceCutter::cut(&bytes, sizes());
        let expected = PieceList::from_pieces(CutSpec::fastcdc_v1(sizes()), &whole)
            .expect("a list of one cut");

        for step in [1, 2, 3, 7, 64, 997, 60_000, bytes.len()] {
            let mut writer =
                PieceWriter::with_sizes(sizes(), Vec::new()).expect("sizes this build cuts at");
            for slice in bytes.chunks(step) {
                writer.write(slice).expect("a sink that never fails");
            }
            let (id, root, list) = writer.finish().expect("a sink that never fails");
            assert_eq!(root, expected.root(), "sliced by {step} bytes");
            assert_eq!(list, expected, "sliced by {step} bytes");
            assert_eq!(id, ValueId::of(&bytes), "sliced by {step} bytes");
        }
    }
}

#[test]
fn the_streamed_root_does_not_depend_on_random_slices() {
    let bytes = noise(200_000);
    let expected = PieceList::from_pieces(
        CutSpec::fastcdc_v1(sizes()),
        &PieceCutter::cut(&bytes, sizes()),
    )
    .expect("a list of one cut");

    let mut stream = Stream::new(7);
    let mut writer =
        PieceWriter::with_sizes(sizes(), Vec::new()).expect("sizes this build cuts at");
    let mut at = 0;
    while at < bytes.len() {
        let step = 1 + (stream.next_u64() % 4_096) as usize;
        let end = (at + step).min(bytes.len());
        writer
            .write(&bytes[at..end])
            .expect("a sink that never fails");
        at = end;
    }
    let (id, root, list) = writer.finish().expect("a sink that never fails");
    assert_eq!(root, expected.root());
    assert_eq!(list, expected);
    assert_eq!(id, ValueId::of(&bytes));
}

#[test]
fn an_empty_value_is_the_root_of_the_empty_list() {
    let writer = PieceWriter::with_sizes(sizes(), Vec::new()).expect("sizes this build cuts at");
    let (id, root, list) = writer.finish().expect("a sink that never fails");
    let empty = PieceList::with_spec(CutSpec::fastcdc_v1(sizes()));
    assert_eq!(list, empty);
    assert!(list.is_empty());
    assert_eq!(id, ValueId::of(&[]));
    assert!(id.is_empty());
    assert_eq!(id.size(), 0);
    assert_eq!(root, empty.root());

    let mut writer =
        PieceWriter::with_sizes(sizes(), Vec::new()).expect("sizes this build cuts at");
    writer.write(&[]).expect("a sink that never fails");
    let (pushed, pushed_root, list) = writer.finish().expect("a sink that never fails");
    assert_eq!(pushed, id);
    assert_eq!(pushed_root, root);
    assert_eq!(list, empty);
}

#[test]
fn the_pieces_reach_the_sink_as_the_cut_closes_them() {
    let sizes = sizes();
    let bytes = noise(200_000);
    let mut writer = PieceWriter::with_sizes(sizes, Vec::new()).expect("sizes this build cuts at");

    // Below the minimum a piece cannot close, so the sink has nothing yet and
    // the writer holds every byte it was given.
    let head = sizes.min() as usize - 1;
    writer
        .write(&bytes[..head])
        .expect("a sink that never fails");
    assert_eq!(writer.pieces(), 0);
    assert_eq!(writer.size(), 0);

    writer
        .write(&bytes[head..])
        .expect("a sink that never fails");
    let closed = writer.pieces();
    assert!(closed > 0, "a long value closes pieces as it streams");
    // What went out so far, less the piece the cutter still holds open.
    assert!(writer.size() < bytes.len() as u64);

    let (id, root, list) = writer.finish().expect("a sink that never fails");
    assert_eq!(root, list.root());
    assert_eq!(id, ValueId::of(&bytes));
    // The last piece is the one still open, handed over at the end.
    assert_eq!(list.len(), closed + 1);
    assert_eq!(list.total_len(), bytes.len() as u64);
}

#[test]
fn a_sink_error_stops_the_writer_and_is_returned() {
    struct Refusing {
        pieces: Vec<Piece>,
    }

    impl PieceSink for Refusing {
        fn put(&mut self, piece: &Piece) -> Result<()> {
            if self.pieces.len() == 2 {
                return Err(Error::NotCanonical);
            }
            self.pieces.push(piece.clone());
            Ok(())
        }
    }

    let bytes = noise(200_000);
    let mut writer = PieceWriter::with_sizes(sizes(), Refusing { pieces: Vec::new() })
        .expect("sizes this build cuts at");
    for slice in bytes.chunks(1_000) {
        if let Err(error) = writer.write(slice) {
            assert_eq!(error, Error::NotCanonical);
            assert_eq!(writer.failure(), Some(&Error::NotCanonical));
            assert_eq!(writer.pieces(), 2, "the refused piece is not in the list");
            // The writer is stopped: no later call cuts more bytes for a sink
            // that already refused one.
            assert_eq!(writer.write(&bytes[..1_000]), Err(Error::NotCanonical));
            assert_eq!(writer.finish(), Err(Error::NotCanonical));
            return;
        }
    }
    panic!("the sink never refused a piece");
}

#[test]
#[mantra_macros::req_test("defra.piece.stream")]
fn a_sink_error_inside_one_write_stops_the_chunks_after_it() {
    struct Refusing {
        taken: usize,
        calls: Rc<Cell<usize>>,
    }

    impl PieceSink for Refusing {
        fn put(&mut self, _piece: &Piece) -> Result<()> {
            self.calls.set(self.calls.get() + 1);
            if self.taken == 2 {
                return Err(Error::NotCanonical);
            }
            self.taken += 1;
            Ok(())
        }
    }

    // One write, several chunks wide: the writer hands the cutter one maximum
    // piece at a time, so a sink that refuses a piece inside that write stops
    // the chunks after it too, not only the next `write` call.
    let sizes = sizes();
    let bytes = noise(sizes.max() as usize * 8);
    let calls = Rc::new(Cell::new(0));
    let mut writer = PieceWriter::with_sizes(
        sizes,
        Refusing {
            taken: 0,
            calls: Rc::clone(&calls),
        },
    )
    .expect("sizes this build cuts at");

    assert_eq!(writer.write(&bytes), Err(Error::NotCanonical));
    assert_eq!(writer.failure(), Some(&Error::NotCanonical));
    assert_eq!(writer.pieces(), 2, "the refused piece is not in the list");
    assert_eq!(
        calls.get(),
        3,
        "the sink saw the two pieces it took and the one it refused, and nothing after"
    );
    // Stopped for good: a further write and the finish are refused alike, and
    // neither reaches the sink again.
    assert_eq!(writer.write(&bytes), Err(Error::NotCanonical));
    assert_eq!(writer.finish(), Err(Error::NotCanonical));
    assert_eq!(calls.get(), 3);
}

#[test]
fn the_default_sizes_stream_to_the_default_cut() {
    let bytes = noise(150_000);
    let mut writer =
        PieceWriter::with_sizes(PieceSizes::DEFAULT, Vec::new()).expect("sizes this build cuts at");
    writer.write(&bytes).expect("a sink that never fails");
    let (id, root, list) = writer.finish().expect("a sink that never fails");

    let whole = PieceCutter::cut(&bytes, PieceSizes::DEFAULT);
    let expected = PieceList::from_pieces(CutSpec::fastcdc_v1(PieceSizes::DEFAULT), &whole)
        .expect("a list of one cut");
    assert_eq!(root, expected.root());
    assert_eq!(list, expected);
    assert_eq!(id, ValueId::of(&bytes));
}

#[test]
fn the_writer_records_the_spec_it_cut_with() {
    // A field's own sizes, not a node's: the list must say so, or a re-cut differs.
    let sizes = PieceSizes::new(4 * 1024, 6 * 1024, 16 * 1024).expect("the floor, in order");
    let spec = CutSpec::fastcdc_v1(sizes);
    let bytes = noise(120_000);

    let mut writer = PieceWriter::new(spec.clone(), Vec::new()).expect("sizes this build cuts at");
    assert_eq!(writer.spec(), &spec);
    writer.write(&bytes).expect("a sink that never fails");
    let (_, root, list) = writer.finish().expect("a sink that never fails");

    assert_eq!(list.spec().sizes, sizes);
    assert_eq!(list.spec(), &spec);
    let pieces = PieceCutter::cut(&bytes, sizes);
    assert_eq!(
        root,
        PieceList::from_pieces(spec.clone(), &pieces)
            .expect("a list of one cut")
            .root()
    );
    // The same pieces cut the default way are another root.
    assert_ne!(
        root,
        PieceList::from_pieces(CutSpec::fastcdc_v1(PieceSizes::DEFAULT), &pieces)
            .expect("a list of one cut")
            .root()
    );
}

#[test]
fn pieces_taken_from_the_sink_as_they_close_are_the_whole_value() {
    let bytes = noise(1024 * 1024);
    let sizes = sizes();
    let mut writer =
        PieceWriter::with_sizes(sizes, VecDeque::new()).expect("sizes this build cuts at");
    let mut taken: Vec<Piece> = Vec::new();
    for slice in bytes.chunks(10_000) {
        writer.write(slice).expect("a sink that never fails");
        taken.extend(writer.sink_mut().drain(..));
    }
    let (id, root, list, mut left) = writer.finish_with_sink().expect("a sink that never fails");
    taken.extend(left.drain(..));
    let joined: Vec<u8> = taken
        .iter()
        .flat_map(|piece| piece.bytes())
        .copied()
        .collect();
    assert_eq!(joined, bytes);

    let mut whole = PieceWriter::with_sizes(sizes, Vec::new()).expect("sizes this build cuts at");
    whole.write(&bytes).expect("a sink that never fails");
    let (whole_id, whole_root, whole_list) = whole.finish().expect("a sink that never fails");
    assert_eq!(id, whole_id);
    assert_eq!(root, whole_root);
    assert_eq!(list, whole_list);
}
