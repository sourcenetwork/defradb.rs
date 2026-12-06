//! An idle subscriber holds what it queued, not a queue of its bound.
//!
//! A subscriber's buffer is bounded by `ChannelBusConfig::event_buffer_size`,
//! but a preallocated queue of that bound costs every idle subscriber its full
//! size. This counts the bytes one subscribe allocates on this thread.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use events::{Bus, ChannelBus, EventName};

struct Counting;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: forwards every call to the system allocator with the same layout;
// the thread-locals it touches are const-initialized and own no destructor,
// so counting never allocates.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if COUNTING.with(Cell::get) {
            BYTES.with(|bytes| bytes.set(bytes.get() + layout.size()));
        }
        // SAFETY: the caller's contract, passed through.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed through.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The work [`allocated_by`] measures.
trait Measured<T>: FnOnce() -> T {}

impl<CallbackImplementation, T> Measured<T> for CallbackImplementation where
    CallbackImplementation: FnOnce() -> T
{
}

fn allocated_by<T>(f: impl Measured<T>) -> (T, usize) {
    BYTES.with(|bytes| bytes.set(0));
    COUNTING.with(|on| on.set(true));
    let value = f();
    COUNTING.with(|on| on.set(false));
    (value, BYTES.with(Cell::get))
}

/// One idle subscriber used to allocate its whole bound: 4,096 queue slots of
/// `Message`, about a mebibyte at the default. Only a queued message may cost
/// memory.
#[test]
fn an_idle_subscriber_allocates_no_queue() {
    let bus = ChannelBus::new();
    let (subscription, bytes) = allocated_by(|| bus.subscribe(&[EventName::Update]));
    drop(subscription);
    drop(bus);
    assert!(
        bytes < 64 * 1024,
        "one idle subscriber allocated {bytes} bytes"
    );
}

/// Sixteen idle subscribers used to preallocate sixteen buffers, about
/// 17 MiB at the default. What they allocate is the bus's own bookkeeping.
#[test]
fn each_idle_subscriber_allocates_no_buffer() {
    const SUBSCRIBERS: usize = 16;
    let bus = ChannelBus::new();
    let (subscriptions, bytes) = allocated_by(|| {
        (0..SUBSCRIBERS)
            .map(|_| bus.subscribe(&[EventName::Update]))
            .collect::<Vec<_>>()
    });
    assert_eq!(subscriptions.len(), SUBSCRIBERS);
    drop(subscriptions);
    drop(bus);
    assert!(
        bytes < SUBSCRIBERS * 64 * 1024,
        "{SUBSCRIBERS} idle subscribers allocated {bytes} bytes"
    );
}
