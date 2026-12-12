//! What a hostile record costs to decode: no more than a fixed multiple of its
//! own bytes, and what it does keep counts in the reader's hold.
//!
//! Its own binary: the allocator counts in this process, so no other test's
//! allocations reach the measurement.

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};

use car::{ArchiveReader, Error, Event, ReaderOptions, Record, RecordKind};
use ipld_core::ipld::Ipld;
use support::{build, header_record, read_all, Tail};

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

/// One measurement at a time: the counters are the process's, so a test that
/// measures while another allocates would read the other's bytes.
static GATE: Mutex<()> = Mutex::new(());

/// Holds the measurement gate for a test's body.
fn gated() -> MutexGuard<'static, ()> {
    GATE.lock().unwrap_or_else(|held| held.into_inner())
}

/// The work a [`grew`] measurement runs.
trait Measured: FnOnce() {}

impl<F> Measured for F where F: FnOnce() {}

/// The bytes `body` grew by, over what was already live when it started.
///
/// Taken one test at a time, with the peak restarted from what is live now: the
/// counters are the process's, so another test's allocations — or this test's own
/// fixture, built before the call — must not read as the growth.
fn grew<B>(body: B) -> usize
where
    B: Measured,
{
    let _gate = gated();
    let base = LIVE.load(Relaxed);
    PEAK.store(base, Relaxed);
    body();
    PEAK.load(Relaxed).saturating_sub(base)
}

/// A record's bytes from a map, in the canonical key order DAG-CBOR asks for.
fn ipld_record(pairs: Vec<(&str, Ipld)>) -> Vec<u8> {
    let map: BTreeMap<String, Ipld> = pairs
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("a record's bytes")
}

/// Appends a text string's head and bytes.
fn text(bytes: &mut Vec<u8>, value: &str) {
    assert!(value.len() < 24, "a head of one byte only");
    bytes.push(0x60 | value.len() as u8);
    bytes.extend_from_slice(value.as_bytes());
}

/// A collection version whose one index carries `nulls` nulls as its config.
fn version_with_nulls(nulls: usize) -> Vec<u8> {
    let collection = car::record_cid(b"collection").expect("cid").to_bytes();
    let version = car::record_cid(b"version").expect("cid").to_bytes();
    let mut index = BTreeMap::new();
    index.insert("name".to_string(), Ipld::String("book_title".to_string()));
    index.insert("unique".to_string(), Ipld::Bool(false));
    index.insert("fields".to_string(), Ipld::List(Vec::new()));
    index.insert("kind".to_string(), Ipld::String("ordered".to_string()));
    index.insert(
        "config".to_string(),
        Ipld::List(std::iter::repeat_n(Ipld::Null, nulls).collect()),
    );
    ipld_record(vec![
        ("$dbk", Ipld::String("state".to_string())),
        ("kind", Ipld::String("version".to_string())),
        ("collectionId", Ipld::Bytes(collection)),
        ("versionId", Ipld::Bytes(version)),
        ("active", Ipld::Bool(true)),
        ("indexes", Ipld::List(vec![Ipld::Map(index)])),
        ("encryptedIndexes", Ipld::List(Vec::new())),
    ])
}

#[test]
fn a_state_records_hundreds_of_thousands_of_nulls_are_refused_before_they_are_built() {
    // `IndexDef.config` is an opaque `Ipld`, so nothing about the record's shape
    // bounds it: a shallow array of 400,000 `null`s is under a megabyte of CBOR
    // and its decoded values are tens of megabytes. The record's own bytes do not
    // pay for that, so it is refused before any value is built.
    const NULLS: usize = 400_000;
    let bytes = version_with_nulls(NULLS);
    let mut refused = None;
    let grew = grew(|| {
        refused = Some(Record::decode(&bytes, RecordKind::State));
    });
    let error = refused
        .expect("checked")
        .expect_err("the record is refused");
    assert!(
        matches!(error, Error::RecordTooLarge { .. }),
        "the record's size is the refusal: {error:?}"
    );
    // Built first, the values take their own tens of megabytes; counted first,
    // nothing is built, so the growth is a few words.
    assert!(
        grew < 1 << 20,
        "the refused decode grew by {grew} bytes before it was refused"
    );
}

