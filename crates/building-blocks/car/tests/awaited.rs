//! The `awaited` state record: an object an unfinished import left awaiting its
//! owner, carried by a file of format major 2 (`defra.backup.car.format.state`).

mod support;

use std::collections::BTreeMap;

use car::record::AwaitedState;
use car::{ArchiveWriter, Error, Event, Record, StateRecord, WriterOptions};
use ipld_core::ipld::Ipld;
use support::{build, header_record, read_all, Tail};

/// A document's record, with its genesis, and a `@branchable` collection's,
/// with none.
fn awaited() -> [AwaitedState; 2] {
    let holder = car::record_cid(b"holder").unwrap();
    let genesis = car::record_cid(b"genesis").unwrap();
    let collection = car::record_cid(b"collection").unwrap();
    [
        AwaitedState::new(
            "policy".to_string(),
            "users".to_string(),
            "bae-1234".to_string(),
            Some(genesis),
            holder,
        ),
        AwaitedState::new(
            "policy".to_string(),
            "users".to_string(),
            collection.to_string(),
            None,
            holder,
        ),
    ]
}

#[test]
fn an_awaited_record_reads_back_as_written_in_a_major_two_file() {
    let header = header_record().with_awaited();
    assert_eq!(header.major, car::FORMAT_MAJOR_AWAITED);
    let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
    let mut chunks = writer.header(&header).expect("header");
    let records: Vec<Record> = awaited()
        .into_iter()
        .map(|record| Record::State(StateRecord::Awaited(record)))
        .collect();
    for record in &records {
        chunks.extend(writer.record(record).expect("record"));
    }
    chunks.extend(writer.finish().expect("finish").chunks);
    let events = read_all(&chunks.concat()).expect("read");
    match events.first() {
        Some(Event::Header(read)) => assert_eq!(read.major, car::FORMAT_MAJOR_AWAITED),
        other => panic!("expected the header first, got {other:?}"),
    }
    let read: Vec<&Record> = events
        .iter()
        .filter_map(|event| match event {
            Event::Record(record) => Some(record),
            _ => None,
        })
        .collect();
    assert_eq!(read, records.iter().collect::<Vec<_>>());
}

#[test]
fn a_collections_awaited_record_writes_no_genesis_key() {
    let [_, collection] = awaited();
    let bytes = StateRecord::Awaited(collection).encode().expect("encode");
    let map: BTreeMap<String, Ipld> = serde_ipld_dagcbor::from_slice(&bytes).expect("a map");
    assert!(!map.contains_key("genesis"), "{map:?}");
    assert!(map.contains_key("holder"), "{map:?}");
}

#[test]
fn a_null_genesis_is_refused_rather_than_read_as_a_collection() {
    let holder = car::record_cid(b"holder").unwrap();
    let map = BTreeMap::from([
        ("$dbk".to_string(), Ipld::String("state".to_string())),
        ("kind".to_string(), Ipld::String("awaited".to_string())),
        ("policy".to_string(), Ipld::String("policy".to_string())),
        ("resource".to_string(), Ipld::String("users".to_string())),
        ("object".to_string(), Ipld::String("bae-1234".to_string())),
        ("genesis".to_string(), Ipld::Null),
        ("holder".to_string(), Ipld::Bytes(holder.to_bytes())),
    ]);
    let bytes = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("encode");
    match StateRecord::decode(&bytes, "awaited") {
        Err(Error::UnknownRecord(kind)) => panic!("the kind is known, got unknown {kind}"),
        Err(_) => {}
        Ok(record) => panic!("expected a refusal, read {record:?}"),
    }
}

#[test]
fn a_major_one_writer_refuses_an_awaited_record() {
    let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
    writer.header(&header_record()).expect("header");
    let [document, _] = awaited();
    match writer.record(&Record::State(StateRecord::Awaited(document))) {
        Err(Error::AwaitedOutsideItsMajor(1)) => {}
        other => panic!("expected the major refusal, got {other:?}"),
    }
}

#[test]
fn a_reader_refuses_an_awaited_record_in_a_major_one_file() {
    // A reader of major 1 alone would read past the record, so a file that
    // holds one under a major 1 header is refused rather than read.
    let [document, _] = awaited();
    let bytes = StateRecord::Awaited(document).encode().expect("encode");
    let cid = car::record_cid(&bytes).expect("cid");
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::AwaitedOutsideItsMajor(1)) => {}
        other => panic!("expected the major refusal, got {other:?}"),
    }
}
