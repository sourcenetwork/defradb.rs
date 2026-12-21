//! A document entry's `heads` list is read one CID at a time, not collected first.
//!
//! Its own binary: the allocator counts in this process, so no other test's
//! allocations reach the measurement.

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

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

#[test]
fn a_heads_list_of_millions_of_empties_is_refused_without_reserving_them() {
    // `{"$dbk": "doc", "heads": [40 × 100_000], "genesis": …, "collectionId": …}`:
    // a document entry whose heads list declares a hundred thousand entries and
    // holds that many empty byte strings, none of them a CID. The first one is
    // what refuses the record, so nothing past it is collected, and the list is
    // small enough that the record's own length pays for decoding it: what
    // refuses it is the entry, not the size.
    const ENTRIES: usize = 100_000;
    let genesis = car::record_cid(b"genesis").expect("cid").to_bytes();
    let collection = car::record_cid(b"collection").expect("cid").to_bytes();
    let bytes = |cid: &[u8]| {
        let mut out = vec![0x58, cid.len() as u8];
        out.extend_from_slice(cid);
        out
    };

    // Keys in DAG-CBOR's canonical order: by length, then bytewise.
    let mut record = vec![0xa4, 0x64];
    record.extend_from_slice(b"$dbk");
    record.push(0x63);
    record.extend_from_slice(b"doc");
    record.push(0x65);
    record.extend_from_slice(b"heads");
    // An array of `ENTRIES` empty byte strings (0x40 is length 0).
    record.push(0x9a);
    record.extend_from_slice(&(ENTRIES as u32).to_be_bytes());
    record.extend(std::iter::repeat_n(0x40u8, ENTRIES));
    record.push(0x67);
    record.extend_from_slice(b"genesis");
    record.extend(bytes(&genesis));
    record.push(0x6c);
    record.extend_from_slice(b"collectionId");
    record.extend(bytes(&collection));

    // What the decode holds over the fixture it was handed: the fixture's own
    // bytes are already live, and only the growth past them is the decoder's.
    let base = LIVE.load(Relaxed);
    let peak = PEAK.load(Relaxed).max(base);
    PEAK.store(peak, Relaxed);
    let error =
        car::DocRecord::decode(&record).expect_err("a hundred thousand empties are no CIDs");
    let grew = PEAK.load(Relaxed).saturating_sub(base);
    assert!(
        matches!(error, car::Error::Cbor(_)),
        "the first empty entry is not a CID: {error:?}"
    );
    // Collected first and checked after, a hundred thousand entries take
    // megabytes (a `ByteBuf` is three words each). Read and checked one at a
    // time, the decoder keeps a handful, so a one-mebibyte ceiling separates them
    // with room to spare.
    assert!(
        grew < 1 << 20,
        "the decode grew by {grew} bytes before the first entry was refused"
    );
}
