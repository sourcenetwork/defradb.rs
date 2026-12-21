//! Reading back what was written, with the file arriving in small slices.

mod support;

use car::record::kind::Kind;
use car::{
    ArchiveReader, ArchiveWriter, BackupKind, CollRecord, DocRecord, Event, FrameReader,
    ReaderOptions, Record, RecordKind, WriterOptions, FORMAT_MAJOR, FORMAT_MINOR,
};
use proptest::prelude::*;
use support::{archive, blocks_of, header_record, read_all};

/// Writes a backup of `blocks` and `records`, returning the file and the events
/// reading it must produce.
fn write(blocks: &[Vec<u8>], records: &[Record], frame_target: usize) -> (Vec<u8>, Vec<Event>) {
    let mut writer = ArchiveWriter::new(car::WriterOptions {
        frame_target,
        ..WriterOptions::default()
    })
    .expect("writer");
    let mut chunks = writer.header(&header_record()).expect("header");
    let mut expected = vec![Event::Header(std::sync::Arc::new(header_record()))];
    for block in blocks {
        let cid = car::record_cid(block).expect("cid");
        chunks.extend(writer.block(&cid, block).expect("block"));
        expected.push(Event::Block {
            cid,
            bytes: block.clone(),
        });
    }
    for record in records {
        chunks.extend(writer.record(record).expect("record"));
        expected.push(Event::Record(record.clone()));
    }
    let finish = writer.finish().expect("finish");
    chunks.extend(finish.chunks);
    expected.push(Event::Trailer {
        cid: car::trailer_cid(&finish.trailer_record).expect("trailer cid"),
        record: finish.trailer_record,
    });
    expected.push(Event::End);
    (chunks.concat(), expected)
}

/// Reads a file fed in the sizes `slices` names, then ended.
fn read_sliced(file: &[u8], slices: &[usize]) -> Result<Vec<Event>, car::Error> {
    let mut reader = ArchiveReader::new(ReaderOptions::default())?;
    let mut events = Vec::new();
    let mut rest = file;
    let mut index = 0;
    while !rest.is_empty() {
        let take = slices[index % slices.len()].max(1).min(rest.len());
        index += 1;
        reader.feed(&rest[..take])?;
        rest = &rest[take..];
        while let Some(event) = reader.next_event()? {
            events.push(event);
        }
    }
    reader.end();
    while let Some(event) = reader.next_event()? {
        events.push(event);
    }
    Ok(events)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn round_trip_in_random_slices(
        blocks in prop::collection::vec(prop::collection::vec(any::<u8>(), 0..=300), 1..=6),
        slices in prop::collection::vec(1usize..=64, 1..=8),
        target in 64usize..=4096,
        records in 1usize..=6,
    ) {
        let genesis = car::record_cid(b"genesis").expect("cid");
        let collection = car::record_cid(b"collection").expect("cid");
        let records: Vec<Record> = (0..records)
            .map(|index| {
                if index % 2 == 0 {
                    Record::Doc(DocRecord::new(genesis, collection, vec![genesis], None))
                } else {
                    Record::Coll(CollRecord::new(collection, vec![collection]))
                }
            })
            .collect();
        let (file, expected) = write(&blocks, &records, target);
        let seen = read_sliced(&file, &slices).expect("read");
        prop_assert_eq!(&seen, &expected);
    }
}

#[test]
fn a_file_reads_back_whole_in_bounded_feeds() {
    let blocks: Vec<Vec<u8>> = (0..20u8).map(|i| vec![i; 64]).collect();
    let file = archive(&blocks, 256);
    let events = read_all(&file).expect("read");
    assert_eq!(
        events.first(),
        Some(&Event::Header(std::sync::Arc::new(header_record())))
    );
    assert_eq!(blocks_of(&events), blocks);
    assert_eq!(events[events.len() - 1], Event::End);
    assert!(matches!(events[events.len() - 2], Event::Trailer { .. }));
}

#[test]
fn the_header_is_the_car_root() {
    let file = archive(&[b"one".to_vec()], 128);
    let events = read_all(&file).expect("read");
    let Event::Header(header) = &events[0] else {
        panic!("no header");
    };
    assert_eq!(header.major, FORMAT_MAJOR);
    assert_eq!(header.minor, FORMAT_MINOR);
    assert_eq!(header.kind, BackupKind::Full);
    assert_eq!(header.node, "12D3KooWPeer");
    assert_eq!(header.collections, vec!["Book".to_string()]);
    assert_eq!(header.created, 1_700_000_000_000);
}