#[test]
fn a_header_of_two_million_names_is_refused_before_they_are_built() {
    // A major-1 header whose `collections` is two million empty strings: about
    // two megabytes of CBOR, and a `String` apiece once decoded. The bytes are
    // what a writer could not tell apart from a small header's, so the refusal
    // comes from the count.
    const NAMES: usize = 2 << 20;
    let mut bytes = Vec::with_capacity(NAMES + 128);
    // Eight pairs, in the key order DAG-CBOR asks for: by length, then bytewise.
    bytes.push(0xa8);
    for (key, value) in [("$dbk", "header"), ("kind", "full"), ("node", "peer")] {
        text(&mut bytes, key);
        text(&mut bytes, value);
    }
    for (key, value) in [("major", 1u8), ("minor", 0u8), ("created", 0u8)] {
        text(&mut bytes, key);
        bytes.push(value);
    }
    text(&mut bytes, "parents");
    bytes.push(0x80);
    text(&mut bytes, "collections");
    bytes.push(0x9a);
    bytes.extend_from_slice(&(NAMES as u32).to_be_bytes());
    bytes.extend(std::iter::repeat_n(0x60u8, NAMES));

    let mut refused = None;
    let grew = grew(|| {
        refused = Some(car::HeaderRecord::decode(&bytes));
    });
    let error = refused
        .expect("checked")
        .expect_err("the header is refused");
    assert!(
        matches!(error, Error::RecordTooLarge { .. }),
        "the header's size is the refusal: {error:?}"
    );
    assert!(
        grew < 1 << 20,
        "the refused decode grew by {grew} bytes before it was refused"
    );
}

#[test]
fn deeply_nested_indefinite_arrays_are_refused_with_a_fixed_stack() {
    // A block of nothing but indefinite arrays, one per level: DAG-CBOR has none
    // of them, so no record reads, and the scan that looks for a `$dbk` must not
    // keep a level's worth of stack per level. Two million levels are two
    // megabytes of section and, one `u64` a level, sixteen of stack.
    const LEVELS: usize = 2 << 20;
    let mut map = vec![0xa1, 0x61, b'a'];
    map.extend(std::iter::repeat_n(0x9fu8, LEVELS));
    map.extend(std::iter::repeat_n(0xffu8, LEVELS));

    // The scan alone is measured: the reader's own buffers are its frame's and
    // its section's, not this walk's.
    let mut refused = None;
    let grew = grew(|| {
        refused = Some(car::record_kind(&map));
    });
    match refused.expect("checked") {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected the nesting to be refused, got {other:?}"),
    }
    assert!(
        grew < 1 << 20,
        "the scan grew by {grew} bytes on two million nesting levels"
    );

    // And the reader refuses the block rather than keeping it as a payload.
    let cid = car::record_cid(&map).expect("cid");
    let file = build(
        &header_record(),
        &[(cid, map)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected the nesting to be refused, got {other:?}"),
    }
}

#[test]
fn the_hold_counts_what_a_state_record_decoded() {
    let _gate = gated();
    // A state record small enough to read whose config's values are the most the
    // reader holds for it. The event is queued before it is taken, and the hold
    // has to say what it cost: a record counted as nothing would leave the
    // reader's own metric blind to the largest thing it can hold.
    const NULLS: usize = 10_000;
    let bytes = version_with_nulls(NULLS);
    let cid = car::record_cid(&bytes).expect("cid");
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );

    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    let Event::Header(_) = reader.next_event().expect("event").expect("an event") else {
        panic!("the header comes first")
    };
    let held = reader.buffered_len();
    let Event::Record(Record::State(_)) = reader.next_event().expect("event").expect("an event")
    else {
        panic!("the record comes next")
    };
    let decoded = NULLS * std::mem::size_of::<Ipld>();
    assert!(
        held >= decoded,
        "the hold before the record was taken was {held} bytes, under the {decoded} its decoded config holds"
    );
}

