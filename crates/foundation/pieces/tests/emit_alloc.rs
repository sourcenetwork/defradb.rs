//! Each piece is handed exactly its own bytes, not a buffer with the cutter's
//! maximum capacity split off it, and one write of a whole value holds about one
//! chunk's pieces rather than the whole value.
//!
//! Its own binary: the allocator counts in this process, so no other test's
//! allocations can reach the count.

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{
    AtomicBool, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

use pieces::{Piece, PieceCutter, PieceSink, PieceSizes, PieceWriter, Result};

/// Tracks the bytes live at once, and the most ever live at once.
struct Counting;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn note(size: usize) {
    let live = LIVE.fetch_add(size, Relaxed) + size;
    PEAK.fetch_max(live, Relaxed);
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        if new > layout.size() {
            note(new - layout.size());
        } else {
            LIVE.fetch_sub(layout.size() - new, Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Whether a test holds the process: the counters are the process's, so a test
/// holds it while it measures, and no other test allocates meanwhile.
static GATE: AtomicBool = AtomicBool::new(false);

/// The process, held by one test until this is dropped, a panic included.
struct Gate;

impl Drop for Gate {
    fn drop(&mut self) {
        GATE.store(false, Release);
    }
}

/// Holds the process for a test's whole measurement, waiting for any other test
/// to finish first.
fn gated() -> Gate {
    while GATE
        .compare_exchange_weak(false, true, Acquire, Relaxed)
        .is_err()
    {
        std::thread::yield_now();
    }
    Gate
}

/// The work whose allocations a test measures.
trait Measured: FnOnce() {}

impl<F> Measured for F where F: FnOnce() {}

/// The bytes `body` grew by, over what was already live when it started: the
/// peak restarts from what is live now, so the test's own fixture, built before
/// the call, is not read as the growth.
fn grew<F>(_gate: &Gate, body: F) -> usize
where
    F: Measured,
{
    let base = LIVE.load(Relaxed);
    PEAK.store(base, Relaxed);
    body();
    PEAK.load(Relaxed).saturating_sub(base)
}

/// A sink that takes every piece and keeps none, so the count sees only what
/// the writer and the cutter hold.
struct Nothing;

impl PieceSink for Nothing {
    fn put(&mut self, _piece: &Piece) -> Result<()> {
        Ok(())
    }
}

#[test]
fn a_piece_is_given_its_own_bytes_not_a_maximum_sized_buffer() {
    // 16 MiB at the sizes a node ships with is a hundred-odd pieces of around
    // 128 KiB, and every one of them is kept, so what the pieces hold is what
    // the count sees. A piece given a buffer with the cutter's 512 KiB
    // capacity costs four times itself, and the cut then costs four times the
    // value: the reason `emit` copies the piece out and shifts the rest down
    // instead.
    const LEN: usize = 16 << 20;
    let gate = gated();
    let value = common::noise(LEN);

    let mut cut: Vec<Piece> = Vec::new();
    let growth = grew(&gate, || {
        cut = PieceCutter::cut(&value, PieceSizes::DEFAULT);
    });

    assert!(cut.len() > 32, "{} pieces of a 16 MiB value", cut.len());
    assert_eq!(
        cut.iter().map(|piece| piece.len() as usize).sum::<usize>(),
        LEN,
        "the pieces are the whole value"
    );
    // The pieces are the value again, so the count may not be much past it:
    // room for them, the cutter's one maximum-sized buffer, and the doubling a
    // growing vector of pieces pays. Four times the value is what a piece
    // carrying a maximum-sized buffer costs, and fails here.
    assert!(
        growth <= LEN + LEN / 2,
        "cutting {LEN} bytes held {} bytes at its peak, past the {} the pieces themselves are",
        growth,
        LEN + LEN / 2
    );
}

#[test]
#[mantra_macros::req_test("defra.piece.stream")]
fn one_write_does_not_hold_the_whole_value() {
    // Cutting runs as the bytes arrive: one write of a whole value is taken a
    // chunk at a time, each closed piece reaching the sink before the next
    // chunk is cut, so the writer holds about one chunk's pieces and not the
    // value. A write that hands its whole slice to the cutter at once closes
    // every piece of it before any reaches the sink, and the count then sees
    // the value.
    const LEN: usize = 16 << 20;
    let gate = gated();
    let value = common::noise(LEN);
    let mut writer =
        PieceWriter::with_sizes(PieceSizes::DEFAULT, Nothing).expect("sizes this build cuts at");

    let growth = grew(&gate, || {
        writer.write(&value).expect("a sink that never fails");
    });

    assert!(
        writer.pieces() > 32,
        "{} pieces closed by a 16 MiB write",
        writer.pieces()
    );
    let bound = 4 * PieceSizes::DEFAULT.max() as usize;
    assert!(
        growth < bound,
        "a single write of {LEN} bytes held {growth} bytes at its peak, past the {bound} four \
         maximum-sized pieces take; the sink keeps nothing, so the writer should hold about one \
         chunk's pieces"
    );
}
