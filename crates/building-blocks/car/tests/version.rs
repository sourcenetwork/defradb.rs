//! What a newer minor version may add, and what this one refuses.

mod support;

use car::{record_cid, Error, Event, FORMAT_MINOR};
use ipld_core::ipld::Ipld;
use support::{build, header_record, read_all, Tail};

/// A DAG-CBOR map of text pairs, as a block of the stream: its CID and bytes.
fn record_map(pairs: &[(&str, &str)]) -> (cid::Cid, Vec<u8>) {
    let mut bytes = vec![0xa0 | pairs.len() as u8];
    for (key, value) in pairs {
        bytes.push(0x60 | key.len() as u8);
        bytes.extend_from_slice(key.as_bytes());
        bytes.push(0x60 | value.len() as u8);
        bytes.extend_from_slice(value.as_bytes());
    }
    (record_cid(&bytes).expect("cid"), bytes)
}

#[test]
fn an_unknown_record_at_this_minor_is_refused() {
    let (cid, bytes) = record_map(&[("$dbk", "future")]);
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(kind)) => assert_eq!(kind, "future"),
        other => panic!("expected an unknown record, got {other:?}"),
    }
}

#[test]
fn an_unknown_record_in_a_newer_minor_is_an_event() {
    let mut header = header_record();
    header.minor = FORMAT_MINOR + 1;
    let (cid, bytes) = record_map(&[("$dbk", "future")]);
    let file = build(&header, &[(cid, bytes)], None, 1 << 20, Tail::SeekTable);
    let events = read_all(&file).expect("read");
    assert_eq!(
        events.first(),
        Some(&Event::Header(std::sync::Arc::new(header.clone())))
    );
    assert_eq!(events[1], Event::Unknown { cid });
    assert!(matches!(events[2], Event::Trailer { .. }));
    assert_eq!(events[3], Event::End);
}

#[test]
fn an_indefinite_top_level_map_marked_doc_is_refused_not_stored() {
    // `{_ "$dbk": "doc" _}` is no DAG-CBOR record — nothing in it has a definite
    // length — so the strict walk refuses it before reading a key. The block
    // still names a kind, and an importer must not store it as a payload: the
    // scan over its pairs finds `$dbk` and the block is refused.
    let mut map = vec![0xbf, 0x64];
    map.extend_from_slice(b"$dbk");
    map.push(0x63);
    map.extend_from_slice(b"doc");
    map.push(0xff);
    let cid = record_cid(&map).expect("cid");
    let file = build(
        &header_record(),
        &[(cid, map.clone())],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected the marked map to be refused, got {other:?}"),
    }

    // An indefinite map naming no kind is still a payload: nothing about it is a
    // record.
    let payload = vec![0xbf, 0x61, b'a', 0x01, 0xff];
    let cid = record_cid(&payload).expect("cid");
    let file = build(
        &header_record(),
        &[(cid, payload.clone())],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    let events = read_all(&file).expect("an unmarked map is a block");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Block { bytes, .. } if *bytes == payload)),
        "the unmarked payload is stored as a block"
    );
}

#[test]
fn a_newer_minors_trailer_keeps_the_cid_its_section_carries() {
    // A newer minor may add a trailer field, which this version's decode drops.
    // The event still names the backup by the CID the section carries: hashing a
    // re-encode of the fields read would name another file.
    let mut header = header_record();
    header.minor = FORMAT_MINOR + 1;
    let header_bytes = header.encode().expect("header");
    let header_cid = record_cid(&header_bytes).expect("header cid");
    let mut digest = car::TrailerDigest::new();
    digest.section(&header_cid, header_bytes.len());
    let trailer = digest.trailer();

    // The trailer the writer makes, plus a field a newer minor adds. Building it
    // as IPLD gives DAG-CBOR's canonical key order without hand-encoding it.
    let Ipld::Map(mut map) =
        serde_ipld_dagcbor::from_slice::<Ipld>(&trailer.encode().expect("trailer")).expect("ipld")
    else {
        panic!("a trailer is a map")
    };
    map.insert("extension".to_string(), Ipld::Bool(true));
    let bytes = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("bytes");
    let cid = record_cid(&bytes).expect("cid");

    let car_header = car::CarHeader::new(header_cid)
        .encode()
        .expect("car header");
    let stream = [
        support::section(&car_header),
        support::section(&support::cided(&header_cid, &header_bytes)),
        support::section(&support::cided(&cid, &bytes)),
    ]
    .concat();
    let file = support::framed(&[stream], 1 << 20);
    let events = read_all(&file).expect("a newer minor's trailer reads");
    let event = events
        .iter()
        .find(|event| matches!(event, Event::Trailer { .. }))
        .expect("a trailer event");
    let Event::Trailer { record, cid: named } = event else {
        unreachable!()
    };
    assert_eq!(
        *named, cid,
        "the event names the trailer the section carries"
    );
    assert_ne!(
        car::trailer_cid(record).expect("re-encode"),
        cid,
        "the decoded fields alone hash other bytes, which is why the CID is kept"
    );
}

#[test]
fn an_unknown_state_kind_is_refused_at_this_minor() {
    let (cid, bytes) = record_map(&[("$dbk", "state"), ("kind", "future")]);
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(kind)) => assert_eq!(kind, "state/future"),
        other => panic!("expected an unknown state kind, got {other:?}"),
    }
}

#[test]
fn an_unknown_state_kind_in_a_newer_minor_is_an_event() {
    let mut header = header_record();
    header.minor = FORMAT_MINOR + 1;
    let (cid, bytes) = record_map(&[("$dbk", "state"), ("kind", "future")]);
    let file = build(&header, &[(cid, bytes)], None, 1 << 20, Tail::SeekTable);
    let events = read_all(&file).expect("read");
    assert_eq!(events[1], Event::Unknown { cid });
}

#[test]
fn a_map_with_a_non_text_kind_and_no_dbk_is_a_plain_block() {
    // A payload's own `kind` field is opaque: a block that names no `$dbk` is
    // stored as bytes whatever its `kind` holds.
    for kind in [Ipld::Integer(1), Ipld::Bool(true), Ipld::Null] {
        let mut map = std::collections::BTreeMap::new();
        map.insert("kind".to_string(), kind.clone());
        map.insert("payload".to_string(), Ipld::String("bytes".to_string()));
        let bytes = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("block");
        let cid = record_cid(&bytes).expect("cid");
        let file = build(
            &header_record(),
            &[(cid, bytes.clone())],
            None,
            1 << 20,
            Tail::SeekTable,
        );
        let events = read_all(&file).unwrap_or_else(|e| panic!("kind {kind:?}: {e:?}"));
        // The whole block comes back as bytes: no record event took its place,
        // and the block event before the trailer holds exactly what was written.
        let blocks: Vec<&Vec<u8>> = events
            .iter()
            .filter_map(|event| match event {
                Event::Block { bytes, .. } => Some(bytes),
                _ => None,
            })
            .collect();
        assert_eq!(blocks, vec![&bytes], "kind {kind:?}: not stored as written");
    }
}

