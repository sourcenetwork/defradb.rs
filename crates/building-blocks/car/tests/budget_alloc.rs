//! What hostile input costs the reader: a record's decode within its budget, and
//! everything the reader keeps counted in its hold.
//!
//! Its own binary: the allocator counts in this process, so no other test's
//! allocations reach the measurement.

mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::BTreeMap;
use std::sync::atomic::{
    AtomicBool, AtomicUsize,
    Ordering::{Acquire, Relaxed, Release},
};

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

/// Whether a test holds the process: the counters are the process's, so every
/// test of this binary holds it from its first allocation to its last, fixture
/// included, and no test allocates while another measures.
static GATE: AtomicBool = AtomicBool::new(false);

/// The process, held by one test until this is dropped, a panic included.
struct Gate;

impl Drop for Gate {
    fn drop(&mut self) {
        GATE.store(false, Release);
    }
}

/// Holds the process for a test's whole body, waiting for any other test to
/// finish first.
fn gated() -> Gate {
    while GATE
        .compare_exchange_weak(false, true, Acquire, Relaxed)
        .is_err()
    {
        std::thread::yield_now();
    }
    Gate
}

/// The work a [`grew`] measurement runs.
trait Measured: FnOnce() {}

impl<F> Measured for F where F: FnOnce() {}