#[test]
fn records_keep_their_kind() {
    let doc = Record::Doc(DocRecord::new(
        car::record_cid(b"genesis").unwrap(),
        car::record_cid(b"collection").unwrap(),
        vec![car::record_cid(b"head").unwrap()],
        None,
    ));
    let bytes = doc.encode().expect("encode");
    assert_eq!(car::record_kind(&bytes).unwrap(), Some(Kind::Known("doc")));
    assert_eq!(Record::decode(&bytes, RecordKind::Doc).unwrap(), doc);

    let coll = Record::Coll(CollRecord::new(
        car::record_cid(b"collection").unwrap(),
        vec![car::record_cid(b"head").unwrap()],
    ));
    let bytes = coll.encode().expect("encode");
    assert_eq!(car::record_kind(&bytes).unwrap(), Some(Kind::Known("coll")));
    assert_eq!(Record::decode(&bytes, RecordKind::Coll).unwrap(), coll);
}

#[test]
fn a_plain_block_is_not_a_record() {
    let block = b"a block's payload, opaque here".to_vec();
    assert_eq!(car::record_kind(&block).unwrap(), None);
}

/// A record's bytes, built as an IPLD map so a test can write a shape the
/// record's own encoder never would.
fn ipld_record(pairs: &[(&str, ipld_core::ipld::Ipld)]) -> Vec<u8> {
    let mut map = std::collections::BTreeMap::new();
    for (key, value) in pairs {
        map.insert((*key).to_string(), value.clone());
    }
    serde_ipld_dagcbor::to_vec(&ipld_core::ipld::Ipld::Map(map)).expect("a record's bytes")
}

#[test]
fn a_cid_byte_string_with_trailing_bytes_is_refused() {
    use car::record::DocRecord;
    use ipld_core::ipld::Ipld;

    // A doc record whose `genesis` is one CID's bytes followed by 0xff: a byte
    // string a prefix-only reader would take as the CID and ignore the rest of.
    let genesis = car::record_cid(b"genesis").unwrap();
    let collection = car::record_cid(b"collection").unwrap();
    let mut trailing = genesis.to_bytes();
    trailing.push(0xff);

    let bytes = ipld_record(&[
        ("$dbk", Ipld::String("doc".to_string())),
        ("genesis", Ipld::Bytes(trailing.clone())),
        ("collectionId", Ipld::Bytes(collection.to_bytes())),
        ("heads", Ipld::List(vec![Ipld::Bytes(genesis.to_bytes())])),
    ]);
    match DocRecord::decode(&bytes) {
        Err(car::Error::Cbor(error)) => assert!(
            error.to_string().contains("trailing bytes after its CID"),
            "the error names the trailing bytes: {error}"
        ),
        other => panic!("expected trailing bytes to be refused, got {other:?}"),
    }

    // A CID in a list is refused the same way: a document's second head.
    let bytes = ipld_record(&[
        ("$dbk", Ipld::String("doc".to_string())),
        ("genesis", Ipld::Bytes(genesis.to_bytes())),
        ("collectionId", Ipld::Bytes(collection.to_bytes())),
        (
            "heads",
            Ipld::List(vec![Ipld::Bytes(genesis.to_bytes()), Ipld::Bytes(trailing)]),
        ),
    ]);
    match DocRecord::decode(&bytes) {
        Err(car::Error::Cbor(error)) => assert!(
            error.to_string().contains("trailing bytes after its CID"),
            "the error names the trailing bytes: {error}"
        ),
        other => panic!("expected trailing bytes to be refused, got {other:?}"),
    }

    // The complete CID byte strings still read.
    let doc = DocRecord::new(genesis, collection, vec![genesis], None);
    let bytes = doc.encode().expect("encode");
    assert_eq!(DocRecord::decode(&bytes).expect("decode"), doc);
}