#[test]
fn a_newer_minor_record_with_a_non_text_kind_is_unknown() {
    // A newer minor may put anything in a field this reader does not know, the
    // `kind` a state record names included: it is reported, not refused.
    let mut header = header_record();
    header.minor = FORMAT_MINOR + 1;
    for kind in [Ipld::Integer(1), Ipld::Bool(true), Ipld::Null] {
        let mut map = std::collections::BTreeMap::new();
        map.insert("$dbk".to_string(), Ipld::String("future".to_string()));
        map.insert("kind".to_string(), kind.clone());
        let bytes = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("record");
        let cid = record_cid(&bytes).expect("cid");
        let file = build(&header, &[(cid, bytes)], None, 1 << 20, Tail::SeekTable);
        let events = read_all(&file).unwrap_or_else(|e| panic!("kind {kind:?}: {e:?}"));
        assert!(
            events.iter().any(|e| matches!(e, Event::Unknown { .. })),
            "kind {kind:?}: no Unknown event"
        );
    }
}

#[test]
fn a_record_with_bytes_after_it_is_refused() {
    // A record is exactly one DAG-CBOR value; bytes after it are damage, not
    // part of a newer minor's record.
    let mut header = header_record();
    header.minor = FORMAT_MINOR + 1;
    let (_, mut bytes) = record_map(&[("$dbk", "future")]);
    bytes.extend_from_slice(b"garbage");
    // The CID covers the whole block, trailing bytes included, so the block
    // passes its CID check and the record's own shape is what refuses it.
    let cid = record_cid(&bytes).expect("cid");
    let file = build(&header, &[(cid, bytes)], None, 1 << 20, Tail::SeekTable);
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected bytes after a record to be refused, got {other:?}"),
    }
}

#[test]
fn an_unknown_record_is_checked_against_its_cid() {
    let mut header = header_record();
    header.minor = FORMAT_MINOR + 1;
    let (cid, mut bytes) = record_map(&[("$dbk", "future")]);
    bytes[0] ^= 0x01;
    let file = build(&header, &[(cid, bytes)], None, 1 << 20, Tail::SeekTable);
    match read_all(&file) {
        Err(Error::BlockCidMismatch(mismatched)) => assert_eq!(mismatched, cid),
        other => panic!("expected a CID mismatch, got {other:?}"),
    }
}

/// `{"zzzz": <n zero bytes>, "$dbk": "future"}`, a newer minor's record with its
/// keys out of the canonical order DAG-CBOR asks for, and a value longer than one
/// head byte. In the canonical order the same record is a valid one this reader
/// reports as unknown, so the ordering is the only thing refusing it.
fn misordered_with_bytes(n: usize) -> Vec<u8> {
    let mut bytes = vec![0xa2, 0x64];
    bytes.extend_from_slice(b"zzzz");
    match n {
        0..=23 => bytes.push(0x40 | n as u8),
        24..=255 => bytes.extend_from_slice(&[0x58, n as u8]),
        _ => bytes.extend_from_slice(&[0x59, (n >> 8) as u8, n as u8]),
    }
    bytes.extend(std::iter::repeat_n(0u8, n));
    bytes.push(0x64);
    bytes.extend_from_slice(b"$dbk");
    bytes.push(0x66);
    bytes.extend_from_slice(b"future");
    bytes
}

/// The same map as [`misordered_with_bytes`], with its keys in the canonical
/// order: by length, then bytewise, so the five-byte `$dbk` comes first.
fn ordered_with_bytes(n: usize) -> Vec<u8> {
    let mut bytes = vec![0xa2, 0x64];
    bytes.extend_from_slice(b"$dbk");
    bytes.push(0x66);
    bytes.extend_from_slice(b"future");
    bytes.push(0x64);
    bytes.extend_from_slice(b"zzzz");
    match n {
        0..=23 => bytes.push(0x40 | n as u8),
        24..=255 => bytes.extend_from_slice(&[0x58, n as u8]),
        _ => bytes.extend_from_slice(&[0x59, (n >> 8) as u8, n as u8]),
    }
    bytes.extend(std::iter::repeat_n(0u8, n));
    bytes
}

#[test]
fn a_misordered_record_with_a_long_value_is_refused() {
    // The `$dbk` is scanned past a value two of whose length bytes are
    // multi-byte: read least significant first, a 256-byte value reads as one
    // byte and the scan looks for the next key inside the value, so the record
    // would be stored as a plain block. The ordered twin of each map is a record
    // this reader reports as unknown, so the order is what refuses the misordered
    // one.
    let mut header = header_record();
    header.minor = car::FORMAT_MINOR + 1;
    for n in [16usize, 200, 256] {
        let ordered = ordered_with_bytes(n);
        let cid = record_cid(&ordered).expect("cid");
        let file = build(&header, &[(cid, ordered)], None, 1 << 20, Tail::SeekTable);
        let events = read_all(&file).unwrap_or_else(|e| panic!("{n}: ordered: {e:?}"));
        assert!(
            events
                .iter()
                .any(|event| matches!(event, Event::Unknown { .. })),
            "{n}: the ordered record is not reported"
        );

        let bytes = misordered_with_bytes(n);
        let cid = record_cid(&bytes).expect("cid");
        let file = build(&header, &[(cid, bytes)], None, 1 << 20, Tail::SeekTable);
        match read_all(&file) {
            Err(Error::UnknownRecord(_)) => {}
            other => panic!("{n}-byte value: expected a refusal, got {other:?}"),
        }
    }
}

