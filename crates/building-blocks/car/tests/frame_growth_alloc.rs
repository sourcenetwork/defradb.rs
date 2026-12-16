//! How the decoder grows one frame's buffer: a few copies, not one per chunk.
//!
//! Its own binary: the allocator counts in this process, so no other test's
//! allocations can reach the count.

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Counts the frame-sized allocation events: every allocation, and every
/// reallocation whose old or new size reaches a mebibyte, plus the bytes such a
/// reallocation moves out of its old buffer.
///
/// A buffer that grows by allocating a new `Vec`, copying the old bytes and
/// dropping the old one moves the frame's bytes without ever calling `realloc`,
/// so counting only `realloc` would report a growth-by-copying decoder as free.
/// A reallocation can also grow in place, so the count is allocation events, not
/// observed copies.
struct Counting;

static COPIES: AtomicUsize = AtomicUsize::new(0);
static MOVED: AtomicUsize = AtomicUsize::new(0);

/// The bytes a buffer of `size` holds once reallocated to `new`.
const FRAME_SIZED: usize = 1 << 20;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.size() >= FRAME_SIZED {
            COPIES.fetch_add(1, Relaxed);
        }
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new: usize) -> *mut u8 {
        if layout.size() >= FRAME_SIZED || new >= FRAME_SIZED {
            // A growth past the threshold counts even from below it, which is
            // how a frame's buffer reaches its size: the old layout is small and
            // the new one is not.
            COPIES.fetch_add(1, Relaxed);
            // The bytes realloc actually moves: what the buffer holds, not the
            // room it keeps.
            MOVED.fetch_add(layout.size(), Relaxed);
        }
        unsafe { System.realloc(ptr, layout, new) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Incompressible bytes, so a frame on the wire is close to its size in memory.
fn noise(len: usize) -> Vec<u8> {
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    (0..len)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        })
        .collect()
}

#[test]
fn one_large_frame_is_copied_a_bounded_number_of_times() {
    // A four-mebibyte frame: sixty-four steps of the decoder's chunk. Growing
    // the buffer by a fixed step would copy it once per step; doubling costs a
    // handful of copies whatever the frame's size.
    let block = noise(4 << 20);
    let file = support::archive(std::slice::from_ref(&block), 8 << 20);
    // The file really does hold a frame over the threshold, so a count of zero
    // would mean the test measured nothing.
    let table = car::SeekTable::decode(&support::tail_table(&file)).expect("table");
    let largest = table
        .entries()
        .iter()
        .map(|entry| entry.uncompressed as usize)
        .max()
        .expect("a frame");
    assert!(
        largest >= FRAME_SIZED,
        "the largest frame is {largest} bytes, under the {FRAME_SIZED} measured"
    );
    // A buffer grown from below the threshold past it counts: the decoder's
    // buffer reaches its size that way, from a small allocation to a frame-sized
    // one, and a hook that weighed only the old layout would report nothing.
    let small = COPIES.load(Relaxed);
    let mut grown: Vec<u8> = Vec::with_capacity(64);
    grown.reserve(4 << 20);
    assert_eq!(
        grown.capacity(),
        4 << 20,
        "the buffer reached a frame's size"
    );
    assert!(
        COPIES.load(Relaxed) > small,
        "a growth from below the threshold past it is an allocation event"
    );
    drop(grown);

    let before = COPIES.load(Relaxed);
    let mut reader = car::FrameReader::new(car::MAX_FRAME).expect("frame reader");
    let mut rest = file.as_slice();
    let mut decoded = 0;
    while !rest.is_empty() {
        let room = reader.input_room().min(rest.len()).min(4 << 10);
        reader.feed(&rest[..room]).expect("feed");
        rest = &rest[room..];
        while let Some((frame, _)) = reader.next_frame().expect("frame") {
            assert!(!frame.is_empty());
            decoded = decoded.max(frame.len());
        }
    }
    assert_eq!(decoded, largest, "the largest frame really was decoded");
    let events = COPIES.load(Relaxed) - before;
    // A count of zero would mean the fixture measured nothing, so a lower bound
    // guards the upper one: one frame at least reaches its size.
    assert!(
        events > 0,
        "a {largest} byte frame was decoded without one allocation event"
    );
    assert!(
        events <= 12,
        "one 4 MiB frame took {events} allocation events"
    );
}