/// The bytes `body` grew by, over what was already live when it started.
///
/// It takes the [`Gate`] its test holds, so no measurement runs while another
/// test allocates, and the peak restarts from what is live now, so this test's
/// own fixture, built before the call, is not read as the growth.
fn grew<B>(_gate: &Gate, body: B) -> usize
where
    B: Measured,
{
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
    let gate = gated();
    // `IndexDef.config` is an opaque `Ipld`, so nothing about the record's shape
    // bounds it: a shallow array of 400,000 `null`s is under a megabyte of CBOR
    // and its decoded values are tens of megabytes. The record's own bytes do not
    // pay for that, so it is refused before any value is built.
    const NULLS: usize = 400_000;
    let bytes = version_with_nulls(NULLS);
    let mut refused = None;
    let grew = grew(&gate, || {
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
    let gate = gated();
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
    let grew = grew(&gate, || {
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
    let gate = gated();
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
    let grew = grew(&gate, || {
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
    let gate = gated();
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
    let grew = grew(&gate, || {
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
    let gate = gated();
    // The most heads a document entry may hold and the most 20-byte names a
    // header may: one more of either is refused, and what decoding the largest
    // holds is within the 32 MiB the budget charges it, so the charge bounds what
    // a record the writer wrote costs its reader.
    const BUDGET: usize = car::MAX_SECTION;
    const HEADS: usize = 254_182;
    const NAMES: usize = 289_236;
    let head = car::record_cid(b"head").expect("cid");
    let genesis = car::record_cid(b"genesis").expect("cid");
    let collection = car::record_cid(b"collection").expect("cid");
    let doc = |heads| {
        car::DocRecord::new(genesis, collection, vec![head; heads], None)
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
    let grew_doc = grew(&gate, || {
        decoded = Some(car::DocRecord::decode(&bytes).map(|doc| doc.heads.len()));
    });
    assert_eq!(decoded.expect("decoded").expect("admitted"), HEADS);
    assert!(
        grew_doc <= BUDGET,
        "the largest doc record grew by {grew_doc} bytes"
    );

    let bytes = header(NAMES);
    let mut decoded = None;
    let grew_header = grew(&gate, || {
        decoded = Some(car::HeaderRecord::decode(&bytes).map(|header| header.collections.len()));
    });
    assert_eq!(decoded.expect("decoded").expect("admitted"), NAMES);
    assert!(
        grew_header <= BUDGET,
        "the largest header grew by {grew_header} bytes"
    );
}

#[test]
fn a_frame_of_empty_blocks_holds_no_more_than_the_reader_counts() {
    let gate = gated();
    // A hundred thousand empty blocks in one frame: each section is its CID
    // alone, so no event holds a byte of its own, and what a queued event costs
    // is its slot in the reader's queue. The reader's hold has to count that
    // slot, and the queue must not grow with the frame.
    const BLOCKS: usize = 100_000;
    let cid = car::record_cid(b"").expect("cid");
    let mut writer = car::ArchiveWriter::new(car::WriterOptions {
        frame_target: 16 << 20,
        ..car::WriterOptions::default()
    })
    .expect("writer");
    let mut file = writer.header(&header_record()).expect("header");
    for _ in 0..BLOCKS {
        file.extend(writer.block(&cid, b"").expect("an empty block"));
    }
    let finish = writer.finish().expect("finish");
    assert_eq!(writer.frames(), 1, "the blocks share one frame");
    file.extend(finish.chunks);
    let file = file.concat();

    let frame = support::car_stream(&file).len();

    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    let mut blocks = 0;
    let grew = grew(&gate, || {
        reader.feed(&file).expect("feed");
        let Some(Event::Header(_)) = reader.next_event().expect("event") else {
            panic!("the header comes first")
        };
        if let Some(Event::Block { .. }) = reader.next_event().expect("event") {
            blocks += 1;
        }
    });
    let peak = reader.peak_len();
    assert_eq!(blocks, 1);
    // What the reader allocates beside its counted buffers is a few small
    // values: the header's `Arc`, a frame's bookkeeping. A queue of a hundred
    // thousand uncounted slots is tens of megabytes.
    assert!(
        grew <= peak + (64 << 10),
        "the reader grew by {grew} bytes and its peak hold says {peak}"
    );
    // And the queue does not grow with the frame: the reader holds the frame
    // twice at most (decompressed, then as its section buffer), the file it was
    // fed, and 4,096 queued events' slots, not a hundred thousand.
    let slots = 4096 * std::mem::size_of::<(Event, usize)>();
    let bound = 2 * frame + file.len() + slots;
    assert!(
        peak <= bound,
        "the reader's peak hold is {peak} bytes, over the {bound} a frame and its capped queue take"
    );
}

#[test]
fn a_frame_of_state_records_holds_its_events_to_a_frame_of_decoded_bytes() {
    let gate = gated();
    // Four hundred state records, each a thousand nulls in an index config: a
    // kilobyte apiece on the wire, all in one frame, and about ninety-six
    // kilobytes apiece once decoded. Each passes the record budget on its own,
    // so only a bound on what the queue holds keeps the frame's decode from
    // being forty times the frame.
    const NULLS: usize = 1000;
    const RECORDS: usize = 400;
    let record = Record::decode(&version_with_nulls(NULLS), RecordKind::State).expect("record");
    let mut writer = car::ArchiveWriter::new(car::WriterOptions {
        frame_target: 512 << 10,
        ..car::WriterOptions::default()
    })
    .expect("writer");
    let mut file = writer.header(&header_record()).expect("header");
    for _ in 0..RECORDS {
        file.extend(writer.record(&record).expect("a state record"));
    }
    file.extend(writer.finish().expect("finish").chunks);
    let file = file.concat();

    let options = ReaderOptions {
        max_frame: 1 << 20,
        ..ReaderOptions::default()
    };
    let mut reader = ArchiveReader::new(options).expect("reader");
    let mut records = 0;
    let grew = grew(&gate, || {
        reader.feed(&file).expect("feed");
        let Some(Event::Header(_)) = reader.next_event().expect("event") else {
            panic!("the header comes first")
        };
        if let Some(Event::Record(Record::State(_))) = reader.next_event().expect("event") {
            records += 1;
        }
    });
    assert_eq!(records, 1);
    let peak = reader.peak_len();
    assert!(
        grew <= peak + (64 << 10),
        "the reader grew by {grew} bytes and its peak hold says {peak}"
    );
    // The input, the frame twice (decompressed, then as its section buffer),
    // the queued events' decode up to a frame's bytes plus the one record that
    // crossed it, and the queue's slots.
    let one = NULLS * 2 * std::mem::size_of::<Ipld>();
    let slots = 4096 * std::mem::size_of::<(Event, usize)>();
    let bound = 2 * file.len() + 3 * options.max_frame + one + slots;
    assert!(
        peak <= bound,
        "the reader's peak hold is {peak} bytes, over the {bound} a frame's events may take"
    );
}

/// Reads `file` until its first record is queued, and answers what the reader
/// then keeps live and what its hold says it keeps.
///
/// Live bytes, not the peak: a decode's transient copies — a vector's old
/// buffer while it grows — are gone once the record is queued, and the hold
/// counts what the reader keeps.
fn first_record_hold(_gate: &Gate, file: &[u8]) -> (usize, usize) {
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    let base = LIVE.load(Relaxed);
    reader.feed(file).expect("feed");
    let Some(Event::Header(_)) = reader.next_event().expect("event") else {
        panic!("the header comes first")
    };
    // The record is decoded and queued now, with the frame it came in.
    let live = LIVE.load(Relaxed).saturating_sub(base);
    let held = reader.buffered_len();
    let Some(Event::Record(_)) = reader.next_event().expect("event") else {
        panic!("the record comes next")
    };
    (live, held)
}

/// An archive of the header and one record.
fn one_record(record: &Record) -> Vec<u8> {
    let mut writer = car::ArchiveWriter::new(car::WriterOptions::default()).expect("writer");
    let mut file = writer.header(&header_record()).expect("header");
    file.extend(writer.record(record).expect("record"));
    file.extend(writer.finish().expect("finish").chunks);
    file.concat()
}

#[test]
fn the_hold_counts_the_nodes_of_a_lens_records_argument_maps() {
    let gate = gated();
    // A thousand lens references whose arguments are `{"x": null}` each: a
    // thousand maps of one entry, every one a B-tree node of eleven slots.
    const LENSES: usize = 1000;
    let wasm = car::record_cid(b"wasm").expect("cid");
    let lenses = (0..LENSES)
        .map(|_| car::record::LensRef {
            wasm,
            inverse: false,
            arguments: BTreeMap::from([("x".to_string(), Ipld::Null)]),
        })
        .collect();
    let record = Record::State(car::StateRecord::Lens(car::record::LensState::new(
        car::record_cid(b"source").expect("cid"),
        car::record_cid(b"destination").expect("cid"),
        lenses,
    )));
    let (live, held) = first_record_hold(&gate, &one_record(&record));
    // The reader's few uncounted values — the header's `Arc`, the frame's
    // bookkeeping — are small; a thousand uncounted nodes are a megabyte.
    assert!(
        live <= held + (16 << 10),
        "the reader keeps {live} bytes and its hold says {held}"
    );
}

/// A collection version whose one index carries `maps` `{"x": null}` maps as
/// its config.
fn version_with_maps(maps: usize) -> Vec<u8> {
    let collection = car::record_cid(b"collection").expect("cid").to_bytes();
    let version = car::record_cid(b"version").expect("cid").to_bytes();
    let one = Ipld::Map(BTreeMap::from([("x".to_string(), Ipld::Null)]));
    let mut index = BTreeMap::new();
    index.insert("name".to_string(), Ipld::String("book_title".to_string()));
    index.insert("unique".to_string(), Ipld::Bool(false));
    index.insert("fields".to_string(), Ipld::List(Vec::new()));
    index.insert("kind".to_string(), Ipld::String("ordered".to_string()));
    index.insert("config".to_string(), Ipld::List(vec![one; maps]));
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
fn the_hold_counts_the_nodes_of_an_opaque_configs_maps() {
    let gate = gated();
    // An index config of a thousand `{"x": null}` maps.
    let bytes = version_with_maps(1000);
    let record = Record::decode(&bytes, RecordKind::State).expect("record");
    let (live, held) = first_record_hold(&gate, &one_record(&record));
    assert!(
        live <= held + (16 << 10),
        "the reader keeps {live} bytes and its hold says {held}"
    );
}

/// A collection version whose record carries `count` relations and a field
/// order of `count` names, each name padded so its string is a heap
/// allocation of its own.
fn version_with_relations(count: usize) -> Vec<u8> {
    let collection = car::record_cid(b"collection").expect("cid").to_bytes();
    let version = car::record_cid(b"version").expect("cid").to_bytes();
    let padded = "x".repeat(512);
    let relations: Vec<Ipld> = (0..count)
        .map(|i| {
            Ipld::Map(BTreeMap::from([
                ("name".to_string(), Ipld::String(format!("{i}_{padded}"))),
                (
                    "relationName".to_string(),
                    Ipld::String(format!("rel_{i}_{padded}")),
                ),
                ("primary".to_string(), Ipld::Bool(i % 2 == 0)),
                (
                    "uncarried".to_string(),
                    Ipld::Map(BTreeMap::from([
                        ("id".to_string(), Ipld::String(format!("id_{i}_{padded}"))),
                        (
                            "target".to_string(),
                            Ipld::Map(BTreeMap::from([(
                                "this".to_string(),
                                Ipld::Map(BTreeMap::from([(
                                    "array".to_string(),
                                    Ipld::Bool(false),
                                )])),
                            )])),
                        ),
                        ("crdt".to_string(), Ipld::Integer(0)),
                        (
                            "customCrdt".to_string(),
                            Ipld::String(format!("crdt_{i}_{padded}")),
                        ),
                    ])),
                ),
            ]))
        })
        .collect();
    let order: Vec<Ipld> = (0..count)
        .map(|i| Ipld::String(format!("field_{i}_{padded}")))
        .collect();
    ipld_record(vec![
        ("$dbk", Ipld::String("state".to_string())),
        ("kind", Ipld::String("version".to_string())),
        ("collectionId", Ipld::Bytes(collection)),
        ("versionId", Ipld::Bytes(version)),
        ("active", Ipld::Bool(true)),
        ("indexes", Ipld::List(Vec::new())),
        ("encryptedIndexes", Ipld::List(Vec::new())),
        ("relations", Ipld::List(relations)),
        ("fieldOrder", Ipld::List(order)),
    ])
}

#[test]
fn the_hold_counts_a_state_records_relations_and_field_order() {
    let gate = gated();
    // Two hundred relations with four padded names each and two hundred padded
    // order names: several hundred kilobytes of strings the record keeps. A
    // hold that counts neither vector would report about two hundred bytes.
    const COUNT: usize = 200;
    let bytes = version_with_relations(COUNT);
    let record = Record::decode(&bytes, RecordKind::State).expect("record");
    let (live, held) = first_record_hold(&gate, &one_record(&record));
    assert!(
        live <= held + (16 << 10),
        "the reader keeps {live} bytes and its hold says {held}"
    );
    // And a hold that counts the slots but not the strings they point at stays
    // within a few kilobytes of the slots alone, far under what the strings
    // cost live.
    let strings = COUNT * 6 * 512;
    assert!(
        live > strings / 2,
        "the fixture's strings should be live, only {live} bytes are"
    );
}

#[test]
fn a_record_of_small_maps_is_charged_their_nodes() {
    let gate = gated();
    // A `{"x": null}` map is four bytes on the wire and a B-tree leaf of eleven
    // slots once decoded, over a kilobyte. Charged a slot an item, a hundred
    // thousand of them pass the budget and decode to well over a hundred
    // megabytes; charged their nodes, they are refused before any is built.
    let bytes = version_with_maps(100_000);
    let mut refused = None;
    let grew_refused = grew(&gate, || {
        refused = Some(Record::decode(&bytes, RecordKind::State));
    });
    match refused.expect("checked") {
        Err(Error::RecordTooLarge { .. }) => {}
        other => panic!("expected the maps to be refused, got {other:?}"),
    }
    assert!(
        grew_refused < 1 << 20,
        "the refused decode grew by {grew_refused} bytes"
    );

    // Twenty thousand fit the budget, and decoding them holds no more than it
    // charges.
    let bytes = version_with_maps(20_000);
    let mut decoded = None;
    let grew_admitted = grew(&gate, || {
        decoded = Some(Record::decode(&bytes, RecordKind::State).map(|_| ()));
    });
    decoded.expect("checked").expect("admitted");
    assert!(
        grew_admitted <= car::MAX_SECTION,
        "twenty thousand maps grew by {grew_admitted} bytes"
    );
}