#[test]
fn a_misordered_record_with_a_cut_dbk_value_is_refused() {
    // `kind: 1` then a `$dbk` whose value is cut off: the scan names the record
    // from the key alone, so it is refused rather than stored as a payload.
    let mut bytes = vec![0xa2, 0x64];
    bytes.extend_from_slice(b"kind");
    bytes.push(0x01);
    bytes.push(0x64);
    bytes.extend_from_slice(b"$dbk");
    bytes.extend_from_slice(&[0x65, b's', b't']);
    let cid = record_cid(&bytes).expect("cid");
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn an_indefinite_length_before_the_marker_still_names_the_record() {
    // DAG-CBOR has no indefinite lengths, so a map holding one before its `$dbk`
    // is not a record the walk can read. It is still not a payload an importer
    // may store: the loose scan steps over the indefinite item to the marker, so
    // the block is refused as a damaged record rather than stored as a block.
    // The unmarked twin stays opaque, since no scan of it names a kind.
    let mut header = header_record();
    header.minor = FORMAT_MINOR + 1;

    // {"a": [_ 1], "$dbk": "future"}: the marker after the indefinite array.
    let mut marked = vec![0xa2, 0x61, b'a'];
    marked.extend_from_slice(&[0x9f, 0x01, 0xff]);
    marked.extend_from_slice(&[0x64]);
    marked.extend_from_slice(b"$dbk");
    marked.push(0x66);
    marked.extend_from_slice(b"future");
    let cid = record_cid(&marked).expect("cid");
    let file = build(
        &header,
        &[(cid, marked.clone())],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("an indefinite array before $dbk: expected a refusal, got {other:?}"),
    }

    // The marker after a map holding an indefinite array.
    let mut marked = vec![0xa2, 0x61, b'a'];
    marked.extend_from_slice(&[0xa1, 0x61, b'b', 0x9f, 0xff]);
    marked.extend_from_slice(&[0x64]);
    marked.extend_from_slice(b"$dbk");
    marked.push(0x66);
    marked.extend_from_slice(b"future");
    let cid = record_cid(&marked).expect("cid");
    let file = build(&header, &[(cid, marked)], None, 1 << 20, Tail::SeekTable);
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("an indefinite map before $dbk: expected a refusal, got {other:?}"),
    }

    // An indefinite text string and byte string ahead of the marker, stepped to
    // their break.
    for (major, chunk) in [(0x7f, 0x61), (0x5f, 0x41)] {
        let mut marked = vec![0xa2, 0x61, b'a'];
        marked.extend_from_slice(&[major, chunk, b'x', 0xff]);
        marked.extend_from_slice(&[0x64]);
        marked.extend_from_slice(b"$dbk");
        marked.push(0x66);
        marked.extend_from_slice(b"future");
        let cid = record_cid(&marked).expect("cid");
        let file = build(&header, &[(cid, marked)], None, 1 << 20, Tail::SeekTable);
        match read_all(&file) {
            Err(Error::UnknownRecord(_)) => {}
            other => {
                panic!("indefinite {major:#04x} before $dbk: expected a refusal, got {other:?}")
            }
        }
    }

    // The control: an indefinite value and no marker is a payload, and stays one.
    let mut payload = vec![0xa2, 0x61, b'a'];
    payload.extend_from_slice(&[0x9f, 0x01, 0xff]);
    payload.extend_from_slice(&[0x61, b'b', 0x01]);
    let cid = record_cid(&payload).expect("cid");
    let file = build(
        &header,
        &[(cid, payload.clone())],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    let events = read_all(&file).unwrap_or_else(|e| panic!("unmarked payload: {e:?}"));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Block { bytes, .. } if *bytes == payload)),
        "the unmarked payload is stored as a block"
    );
}

/// `depth` single-item arrays, then the integer one: the bytes of a value nested
/// `depth` levels deep.
fn nested_bytes(depth: usize) -> Vec<u8> {
    let mut out = vec![0x81; depth];
    out.push(0x01);
    out
}

/// A DAG-CBOR map whose first key is `key` with a `depth`-deep value, then the
/// `$dbk` marker.
fn marked_after(key: &str, depth: usize) -> Vec<u8> {
    let mut map = vec![0xa2, 0x60 | key.len() as u8];
    map.extend_from_slice(key.as_bytes());
    map.extend(nested_bytes(depth));
    map.push(0x64);
    map.extend_from_slice(b"$dbk");
    map.push(0x66);
    map.extend_from_slice(b"future");
    map
}

#[test]
fn a_definite_container_inside_an_indefinite_one_is_stepped_over() {
    // `{"a": [_ [1, 2], {"b": 3}], "$dbk": "future"}`: an indefinite array holding
    // two definite containers. Its items are stepped over one at a time, so the
    // inner counts cannot be folded into the indefinite scope or the scan would
    // stop inside the first of them.
    let mut header = header_record();
    header.minor = FORMAT_MINOR + 1;
    let mut map = vec![0xa2, 0x61, b'a'];
    map.extend_from_slice(&[0x9f, 0x82, 0x01, 0x02, 0xa1, 0x61, b'b', 0x03, 0xff]);
    map.push(0x64);
    map.extend_from_slice(b"$dbk");
    map.push(0x66);
    map.extend_from_slice(b"future");
    let cid = record_cid(&map).expect("cid");
    let file = build(
        &header,
        &[(cid, map.clone())],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected the marked map to be refused, got {other:?}"),
    }
}

#[test]
fn a_value_deeper_than_any_fixed_limit_before_the_marker_still_names_the_record() {
    // The loose scan steps over each value by counting the items left rather
    // than recursing to a depth budget, so a `$dbk` behind a value of any depth
    // is found and its block refused instead of stored as a payload. A budget of
    // 64 (the scan's first shape) stopped at the 70-deep case.
    let mut header = header_record();
    header.minor = FORMAT_MINOR + 1;
    for (label, key, depth) in [
        // Misordered keys, the value past any 64-level budget but within the
        // decoder's: the scan is the only thing that reaches the marker.
        ("misordered, 70 deep", "abcdef", 70),
        // Canonical order, the value past the decoder's budget: named as a
        // record, then refused for its nesting.
        ("canonical, 130 deep", "a", 130),
    ] {
        let bytes = marked_after(key, depth);
        let cid = record_cid(&bytes).expect("cid");
        let file = build(
            &header,
            &[(cid, bytes.clone())],
            None,
            1 << 20,
            Tail::SeekTable,
        );
        // Either refusal is the answer this test is about: what must not happen
        // is the block being stored as a payload.
        match read_all(&file) {
            Err(_) => {}
            Ok(events) => assert!(
                !events.iter().any(
                    |event| matches!(event, Event::Block { bytes: stored, .. } if *stored == bytes)
                ),
                "{label}: a top-level $dbk map was stored as a payload"
            ),
        }
    }
}