#[test]
fn lens_arguments_must_be_a_map() {
    use car::record::{LensRef, LensState};
    use ipld_core::ipld::Ipld;

    let collection = car::record_cid(b"collection").unwrap();
    let version = car::record_cid(b"version").unwrap();
    let wasm = car::record_cid(b"wasm").unwrap();
    let lens = |arguments: std::collections::BTreeMap<String, Ipld>| {
        car::StateRecord::Lens(LensState::new(
            version,
            collection,
            vec![LensRef {
                wasm,
                inverse: false,
                arguments,
            }],
        ))
    };

    // A record holding a map round trips, whatever its values.
    let mut values = std::collections::BTreeMap::new();
    values.insert("n".to_string(), Ipld::Integer(1));
    values.insert("list".to_string(), Ipld::List(vec![Ipld::Bool(true)]));
    let record = lens(values);
    let bytes = record.encode().expect("encode");
    assert_eq!(
        car::StateRecord::decode(&bytes, "lens").expect("decode"),
        record
    );

    // And on the way back: a record written with another value by another
    // version is refused, not read as a lens carrying that value.
    let lens_map = |arguments: Ipld| {
        let mut map = std::collections::BTreeMap::new();
        map.insert("arguments".to_string(), arguments);
        map.insert("inverse".to_string(), Ipld::Bool(false));
        map.insert("wasm".to_string(), Ipld::Bytes(wasm.to_bytes()));
        Ipld::Map(map)
    };
    let state = |arguments: Ipld| {
        ipld_record(&[
            ("$dbk", Ipld::String("state".to_string())),
            ("kind", Ipld::String("lens".to_string())),
            ("source", Ipld::Bytes(version.to_bytes())),
            ("destination", Ipld::Bytes(collection.to_bytes())),
            ("lenses", Ipld::List(vec![lens_map(arguments)])),
        ])
    };
    assert!(car::StateRecord::decode(&state(Ipld::Map(Default::default())), "lens").is_ok());

    for value in [
        Ipld::Integer(1),
        Ipld::List(Vec::new()),
        Ipld::Null,
        Ipld::Bool(false),
        Ipld::String("arguments".to_string()),
    ] {
        match car::StateRecord::decode(&state(value.clone()), "lens") {
            Err(car::Error::Cbor(_)) => {}
            other => panic!("{value:?} as lens arguments should be refused, got {other:?}"),
        }
    }
}

#[test]
fn state_records_round_trip_each_kind() {
    use car::record::{
        IndexDef, IndexField, IndexKind, LensRef, LensState, PolicyRef, PolicyState,
        RelationshipState, VersionState,
    };
    use ipld_core::ipld::Ipld;

    let collection = car::record_cid(b"collection").unwrap();
    let version = car::record_cid(b"version").unwrap();
    let wasm = car::record_cid(b"wasm").unwrap();
    let records = [
        Record::State(car::StateRecord::Version(VersionState::new(
            collection,
            version,
            true,
            vec![IndexDef {
                name: "book_by_name".to_string(),
                unique: false,
                fields: vec![IndexField {
                    name: "name".to_string(),
                    descending: false,
                }],
                kind: IndexKind::Ordered,
                config: Ipld::Null,
            }],
            vec!["secret".to_string()],
            Some(PolicyRef {
                id: "policy".to_string(),
                resource: "resource".to_string(),
            }),
        ))),
        Record::State(car::StateRecord::Policy(PolicyState::new(
            "policy".to_string(),
            "policy body".to_string(),
        ))),
        Record::State(car::StateRecord::Relationship(RelationshipState::new(
            "policy".to_string(),
            "resource".to_string(),
            "docID".to_string(),
            "reader".to_string(),
            "did:key:z6Mk".to_string(),
        ))),
        Record::State(car::StateRecord::Lens(LensState::new(
            version,
            collection,
            vec![LensRef {
                wasm,
                inverse: true,
                arguments: Default::default(),
            }],
        ))),
    ];
    let (file, expected) = write(&[], &records, 1 << 20);
    assert_eq!(read_all(&file).expect("read"), expected);
}

#[test]
fn a_multi_mebibyte_frame_reads_back_whole() {
    // Incompressible bytes, so the frame's compressed size is close to its
    // uncompressed size: several decoder buffers' worth in one frame.
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut bytes = vec![0u8; 3 << 20];
    for byte in &mut bytes {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        *byte = seed as u8;
    }
    let file = archive(&[bytes.clone()], 8 << 20);
    let mut reader = FrameReader::new(ReaderOptions::default().max_frame).expect("frame reader");
    reader.feed(&file).expect("feed");
    reader.end();
    let (frame, entry) = reader
        .next_frame()
        .expect("frame")
        .expect("one whole frame");
    assert_eq!(entry.uncompressed as usize, frame.len());
    assert!(frame.len() > 2 << 20, "one frame of {} bytes", frame.len());
    assert_eq!(
        support::blocks_of(&read_all(&file).expect("read")),
        vec![bytes]
    );
}
