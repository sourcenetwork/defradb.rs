//! Counts the bytes a call allocates on its own thread, for the unit tests
//! that bound what a read costs. Every other allocation passes straight to the
//! system allocator, which tests use anyway.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
}

fn count(size: usize) {
    // `try_with`: a thread tearing down its locals may still allocate.
    if COUNTING.try_with(Cell::get).unwrap_or(false) {
        let _ = BYTES.try_with(|bytes| bytes.set(bytes.get() + size));
    }
}

// SAFETY: forwards every call to the system allocator with the same layout;
// the thread-locals it touches are const-initialized and own no destructor,
// so counting never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller's contract, passed through.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller's contract, passed through.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        // SAFETY: the caller's contract, passed through.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed through.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

pub(crate) trait MeasuredCall<T>: FnOnce() -> T {}

impl<T, F> MeasuredCall<T> for F where F: FnOnce() -> T {}

/// Runs `call`, returning its output and the bytes it allocated on this thread.
pub(crate) fn allocated_by<T>(call: impl MeasuredCall<T>) -> (T, usize) {
    BYTES.with(|bytes| bytes.set(0));
    COUNTING.with(|counting| counting.set(true));
    let output = call();
    COUNTING.with(|counting| counting.set(false));
    (output, BYTES.with(Cell::get))
}