#[test]
fn a_deep_value_before_the_marker_is_refused_for_its_nesting() {
    // The 130-deep case is a record, and its nesting is what refuses it: a
    // payload of the same depth has no marker and stays a block, so the refusal
    // is the record's and not the depth's.
    let mut header = header_record();
    header.minor = FORMAT_MINOR + 1;
    let bytes = marked_after("a", 130);
    let cid = record_cid(&bytes).expect("cid");
    let file = build(&header, &[(cid, bytes)], None, 1 << 20, Tail::SeekTable);
    match read_all(&file) {
        Err(Error::RecordTooDeep { max }) => assert_eq!(max, 256, "the decoder's budget"),
        other => panic!("expected a depth refusal, got {other:?}"),
    }
}

#[test]
fn a_map_with_a_malformed_kind_is_an_error() {
    // A `$dbk` that is not text.
    let mut bytes = vec![0xa1, 0x64];
    bytes.extend_from_slice(b"$dbk");
    bytes.push(0x01);
    let cid = record_cid(&bytes).expect("cid");
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected a malformed record, got {other:?}"),
    }

    // Two `$dbk` keys.
    let (cid, bytes) = record_map(&[("$dbk", "doc"), ("$dbk", "coll")]);
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected a malformed record, got {other:?}"),
    }

    // A map whose keys are not in the canonical order DAG-CBOR asks for, with
    // `$dbk` second: refused as a record rather than stored as a payload. Its
    // ordered twin is a newer minor's record this reader reports as unknown, so
    // the order is the only thing refusing the misordered one.
    let mut header = header_record();
    header.minor = car::FORMAT_MINOR + 1;
    let mut ordered = vec![0xa2, 0x64];
    ordered.extend_from_slice(b"$dbk");
    ordered.push(0x66);
    ordered.extend_from_slice(b"future");
    ordered.push(0x64);
    ordered.extend_from_slice(b"kind");
    ordered.push(0xf5);
    let cid = record_cid(&ordered).expect("cid");
    let file = build(&header, &[(cid, ordered)], None, 1 << 20, Tail::SeekTable);
    let events = read_all(&file).expect("the ordered record reads");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Unknown { .. })),
        "the ordered record is not reported"
    );

    let mut bytes = vec![0xa2, 0x64];
    bytes.extend_from_slice(b"kind");
    bytes.push(0xf5);
    bytes.push(0x64);
    bytes.extend_from_slice(b"$dbk");
    bytes.push(0x66);
    bytes.extend_from_slice(b"future");
    let cid = record_cid(&bytes).expect("cid");
    let file = build(&header, &[(cid, bytes)], None, 1 << 20, Tail::SeekTable);
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected a misordered record to be refused, got {other:?}"),
    }

    // A state record whose `kind` is not text.
    let mut bytes = vec![0xa2, 0x64];
    bytes.extend_from_slice(b"$dbk");
    bytes.push(0x65);
    bytes.extend_from_slice(b"state");
    bytes.push(0x64);
    bytes.extend_from_slice(b"kind");
    bytes.push(0x01);
    let cid = record_cid(&bytes).expect("cid");
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected a malformed state record, got {other:?}"),
    }
}

#[test]
fn an_absent_policy_is_omitted_and_a_null_one_is_refused() {
    use car::record::{PolicyRef, VersionState};
    use car::StateRecord;

    let collection = record_cid(b"collection").expect("cid");
    let version = record_cid(b"version").expect("cid");
    let without = VersionState::new(collection, version, true, Vec::new(), Vec::new(), None);
    let bytes = StateRecord::Version(without).encode().expect("encode");
    // The wire bytes, decoded as IPLD: the key is absent, not written as null,
    // and the rest of the map is where it belongs.
    let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    assert!(
        !map.contains_key("policy"),
        "a version without a policy writes no policy key"
    );
    assert_eq!(map.get("active"), Some(&Ipld::Bool(true)));

    let with = VersionState::new(
        collection,
        version,
        true,
        Vec::new(),
        Vec::new(),
        Some(PolicyRef {
            id: "policy-id".to_string(),
            resource: "resource".to_string(),
        }),
    );
    let bytes = StateRecord::Version(with).encode().expect("encode");
    let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    // The key the field is written under, and the object it maps to: a decoder
    // and an encoder that agreed on a wrong key would still pass a round trip.
    let Some(Ipld::Map(policy)) = map.get("policy") else {
        panic!("a version with a policy writes the policy key: {map:?}")
    };
    assert_eq!(
        policy.get("id"),
        Some(&Ipld::String("policy-id".to_string()))
    );
    assert_eq!(
        policy.get("resource"),
        Some(&Ipld::String("resource".to_string()))
    );

    // The format has a policy map or no key at all, so an explicit `null` is
    // damage rather than an absent policy.
    let Ipld::Map(mut map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    map.insert("policy".to_string(), Ipld::Null);
    let nulled = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("bytes");
    match StateRecord::decode(&nulled, "version") {
        Err(Error::Cbor(_)) => {}
        other => panic!("expected a null policy to be refused, got {other:?}"),
    }
}

#[test]
fn a_branchable_version_writes_the_key_and_an_absent_one_reads_as_not_branchable() {
    use car::record::VersionState;
    use car::StateRecord;

    let collection = record_cid(b"collection").expect("cid");
    let version = record_cid(b"version").expect("cid");
    let plain = VersionState::new(collection, version, true, Vec::new(), Vec::new(), None);
    let bytes = StateRecord::Version(plain.clone())
        .encode()
        .expect("encode");
    let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    // A file from before the key holds no key: it reads as not branchable.
    assert!(!map.contains_key("branchable"), "{map:?}");
    match StateRecord::decode(&bytes, "version") {
        Ok(StateRecord::Version(read)) => assert_eq!(read, plain),
        other => panic!("expected the version back, got {other:?}"),
    }

    let branchable = plain.with_branchable(true);
    let bytes = StateRecord::Version(branchable.clone())
        .encode()
        .expect("encode");
    let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    assert_eq!(map.get("branchable"), Some(&Ipld::Bool(true)));
    match StateRecord::decode(&bytes, "version") {
        Ok(StateRecord::Version(read)) => assert_eq!(read, branchable),
        other => panic!("expected the version back, got {other:?}"),
    }
}

#[test]
fn a_views_settings_round_trip_and_an_absent_key_reads_as_none() {
    use car::record::{VersionState, ViewState};
    use car::StateRecord;

    let collection = record_cid(b"collection").expect("cid");
    let version = record_cid(b"version").expect("cid");
    let plain = VersionState::new(collection, version, true, Vec::new(), Vec::new(), None);
    let view = plain.clone().with_view(ViewState {
        storage: "Dagless".into(),
        head_merge: "ReExecute".into(),
        source_retention: "PreserveHistory".into(),
    });
    for (state, written) in [(plain, false), (view, true)] {
        let bytes = StateRecord::Version(state.clone())
            .encode()
            .expect("encode");
        let Ipld::Map(mut map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld")
        else {
            panic!("a state record is a map")
        };
        assert_eq!(map.contains_key("view"), written, "{map:?}");
        match StateRecord::decode(&bytes, "version") {
            Ok(StateRecord::Version(read)) => assert_eq!(read, state),
            other => panic!("expected the version back, got {other:?}"),
        }
        map.insert("view".into(), Ipld::Null);
        let bytes = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("encode");
        match StateRecord::decode(&bytes, "version") {
            Err(Error::Cbor(_)) => {}
            other => panic!("expected null settings to be refused, got {other:?}"),
        }
    }
}

#[test]
fn a_marked_map_with_an_integer_key_before_its_dbk_is_refused() {
    // `{1: 0, "$dbk": "future"}` at a newer minor: the decode stops at the integer
    // key, but the map still names a kind past it, so it is a damaged record
    // rather than a payload an importer may store. A scan that gave up at the
    // first key that is not text would call the block a plain one.
    let mut header = header_record();
    header.minor = car::FORMAT_MINOR + 1;

    // Keys in canonical order, so the order is not what refuses it: by length the
    // one-byte `1` comes before the five-byte `$dbk`.
    let mut bytes = vec![0xa2, 0x01, 0x00, 0x64];
    bytes.extend_from_slice(b"$dbk");
    bytes.push(0x66);
    bytes.extend_from_slice(b"future");
    let cid = record_cid(&bytes).expect("cid");
    let file = build(&header, &[(cid, bytes)], None, 1 << 20, Tail::SeekTable);
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected the marked map to be refused, got {other:?}"),
    }

    // The same bytes at this minor version, where the kind is not one a newer
    // version may add: still a record, still refused, never a block.
    let file = build(
        &header_record(),
        &[(cid, {
            let mut bytes = vec![0xa2, 0x01, 0x00, 0x64];
            bytes.extend_from_slice(b"$dbk");
            bytes.push(0x66);
            bytes.extend_from_slice(b"future");
            bytes
        })],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected the marked map to be refused, got {other:?}"),
    }
}

#[test]
fn a_marked_map_with_an_indefinite_key_before_its_dbk_is_refused() {
    // `{[_ ]: 0, "$dbk": "doc"}`: an indefinite-length empty array as the first
    // key. The strict decode stops at it, before the `$dbk`, so only the scan
    // over the map's keys can see that the block names a kind. A scan that read
    // every key's head as a definite one gave up there and called the block a
    // payload an importer would store.
    let mut bytes = vec![0xa2, 0x9f, 0xff, 0x00, 0x64];
    bytes.extend_from_slice(b"$dbk");
    bytes.push(0x63);
    bytes.extend_from_slice(b"doc");
    match car::record_kind(&bytes) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected the marked map to be refused, got {other:?}"),
    }
    let cid = record_cid(&bytes).expect("cid");
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected the marked map to be refused, got {other:?}"),
    }
}