#[test]
fn a_foreign_block_naming_a_version_is_not_a_backup() {
    let _gate = gated();
    // A CAR from another tool whose one block is `{"major": 2}`: a valid CID, so
    // it reaches the reader's first-section check. A version is a field only a
    // block that names itself a header has, so this is another file's block, not
    // a backup of a version this codec does not read.
    let bytes = ipld_record(vec![("major", Ipld::Integer(2))]);
    let cid = car::record_cid(&bytes).expect("cid");
    let car_header = car::CarHeader::new(cid).encode().expect("car header");
    let stream = [
        support::section(&car_header),
        support::section(&support::cided(&cid, &bytes)),
    ]
    .concat();
    let file = support::framed(&[stream], 1 << 20);
    match read_all(&file) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

#[test]
fn the_header_the_reader_keeps_is_the_events_own_value() {
    let _gate = gated();
    // The header's collections and parents are the reader's largest decoded
    // value, so a second copy is a second allocation the file's bytes do not pay
    // for. The event and `header()` name one value.
    let file = support::archive(&[b"one".to_vec()], 1 << 20);
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    let Event::Header(event) = reader.next_event().expect("event").expect("an event") else {
        panic!("the header comes first")
    };
    let kept = reader.header().expect("the reader keeps the header");
    assert!(
        std::ptr::eq(&*event, kept),
        "the event and the reader hold two copies"
    );
}

#[test]
fn a_car_header_of_many_roots_is_refused_without_collecting_them() {
    // A foreign CAR header whose `roots` repeats one valid tag-42 link four
    // hundred thousand times: about sixteen megabytes, under a section, and a
    // `Cid` apiece once collected. Only one root is ever kept, so the count is
    // what refuses it, one root at a time.
    const ROOTS: usize = 400_000;
    let link = {
        let mut link = vec![0xd8, 0x2a, 0x58];
        let cid = car::record_cid(b"root").expect("cid").to_bytes();
        link.push(cid.len() as u8 + 1);
        link.push(0x00);
        link.extend_from_slice(&cid);
        link
    };
    // `{"roots": [...], "version": 1}`, keys in DAG-CBOR's canonical order.
    let mut bytes = vec![0xa2];
    text(&mut bytes, "roots");
    bytes.push(0x9a);
    bytes.extend_from_slice(&(ROOTS as u32).to_be_bytes());
    for _ in 0..ROOTS {
        bytes.extend_from_slice(&link);
    }
    text(&mut bytes, "version");
    bytes.push(0x01);

    let mut refused = None;
    let grew = grew(|| {
        refused = Some(car::CarHeader::decode(&bytes));
    });
    match refused.expect("checked") {
        Err(Error::CarRoots) => {}
        other => panic!("expected the roots to be refused, got {other:?}"),
    }
    // Collected first, four hundred thousand `Cid`s are tens of megabytes.
    assert!(
        grew < 1 << 20,
        "the refused CAR header grew by {grew} bytes before it was refused"
    );
}

#[test]
fn the_header_the_reader_keeps_stays_in_its_hold_once_its_event_is_taken() {
    let _gate = gated();
    // Ten thousand collections: a header whose names are most of what the reader
    // holds once its frame is read. The reader keeps that value for `header()`
    // after its event is taken and dropped, so the hold must still say so.
    let names = (0..10_000)
        .map(|index| format!("collection_{index:05}"))
        .collect();
    let header = car::HeaderRecord::new(
        car::BackupKind::Full,
        0,
        names,
        "peer".to_string(),
        Vec::new(),
    );
    let mut writer = car::ArchiveWriter::new(car::WriterOptions::default()).expect("writer");
    let mut file = writer.header(&header).expect("header");
    file.extend(writer.finish().expect("finish").chunks);
    let file = file.concat();

    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    let event = reader.next_event().expect("event").expect("an event");
    let Event::Header(taken) = event else {
        panic!("the header comes first")
    };
    let names: usize = taken.collections.iter().map(String::capacity).sum();
    let kept = names + taken.collections.capacity() * std::mem::size_of::<String>();
    drop(taken);
    let after = reader.buffered_len();
    let kept_by_reader = reader.header().expect("the reader keeps the header");
    assert_eq!(kept_by_reader.collections.len(), 10_000);
    assert!(
        after >= kept,
        "the reader holds the header's {kept} bytes but its hold says {after}"
    );
}

#[test]
fn the_largest_records_the_budget_admits_decode_within_it() {
    // The most heads a document entry may hold and the most 20-byte names a
    // header may: one more of either is refused, and what decoding the largest
    // holds is within the 32 MiB the budget charges it, so the charge bounds what
    // a record the writer wrote costs its reader.
    const BUDGET: usize = car::MAX_SECTION;
    const HEADS: usize = 254_192;
    const NAMES: usize = 289_247;
    let head = car::record_cid(b"head").expect("cid");
    let genesis = car::record_cid(b"genesis").expect("cid");
    let collection = car::record_cid(b"collection").expect("cid");
    let doc = |heads| {
        car::DocRecord::new(genesis, collection, vec![head; heads])
            .encode()
            .expect("encodes")
    };
    let header = |names: usize| {
        car::HeaderRecord::new(
            car::BackupKind::Full,
            0,
            (0..names)
                .map(|index| format!("collection_{index:09}"))
                .collect(),
            "peer".to_string(),
            Vec::new(),
        )
        .encode()
        .expect("encodes")
    };

    assert!(matches!(
        car::DocRecord::decode(&doc(HEADS + 1)),
        Err(Error::RecordTooLarge { .. })
    ));
    assert!(matches!(
        car::HeaderRecord::decode(&header(NAMES + 1)),
        Err(Error::RecordTooLarge { .. })
    ));

    let bytes = doc(HEADS);
    let mut decoded = None;
    let grew_doc = grew(|| {
        decoded = Some(car::DocRecord::decode(&bytes).map(|doc| doc.heads.len()));
    });
    assert_eq!(decoded.expect("decoded").expect("admitted"), HEADS);
    assert!(
        grew_doc <= BUDGET,
        "the largest doc record grew by {grew_doc} bytes"
    );

    let bytes = header(NAMES);
    let mut decoded = None;
    let grew_header = grew(|| {
        decoded = Some(car::HeaderRecord::decode(&bytes).map(|header| header.collections.len()));
    });
    assert_eq!(decoded.expect("decoded").expect("admitted"), NAMES);
    assert!(
        grew_header <= BUDGET,
        "the largest header grew by {grew_header} bytes"
    );
}