#[test]
fn a_marked_record_with_an_indefinite_length_field_is_refused() {
    // A newer minor's record whose other field is an indefinite-length array,
    // which DAG-CBOR forbids and a decoder's permissive skip would step over: the
    // record is not DAG-CBOR, so it is refused rather than reported as unknown.
    let mut header = header_record();
    header.minor = car::FORMAT_MINOR + 1;
    // `{"$dbk": "future", "zzzz": [_ 1, 2]}`: in canonical order, so the walk
    // reads the kind first and then meets the field.
    let mut bytes = vec![0xa2, 0x64];
    bytes.extend_from_slice(b"$dbk");
    bytes.push(0x66);
    bytes.extend_from_slice(b"future");
    bytes.push(0x64);
    bytes.extend_from_slice(b"zzzz");
    bytes.extend_from_slice(&[0x9f, 0x01, 0x02, 0xff]);
    let cid = record_cid(&bytes).expect("cid");
    let file = build(&header, &[(cid, bytes)], None, 1 << 20, Tail::SeekTable);
    match read_all(&file) {
        Err(Error::UnknownRecord(_)) => {}
        other => panic!("expected the indefinite-length field to be refused, got {other:?}"),
    }

    // The same record with a definite-length array is a record this reader
    // reports, so the indefinite length is what refuses it.
    let mut ok = vec![0xa2, 0x64];
    ok.extend_from_slice(b"$dbk");
    ok.push(0x66);
    ok.extend_from_slice(b"future");
    ok.push(0x64);
    ok.extend_from_slice(b"zzzz");
    ok.extend_from_slice(&[0x82, 0x01, 0x02]);
    let cid = record_cid(&ok).expect("cid");
    let file = build(&header, &[(cid, ok)], None, 1 << 20, Tail::SeekTable);
    let events = read_all(&file).expect("the definite record reads");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, Event::Unknown { .. })),
        "the definite record is not reported"
    );
}

/// `{"table": [count × {"a": 1, "b": "x"}]}`: an argument list or index config of
/// small objects.
fn table_of(count: usize) -> std::collections::BTreeMap<String, Ipld> {
    let object = Ipld::Map(std::collections::BTreeMap::from([
        ("a".to_string(), Ipld::Integer(1)),
        ("b".to_string(), Ipld::String("x".to_string())),
    ]));
    std::collections::BTreeMap::from([("table".to_string(), Ipld::List(vec![object; count]))])
}

#[test]
fn a_state_record_over_the_budget_is_refused_naming_what_to_shrink() {
    use car::record::{IndexDef, IndexKind, LensRef, LensState, VersionState};
    use car::{ArchiveWriter, Record, StateRecord, WriterOptions};

    // Twenty-five thousand small objects decode to about 36 MiB of maps, over
    // the budget; the export is refused, and the refusal says which collection
    // and which index or lens holds them.
    const OBJECTS: usize = 25_000;
    let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
    writer.header(&header_record()).expect("header");

    let collection = record_cid(b"collection").expect("cid");
    let version = record_cid(b"version").expect("cid");
    let index = |name: &str, config: Ipld| IndexDef {
        name: name.to_string(),
        unique: false,
        fields: Vec::new(),
        kind: IndexKind::Fulltext,
        config,
    };
    let record = Record::State(StateRecord::Version(VersionState::new(
        collection,
        version,
        true,
        vec![
            index("by_title", Ipld::Map(table_of(1))),
            index("by_body", Ipld::Map(table_of(OBJECTS))),
        ],
        Vec::new(),
        None,
    )));
    match writer.record(&record) {
        Err(Error::StateRecordTooLarge {
            record,
            part,
            part_charge,
            charge,
            max,
        }) => {
            assert!(record.contains(&collection.to_string()), "{record}");
            assert!(record.contains(&version.to_string()), "{record}");
            assert_eq!(part, "the config of index `by_body`");
            assert!(
                part_charge > max && part_charge <= charge,
                "{part_charge} of {charge}"
            );
            assert_eq!(max, car::MAX_SECTION as u64);
        }
        other => panic!("expected the version to be refused by name, got {other:?}"),
    }

    let source = record_cid(b"source").expect("cid");
    let destination = record_cid(b"destination").expect("cid");
    let small = record_cid(b"small module").expect("cid");
    let large = record_cid(b"large module").expect("cid");
    let lens = |wasm, arguments| LensRef {
        wasm,
        inverse: false,
        arguments,
    };
    let record = Record::State(StateRecord::Lens(LensState::new(
        source,
        destination,
        vec![lens(small, table_of(1)), lens(large, table_of(OBJECTS))],
    )));
    match writer.record(&record) {
        Err(Error::StateRecordTooLarge {
            record,
            part,
            part_charge,
            charge,
            ..
        }) => {
            assert!(record.contains(&source.to_string()), "{record}");
            assert!(record.contains(&destination.to_string()), "{record}");
            assert_eq!(part, format!("the arguments of lens 1 (module {large})"));
            assert!(part_charge <= charge, "{part_charge} of {charge}");
        }
        other => panic!("expected the lens to be refused by name, got {other:?}"),
    }

    // The same lens with a table the budget admits is written.
    let record = Record::State(StateRecord::Lens(LensState::new(
        source,
        destination,
        vec![lens(large, table_of(18_000))],
    )));
    writer
        .record(&record)
        .expect("eighteen thousand objects fit");
}

#[test]
fn a_state_record_is_checked_without_a_writer_as_the_writer_answers_it() {
    use car::record::{LensRef, LensState};
    use car::{ArchiveWriter, Record, StateRecord, WriterOptions};

    let lens = |objects| {
        StateRecord::Lens(LensState::new(
            record_cid(b"source").expect("cid"),
            record_cid(b"destination").expect("cid"),
            vec![LensRef {
                wasm: record_cid(b"module").expect("cid"),
                inverse: false,
                arguments: table_of(objects),
            }],
        ))
    };
    let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
    writer.header(&header_record()).expect("header");
    for objects in [18_000, 25_000] {
        let checked = car::check_state(&lens(objects)).map_err(|error| error.to_string());
        let written = writer
            .record(&Record::State(lens(objects)))
            .map(|_| ())
            .map_err(|error| error.to_string());
        assert_eq!(checked, written, "{objects} objects");
    }
    assert!(
        matches!(
            car::check_state(&lens(25_000)),
            Err(Error::StateRecordTooLarge { .. })
        ),
        "the check names what to shrink"
    );
}

#[test]
fn a_collection_set_and_a_versions_relations_round_trip_and_read_absent() {
    use car::record::{CollectionSetRef, FieldTarget, RelationField, UncarriedField, VersionState};
    use car::StateRecord;

    let collection = record_cid(b"collection").expect("cid");
    let version = record_cid(b"version").expect("cid");
    let set = record_cid(b"set").expect("cid");
    let related = record_cid(b"related").expect("cid");
    let plain = VersionState::new(collection, version, true, Vec::new(), Vec::new(), None);
    let bytes = StateRecord::Version(plain.clone())
        .encode()
        .expect("encode");
    let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    // A file written before the keys existed holds neither, and reads as a
    // version with no set and no relation.
    assert!(!map.contains_key("collectionSet"), "{map:?}");
    assert!(!map.contains_key("relations"), "{map:?}");
    match StateRecord::decode(&bytes, "version") {
        Ok(StateRecord::Version(read)) => assert_eq!(read, plain),
        other => panic!("expected the version back, got {other:?}"),
    }

    // A circular version's record: the set it belongs to, its relative ID,
    // and both sides of a relation, one of which no field block carries.
    let circular = plain
        .with_collection_set(CollectionSetRef {
            id: set,
            relative_id: 1,
        })
        .with_field_order(vec![
            "_docID".to_string(),
            "host".to_string(),
            "hosts".to_string(),
            "walker".to_string(),
        ])
        .with_relations(vec![
            RelationField {
                name: "host".to_string(),
                relation_name: "hosts".to_string(),
                primary: false,
                uncarried: Some(UncarriedField {
                    id: String::new(),
                    target: FieldTarget::Relative {
                        relative_id: 0,
                        array: false,
                    },
                    crdt: 0,
                    custom_crdt: None,
                }),
            },
            RelationField {
                name: "hosts".to_string(),
                relation_name: "hosts".to_string(),
                primary: true,
                uncarried: None,
            },
            RelationField {
                name: "walker".to_string(),
                relation_name: "walkies".to_string(),
                primary: false,
                uncarried: Some(UncarriedField {
                    id: String::new(),
                    target: FieldTarget::Collection {
                        id: related,
                        array: true,
                    },
                    crdt: 1,
                    custom_crdt: None,
                }),
            },
        ]);
    let bytes = StateRecord::Version(circular.clone())
        .encode()
        .expect("encode");
    let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    let Some(Ipld::Map(read_set)) = map.get("collectionSet") else {
        panic!("a member writes the set it belongs to: {map:?}")
    };
    assert_eq!(read_set.get("relativeId"), Some(&Ipld::Integer(1)));
    assert_eq!(
        read_set.get("id"),
        Some(&Ipld::Bytes(set.to_bytes())),
        "the set is a CID byte string, as every record names one"
    );
    let Some(Ipld::List(relations)) = map.get("relations") else {
        panic!("a version with a relation writes them: {map:?}")
    };
    assert_eq!(relations.len(), 3);
    let Some(Ipld::List(order)) = map.get("fieldOrder") else {
        panic!("a version with relations states its field order: {map:?}")
    };
    assert_eq!(
        order.first(),
        Some(&Ipld::String("_docID".to_string())),
        "the record states the order the source keeps its fields in"
    );
    match StateRecord::decode(&bytes, "version") {
        Ok(StateRecord::Version(read)) => assert_eq!(read, circular),
        other => panic!("expected the version back, got {other:?}"),
    }

    // The format has the set map or no key at all, so an explicit `null` is
    // damage rather than a member with no set.
    let Ipld::Map(mut map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    map.insert("collectionSet".to_string(), Ipld::Null);
    let nulled = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("bytes");
    match StateRecord::decode(&nulled, "version") {
        Err(Error::Cbor(_)) => {}
        other => panic!("expected a null set to be refused, got {other:?}"),
    }
}

/// The keys inside a relation's target and uncarried shape, at the wire: the
/// format names them in lower camel case throughout (`defra.backup.car.format.state`),
/// and `serde`'s container-level `rename_all` on an enum renames its *variants*
/// only, not the fields of a struct variant. `tools/go-convert` writes these
/// inner keys, so a name the two sides disagree on is a file one side writes
/// and the other refuses.
#[test]
fn a_targets_and_uncarried_fields_inner_keys_are_lower_camel_case() {
    use car::record::{FieldTarget, RelationField, UncarriedField, VersionState};
    use car::StateRecord;

    let collection = record_cid(b"collection").expect("cid");
    let version = record_cid(b"version").expect("cid");
    let related = record_cid(b"related").expect("cid");
    let plain = VersionState::new(collection, version, true, Vec::new(), Vec::new(), None);
    // One of each target variant, and a custom CRDT beside its code.
    let version = plain.with_relations(vec![
        RelationField {
            name: "kind".to_string(),
            relation_name: "a".to_string(),
            primary: false,
            uncarried: Some(UncarriedField {
                id: String::new(),
                target: FieldTarget::Kind(26),
                crdt: 1,
                custom_crdt: None,
            }),
        },
        RelationField {
            name: "collection".to_string(),
            relation_name: "b".to_string(),
            primary: false,
            uncarried: Some(UncarriedField {
                id: String::new(),
                target: FieldTarget::Collection {
                    id: related,
                    array: true,
                },
                crdt: 0,
                custom_crdt: None,
            }),
        },
        RelationField {
            name: "relative".to_string(),
            relation_name: "c".to_string(),
            primary: false,
            uncarried: Some(UncarriedField {
                id: "7".to_string(),
                target: FieldTarget::Relative {
                    relative_id: -2,
                    array: false,
                },
                crdt: 0,
                custom_crdt: None,
            }),
        },
        RelationField {
            name: "this".to_string(),
            relation_name: "d".to_string(),
            primary: false,
            uncarried: Some(UncarriedField {
                id: String::new(),
                target: FieldTarget::This { array: false },
                crdt: 8,
                custom_crdt: Some("my_crdt".to_string()),
            }),
        },
    ]);
    let bytes = StateRecord::Version(version.clone())
        .encode()
        .expect("encode");
    let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    let Some(Ipld::List(relations)) = map.get("relations") else {
        panic!("a version with a relation writes them: {map:?}")
    };
    let inner = |index: usize| -> &ipld_core::ipld::Ipld {
        let Ipld::Map(field) = &relations[index] else {
            panic!("a relation is a map: {:?}", relations[index])
        };
        let Some(Ipld::Map(uncarried)) = field.get("uncarried") else {
            panic!("an uncarried field is a map: {field:?}")
        };
        &uncarried["target"]
    };

    // A scalar carries only its numeric kind.
    assert_eq!(
        inner(0),
        &Ipld::Map([("kind".to_string(), Ipld::Integer(26))].into())
    );
    // A relation to another collection: its ID as bytes and whether it is an
    // array, both lower camel case.
    let Ipld::Map(collection) = inner(1) else {
        panic!("a collection target is a map")
    };
    let Some(Ipld::Map(collection)) = collection.get("collection") else {
        panic!("the variant key is `collection`: {collection:?}")
    };
    assert_eq!(collection.get("id"), Some(&Ipld::Bytes(related.to_bytes())));
    assert_eq!(collection.get("array"), Some(&Ipld::Bool(true)));
    assert_eq!(
        collection.len(),
        2,
        "a target's inner map names only its own fields: {collection:?}"
    );
    // A relation to a set member: `relativeId`, not `relative_id`.
    let Ipld::Map(relative) = inner(2) else {
        panic!("a relative target is a map")
    };
    let Some(Ipld::Map(relative)) = relative.get("relative") else {
        panic!("the variant key is `relative`: {relative:?}")
    };
    assert_eq!(
        relative.get("relativeId"),
        Some(&Ipld::Integer(-2)),
        "the spec, the Lean model and `tools/go-convert` all name it `relativeId`: {relative:?}"
    );
    assert_eq!(relative.get("array"), Some(&Ipld::Bool(false)));
    // A relation to the collection itself carries only its array bit.
    assert_eq!(
        inner(3),
        &Ipld::Map(
            [(
                "this".to_string(),
                Ipld::Map([("array".to_string(), Ipld::Bool(false))].into())
            )]
            .into()
        )
    );
    // The custom CRDT's name sits beside its code, as `customCrdt`.
    let Ipld::Map(field) = &relations[3] else {
        panic!("a relation is a map")
    };
    let Some(Ipld::Map(uncarried)) = field.get("uncarried") else {
        panic!("an uncarried field is a map: {field:?}")
    };
    assert_eq!(
        uncarried.get("customCrdt"),
        Some(&Ipld::String("my_crdt".to_string()))
    );
    assert_eq!(uncarried.get("crdt"), Some(&Ipld::Integer(8)));
    // A field a patch numbered carries the ID the source describes it under.
    let Ipld::Map(field) = &relations[2] else {
        panic!("a relation is a map")
    };
    let Some(Ipld::Map(uncarried)) = field.get("uncarried") else {
        panic!("an uncarried field is a map: {field:?}")
    };
    assert_eq!(uncarried.get("id"), Some(&Ipld::String("7".to_string())));

    match StateRecord::decode(&bytes, "version") {
        Ok(StateRecord::Version(read)) => assert_eq!(read, version),
        other => panic!("expected the version back, got {other:?}"),
    }
}

/// An explicit `null` under a key the format writes only for a value is damage,
/// not an absent value: a file that holds `null` is one nobody wrote. This
/// covers the keys inside a relation's shape, which a reader would otherwise
/// take for "no name" and read the field's code as a native CRDT's.
#[test]
fn a_null_custom_crdt_or_field_id_is_refused() {
    use car::record::{FieldTarget, RelationField, UncarriedField, VersionState};
    use car::StateRecord;

    let collection = record_cid(b"collection").expect("cid");
    let version = record_cid(b"version").expect("cid");
    let plain = VersionState::new(collection, version, true, Vec::new(), Vec::new(), None);
    let one = plain.with_relations(vec![RelationField {
        name: "host".to_string(),
        relation_name: "hosts".to_string(),
        primary: false,
        uncarried: Some(UncarriedField {
            id: "7".to_string(),
            target: FieldTarget::Kind(1),
            crdt: 8,
            custom_crdt: Some("my_crdt".to_string()),
        }),
    }]);
    let bytes = StateRecord::Version(one).encode().expect("encode");
    let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    let Ipld::List(relations) = map["relations"].clone() else {
        panic!("a version with a relation writes them: {map:?}")
    };
    // Each key of the shape, one at a time: `customCrdt` and `id` beside the
    // whole `uncarried` map, and `relations` and `fieldOrder` around it.
    let Ipld::Map(relation) = relations[0].clone() else {
        panic!("a relation is a map")
    };
    for (key, value) in [
        ("customCrdt", Ipld::Null),
        ("id", Ipld::Null),
        ("target", Ipld::Null),
        ("crdt", Ipld::Null),
    ] {
        let mut uncarried = match &relation["uncarried"] {
            Ipld::Map(map) => map.clone(),
            other => panic!("an uncarried field is a map: {other:?}"),
        };
        uncarried.insert(key.to_string(), value);
        let mut relation = relation.clone();
        relation.insert("uncarried".to_string(), Ipld::Map(uncarried));
        let mut map = map.clone();
        map.insert(
            "relations".to_string(),
            Ipld::List(vec![Ipld::Map(relation)]),
        );
        let nulled = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("bytes");
        match StateRecord::decode(&nulled, "version") {
            Err(Error::Cbor(_)) => {}
            other => panic!("expected a null {key} to be refused, got {other:?}"),
        }
    }
    // The whole shape, and the two keys around it.
    for key in ["uncarried", "relations", "fieldOrder", "vectorEmbeddings"] {
        let mut map = map.clone();
        if key == "uncarried" {
            let mut relation = relation.clone();
            relation.insert(key.to_string(), Ipld::Null);
            map.insert(
                "relations".to_string(),
                Ipld::List(vec![Ipld::Map(relation)]),
            );
        } else {
            map.insert(key.to_string(), Ipld::Null);
        }
        let nulled = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("bytes");
        match StateRecord::decode(&nulled, "version") {
            Err(Error::Cbor(_)) => {}
            other => panic!("expected a null {key} to be refused, got {other:?}"),
        }
    }
}

#[test]
fn version_metadata_round_trips_and_reads_absent() {
    use car::record::{FieldMetadata, VectorEmbeddingState, VersionState};
    use car::StateRecord;

    let collection = record_cid(b"collection").expect("cid");
    let version = record_cid(b"version").expect("cid");
    let plain = VersionState::new(collection, version, true, Vec::new(), Vec::new(), None);
    let bytes = StateRecord::Version(plain.clone())
        .encode()
        .expect("encode");
    let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    for key in [
        "materialized",
        "embeddedOnly",
        "fieldMetadata",
        "vectorEmbeddings",
    ] {
        assert!(
            !map.contains_key(key),
            "an older record has no {key}: {map:?}"
        );
    }
    match StateRecord::decode(&bytes, "version") {
        Ok(StateRecord::Version(read)) => assert_eq!(read, plain),
        other => panic!("expected the version back, got {other:?}"),
    }

    let full = plain
        .with_materialized(true)
        .with_embedded_only(true)
        .with_field_metadata(vec![
            FieldMetadata {
                name: "name".to_string(),
                default_value: Some("\"Bob\"".to_string()),
                size: 0,
            },
            FieldMetadata {
                name: "tags".to_string(),
                default_value: None,
                size: 3,
            },
        ])
        .with_vector_embeddings(vec![VectorEmbeddingState {
            field_name: "name_v".to_string(),
            fields: vec!["name".to_string()],
            model: "m".to_string(),
            provider: "openai".to_string(),
            template: String::new(),
            url: "http://embed".to_string(),
            max_tokens: Some(100),
        }]);
    let bytes = StateRecord::Version(full.clone()).encode().expect("encode");
    let Ipld::Map(map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    assert_eq!(map.get("materialized"), Some(&Ipld::Bool(true)));
    assert_eq!(map.get("embeddedOnly"), Some(&Ipld::Bool(true)));
    let Some(Ipld::List(fields)) = map.get("fieldMetadata") else {
        panic!("a version with field metadata writes them: {map:?}")
    };
    assert_eq!(fields.len(), 2);
    let Some(Ipld::Map(first)) = fields.first() else {
        panic!("field metadata is a map")
    };
    assert_eq!(
        first.get("defaultValue"),
        Some(&Ipld::String("\"Bob\"".to_string()))
    );
    assert!(!first.contains_key("size"));
    let Some(Ipld::Map(second)) = fields.get(1) else {
        panic!("field metadata is a map")
    };
    assert_eq!(second.get("size"), Some(&Ipld::Integer(3)));
    let Some(Ipld::List(embeddings)) = map.get("vectorEmbeddings") else {
        panic!("a version with embeddings writes them: {map:?}")
    };
    let Some(Ipld::Map(embedding)) = embeddings.first() else {
        panic!("an embedding is a map")
    };
    assert_eq!(
        embedding.get("fieldName"),
        Some(&Ipld::String("name_v".to_string()))
    );
    assert_eq!(embedding.get("maxTokens"), Some(&Ipld::Integer(100)));
    let mut invalid = map.clone();
    let mut nulled_embedding = embedding.clone();
    nulled_embedding.insert("maxTokens".into(), Ipld::Null);
    invalid.insert(
        "vectorEmbeddings".into(),
        Ipld::List(vec![Ipld::Map(nulled_embedding)]),
    );
    let invalid = serde_ipld_dagcbor::to_vec(&Ipld::Map(invalid)).unwrap();
    assert!(matches!(
        StateRecord::decode(&invalid, "version"),
        Err(Error::Cbor(_))
    ));
    match StateRecord::decode(&bytes, "version") {
        Ok(StateRecord::Version(read)) => assert_eq!(read, full),
        other => panic!("expected the version back, got {other:?}"),
    }

    let Ipld::Map(mut map) = serde_ipld_dagcbor::from_slice::<Ipld>(&bytes).expect("ipld") else {
        panic!("a state record is a map")
    };
    let mut first = match &fields[0] {
        Ipld::Map(field) => field.clone(),
        _ => panic!("field metadata is a map"),
    };
    first.insert("defaultValue".to_string(), Ipld::Null);
    map.insert(
        "fieldMetadata".to_string(),
        Ipld::List(vec![Ipld::Map(first)]),
    );
    let nulled = serde_ipld_dagcbor::to_vec(&Ipld::Map(map)).expect("bytes");
    match StateRecord::decode(&nulled, "version") {
        Err(Error::Cbor(_)) => {}
        other => panic!("expected a null default value to be refused, got {other:?}"),
    }
}
