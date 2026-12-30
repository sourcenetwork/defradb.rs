//! Damaged files, in every way the spec names, and the memory bound.

mod support;

use car::{
    record_cid, ArchiveReader, ArchiveWriter, Error, FrameReader, HeaderRecord, ReaderOptions,
    Record, TrailerDigest, WriterOptions, MAX_FRAME, MAX_SECTION,
};
use cid::Cid;
use ipld_core::ipld::Ipld;
use sha2::Digest;
use support::{build, header_record, read_all, section, Tail};

/// A block and its CID.
fn block(bytes: &[u8]) -> (Cid, Vec<u8>) {
    (record_cid(bytes).expect("cid"), bytes.to_vec())
}

#[test]
fn a_flipped_byte_in_a_block_is_a_cid_mismatch() {
    let (first_cid, first) = block(b"the first block");
    let (second_cid, second) = block(b"the second block");
    // The second section names the second block's CID but holds other bytes.
    let mut wrong = second.clone();
    wrong[0] ^= 0x01;
    let file = build(
        &header_record(),
        &[(first_cid, first), (second_cid, wrong)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::BlockCidMismatch(cid)) => assert_eq!(cid, second_cid),
        other => panic!("expected a CID mismatch, got {other:?}"),
    }
}

#[test]
fn a_flipped_byte_in_a_frame_is_a_corrupt_frame() {
    let blocks: Vec<Vec<u8>> = (0..20u8).map(|i| vec![i; 100]).collect();
    let sections: Vec<(Cid, Vec<u8>)> = blocks
        .iter()
        .map(|block| (record_cid(block).expect("cid"), block.clone()))
        .collect();
    let file = build(&header_record(), &sections, None, 400, Tail::SeekTable);
    let slices = support::frame_slices(&file);
    assert!(slices.len() > 3);

    for (index, (start, end)) in slices.iter().enumerate() {
        for position in [*start + 8, (start + end) / 2, end - 1] {
            if position <= *start || position >= *end {
                continue;
            }
            let mut damaged = file.clone();
            damaged[position] ^= 0x40;
            match read_all(&damaged) {
                Err(Error::CorruptFrame(frame)) => assert_eq!(frame, index),
                other => panic!("frame {index} byte {position}: got {other:?}"),
            }
        }
    }
}

#[test]
fn a_file_that_stops_before_its_trailer_is_truncated() {
    let sections: Vec<(Cid, Vec<u8>)> = (0..12u8).map(|i| block(&[i; 150])).collect();
    let file = build(&header_record(), &sections, None, 400, Tail::SeekTable);
    let slices = support::frame_slices(&file);
    // The header frame, then one body frame: no trailer, no seek table.
    assert!(slices.len() > 2);
    let cut = slices[1].1;
    match read_all(&file[..cut]) {
        Err(Error::Truncated) => {}
        other => panic!("expected a truncated backup, got {other:?}"),
    }
}

#[test]
fn a_file_cut_inside_a_frame_is_refused() {
    let file = build(
        &header_record(),
        &[block(b"one block")],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    let slices = support::frame_slices(&file);
    let (start, end) = slices[0];
    // Cut after the frame's header, where the decoder has taken bytes but
    // written no bytes yet.
    let cut = start + 6;
    assert!(cut < end);
    match read_all(&file[..cut]) {
        Err(Error::Truncated) => {}
        other => panic!("expected a truncated backup, got {other:?}"),
    }
}

#[test]
fn an_archive_without_its_seek_table_is_refused() {
    let file = build(
        &header_record(),
        &[block(b"one block")],
        None,
        1 << 20,
        Tail::Nothing,
    );
    match read_all(&file) {
        Err(Error::MissingSeekTable) => {}
        other => panic!("expected a missing seek table, got {other:?}"),
    }
}

#[test]
fn a_file_cut_inside_its_seek_table_is_missing_its_table() {
    let file = build(
        &header_record(),
        &[block(b"one block")],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    for cut in 1..car::seek_table::FOOTER_LEN + car::seek_table::SKIPPABLE_HEADER_LEN {
        let end = file.len() - cut;
        match read_all(&file[..end]) {
            Err(Error::MissingSeekTable) => {}
            other => panic!("cut {cut} bytes short: got {other:?}"),
        }
    }
}

#[test]
fn bytes_after_a_complete_seek_table_are_refused() {
    let mut file = build(
        &header_record(),
        &[block(b"one block")],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    file.extend_from_slice(b"trailing");
    match read_all(&file) {
        Err(Error::SeekTableMismatch) => {}
        other => panic!("expected trailing bytes to be refused, got {other:?}"),
    }
}

#[test]
fn a_seek_table_header_naming_another_length_is_refused_at_once() {
    let file = build(
        &header_record(),
        &[block(b"one block")],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    let start = support::frames_end(&file);
    let mut damaged = file.clone();
    // A skippable frame claiming four gigabytes of payload.
    damaged[start + 4..start + 8].copy_from_slice(&u32::MAX.to_le_bytes());

    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&damaged[..start + 8]).expect("feed");
    let mut error = None;
    while error.is_none() {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(failure) => error = Some(failure),
        }
    }
    match error {
        Some(Error::SeekTable(_)) => {}
        other => panic!("expected a bad table length, got {other:?}"),
    }
    // The reader holds the file's own bytes, the header it keeps and the event
    // queue's few slots, not the four gigabytes it claimed.
    let header = reader.header().expect("the header was read");
    let kept = header
        .collections
        .iter()
        .map(String::capacity)
        .sum::<usize>()
        + header.collections.capacity() * std::mem::size_of::<String>()
        + header.node.capacity()
        + header.parents.capacity() * std::mem::size_of::<cid::Cid>();
    let slots = 8 * std::mem::size_of::<(car::Event, usize)>();
    assert!(reader.buffered_len() <= start + 8 + kept + slots);
}

#[test]
fn a_section_larger_than_the_frame_target_is_its_own_frame() {
    let big = vec![7u8; 4096];
    let small = vec![8u8; 16];
    let target = 256;
    let file = support::archive(&[big.clone(), small.clone()], target);

    // The big section is a frame of its own, and it is not mixed into the frame
    // before it: a writer that skipped its pre-flush guard would still give one
    // frame over the target, so the frame is matched to the bytes it holds.
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    reader.end();
    while reader.next_event().expect("event").is_some() {}
    let table = reader.seek_table().expect("table");
    let entries = table.entries();

    // The big block's whole section: its length's varint, its CID, its bytes.
    let cid_len = record_cid(big.as_slice()).expect("cid").encoded_len();
    let mut big_section = Vec::new();
    car::encode_varint((cid_len + big.len()) as u64, &mut big_section);
    big_section.extend_from_slice(&record_cid(big.as_slice()).expect("cid").to_bytes());
    big_section.extend_from_slice(&big);

    let mut frames = FrameReader::new(ReaderOptions::default().max_frame).expect("frame reader");
    frames.feed(&file).expect("feed");
    frames.end();
    let mut frame = 0;
    let mut alone = None;
    while let Some((bytes, _)) = frames.next_frame().expect("frame") {
        if bytes == big_section {
            alone = Some(frame);
        }
        frame += 1;
    }
    let alone = alone.expect("one frame holds the big section by itself");
    assert_eq!(
        entries[alone].uncompressed as usize,
        big_section.len(),
        "the frame is the big section and nothing else"
    );
    assert_eq!(
        support::blocks_of(&read_all(&file).expect("read")),
        vec![big, small]
    );
}

#[test]
fn a_writers_buffer_never_holds_more_than_one_frame() {
    let target = 1024;
    let largest = 3 * 1024;
    let mut writer = ArchiveWriter::new(WriterOptions {
        frame_target: target,
        ..WriterOptions::default()
    })
    .expect("writer");
    let mut chunks = writer.header(&header_record()).expect("header");

    for round in 0..200usize {
        let len = (round % 7) * 40 + 1;
        let bytes = vec![round as u8; len];
        let cid = record_cid(&bytes).expect("cid");
        chunks.extend(writer.block(&cid, &bytes).expect("block"));
        assert!(
            writer.buffered_len() <= target + len,
            "round {round}: {} bytes buffered",
            writer.buffered_len()
        );
    }

    let bytes = vec![0xABu8; largest];
    let cid = record_cid(&bytes).expect("cid");
    chunks.extend(writer.block(&cid, &bytes).expect("big block"));
    assert!(
        writer.buffered_len() <= target + largest,
        "{} bytes buffered after the big block",
        writer.buffered_len()
    );
    let finish = writer.finish().expect("finish");
    chunks.extend(finish.chunks);
    assert!(read_all(&chunks.concat()).is_ok());
}

#[test]
fn a_writer_refuses_a_section_over_its_maximum() {
    let mut writer = ArchiveWriter::new(WriterOptions {
        max_section: 1024,
        ..WriterOptions::default()
    })
    .expect("writer");
    writer.header(&header_record()).expect("header");
    let bytes = vec![1u8; 2048];
    let cid = record_cid(&bytes).expect("cid");
    match writer.block(&cid, &bytes) {
        Err(Error::SectionTooLong { length, max }) => {
            assert_eq!(max, 1024);
            assert_eq!(length as usize, cid.encoded_len() + bytes.len());
        }
        other => panic!("expected a section too long, got {other:?}"),
    }
}

#[test]
fn a_reader_refuses_a_section_over_its_maximum() {
    let bytes = vec![2u8; 4096];
    let file = support::archive(&[bytes], 1 << 20);
    let mut reader = ArchiveReader::new(ReaderOptions {
        max_section: 1024,
        ..ReaderOptions::default()
    })
    .expect("reader");
    reader.feed(&file).expect("feed");
    reader.end();
    let mut error = None;
    while error.is_none() {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(failure) => error = Some(failure),
        }
    }
    match error {
        Some(Error::SectionTooLong { max, .. }) => assert_eq!(max, 1024),
        other => panic!("expected a section too long, got {other:?}"),
    }
}

#[test]
fn a_reader_refuses_a_frame_over_its_maximum() {
    // Highly compressible bytes in a frame of their own, after the header's:
    // a frame far smaller on the wire than what it decompresses to.
    let bytes = vec![0u8; 256 << 10];
    let file = support::archive(&[bytes], 256);
    let mut reader = ArchiveReader::new(ReaderOptions {
        max_frame: 64 << 10,
        ..ReaderOptions::default()
    })
    .expect("reader");
    reader.feed(&file).expect("feed");
    reader.end();
    let mut error = None;
    while error.is_none() {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(failure) => error = Some(failure),
        }
    }
    match error {
        Some(Error::FrameTooLarge(1)) => {}
        other => panic!("expected a frame too large, got {other:?}"),
    }
}

#[test]
fn a_trailer_that_does_not_match_is_refused() {
    let (cid, bytes) = block(b"one block");
    let good = build(
        &header_record(),
        &[(cid, bytes.clone())],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    assert!(read_all(&good).is_ok());

    // A trailer naming another block count.
    let digest = {
        let mut digest = TrailerDigest::new();
        let header_bytes = header_record().encode().expect("header");
        digest.section(&record_cid(&header_bytes).expect("cid"), header_bytes.len());
        digest.section(&cid, bytes.len());
        digest
    };
    let mut wrong = digest.trailer();
    wrong.blocks += 1;
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        Some(wrong),
        1 << 20,
        Tail::SeekTable,
    );
    match read_all(&file) {
        Err(Error::TrailerMismatch) => {}
        other => panic!("expected a trailer mismatch, got {other:?}"),
    }
}

#[test]
fn an_unknown_major_version_is_refused() {
    let mut header = header_record();
    header.major = 99;
    let file = build(&header, &[], None, 1 << 20, Tail::SeekTable);
    match read_all(&file) {
        Err(Error::UnsupportedVersion(99)) => {}
        other => panic!("expected an unknown version, got {other:?}"),
    }
}

#[test]
fn a_major_three_header_with_a_deep_extension_is_refused_for_its_version() {
    // A major this codec does not read may allow what this decoder cannot
    // follow: the extension here nests past the nesting budget. Classifying the
    // fields first would answer a depth refusal, so the version has to be read
    // before them, and it is read by scanning the map's keys.
    let mut bytes = vec![0xa3];
    bytes.push(0x64);
    bytes.extend_from_slice(b"$dbk");
    bytes.push(0x66);
    bytes.extend_from_slice(b"header");
    bytes.push(0x65);
    bytes.extend_from_slice(b"major");
    bytes.push(0x03);
    bytes.push(0x69);
    bytes.extend_from_slice(b"extension");
    bytes.extend(std::iter::repeat_n(0x81u8, 130));
    bytes.push(0x01);
    let cid = record_cid(&bytes).expect("cid");
    let car_header = car::CarHeader::new(cid).encode().expect("car header");
    let stream = [section(&car_header), section(&support::cided(&cid, &bytes))].concat();
    let file = support::framed(&[stream], 1 << 20);
    match read_all(&file) {
        Err(Error::UnsupportedVersion(3)) => {}
        other => panic!("expected the version refusal, got {other:?}"),
    }
}

#[test]
fn a_major_three_header_is_refused_before_the_rest_is_read() {
    // A header of a major this codec does not know, carrying only its version:
    // a v1-shaped decode would fail on the missing fields first.
    let (cid, bytes) = headered(&[("$dbk", "header")], &[("major", 3u64), ("minor", 0u64)]);
    let car_header = car::CarHeader::new(cid).encode().expect("car header");
    let stream = [section(&car_header), section(&support::cided(&cid, &bytes))].concat();
    let file = support::framed(&[stream], 1 << 20);
    match read_all(&file) {
        Err(Error::UnsupportedVersion(3)) => {}
        other => panic!("expected an unsupported version, got {other:?}"),
    }
}

/// A CBOR map of text and unsigned-integer pairs.
fn headered(text: &[(&str, &str)], numbers: &[(&str, u64)]) -> (Cid, Vec<u8>) {
    let mut bytes = vec![0xa0 | (text.len() + numbers.len()) as u8];
    for (key, value) in text {
        bytes.push(0x60 | key.len() as u8);
        bytes.extend_from_slice(key.as_bytes());
        bytes.push(0x60 | value.len() as u8);
        bytes.extend_from_slice(value.as_bytes());
    }
    for (key, value) in numbers {
        // Canonical DAG-CBOR orders keys by length then bytes, so the caller
        // passes text first only when it sorts first.
        bytes.push(0x60 | key.len() as u8);
        bytes.extend_from_slice(key.as_bytes());
        bytes.push(*value as u8);
    }
    (record_cid(&bytes).expect("cid"), bytes)
}

#[test]
fn the_reserved_descriptor_bit_names_its_frame() {
    let blocks: Vec<(Cid, Vec<u8>)> = (0..4u8).map(|i| block(&[i; 400])).collect();
    let file = build(&header_record(), &blocks, None, 400, Tail::SeekTable);
    let slices = support::frame_slices(&file);
    assert!(slices.len() > 2, "the file needs a second frame");

    let (start, _) = slices[1];
    let mut damaged = file.clone();
    damaged[start + 4] |= 0x08;
    match read_all(&damaged) {
        Err(Error::CorruptFrame(1)) => {}
        other => panic!("expected frame 1 to be corrupt, got {other:?}"),
    }
}

#[test]
fn a_non_minimal_varint_is_refused() {
    // 36 written as [0xa4, 0x00]: the trailing zero adds nothing.
    match car::decode_varint(&[0xa4, 0x00]) {
        Err(Error::VarintNotMinimal) => {}
        other => panic!("expected a non-minimal varint, got {other:?}"),
    }
    let mut minimal = Vec::new();
    car::encode_varint(36, &mut minimal);
    assert_eq!(minimal, vec![0x24]);
    let (value, rest) = car::decode_varint(&minimal)
        .expect("decode")
        .expect("a varint");
    assert_eq!(value, 36);
    assert!(rest.is_empty());
    assert!(matches!(
        car::decode_varint(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02]),
        Err(Error::VarintOverflow)
    ));
    assert_eq!(car::decode_varint(&[0x80]).expect("decode"), None);
}

#[test]
fn a_section_shorter_than_its_cid_is_refused() {
    let mut sections = car::SectionReader::new(1 << 20);
    sections.push(section(&[0x01, 0x71]));
    match sections.next_section() {
        Err(Error::SectionShorterThanCid { length }) => assert_eq!(length, 2),
        other => panic!("expected a section shorter than its CID, got {other:?}"),
    }
}

#[test]
fn a_section_that_is_not_a_cid_is_refused() {
    // A CIDv0's bytes: version 0 is the first field, which a backup never writes.
    let mut sections = car::SectionReader::new(1 << 20);
    sections.push(section(&[0x12, 0x20, 0x00]));
    match sections.next_section() {
        Err(Error::InvalidCid) => {}
        other => panic!("expected an invalid CID, got {other:?}"),
    }

    // A digest length past the multihash maximum.
    let mut sections = car::SectionReader::new(1 << 20);
    sections.push(section(&[0x01, 0x71, 0x12, 0x41, 0x00]));
    match sections.next_section() {
        Err(Error::InvalidCid) => {}
        other => panic!("expected an invalid CID, got {other:?}"),
    }

    // A non-minimal varint inside the CID.
    let mut sections = car::SectionReader::new(1 << 20);
    sections.push(section(&[0x81, 0x00, 0x71, 0x12, 0x20]));
    match sections.next_section() {
        Err(Error::InvalidCid) => {}
        other => panic!("expected an invalid CID, got {other:?}"),
    }
}

#[test]
fn the_first_section_must_be_the_root() {
    let (cid, bytes) = block(b"a block");
    let good = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    assert!(read_all(&good).is_ok());

    // The same stream with a CAR header naming another root: the first section
    // is no longer the block that root names.
    let whole = support::car_stream(&good);
    let (header_len, after) = car::decode_varint(&whole)
        .expect("varint")
        .expect("a varint");
    let first_section = &whole[whole.len() - after.len() + header_len as usize..];
    let other = record_cid(b"not the header").expect("cid");
    let car_header = car::CarHeader::new(other).encode().expect("car header");
    let mut stream = section(&car_header);
    stream.extend_from_slice(first_section);
    match read_all(&support::framed(&[stream], 1 << 20)) {
        Err(Error::HeaderRootMismatch) => {}
        other => panic!("expected a root mismatch, got {other:?}"),
    }
}

#[test]
fn a_file_that_does_not_start_with_a_backup_header_is_not_a_backup() {
    // An older JSON backup, which is not zstd at all.
    match read_all(br#"{"name":"Book","docs":[]}"#) {
        Err(Error::JsonBackup) => {}
        other => panic!("expected a JSON backup refusal, got {other:?}"),
    }

    // An empty file.
    match read_all(b"") {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }

    // A plain CAR, whose first four bytes are a section length.
    let (cid, bytes) = block(b"an ordinary car block");
    match read_all(&section(&support::cided(&cid, &bytes))) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }

    // A zstd file of some other kind of data, which a backup never holds.
    let compressed = zstd::bulk::compress(br#"{"name":"Book"}"#, 3).expect("compress");
    match read_all(&compressed) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }

    // A zstd file holding an ordinary CAR, whose first section is a block.
    let (cid, bytes) = block(b"an ordinary car block");
    let stream = section(&support::cided(&cid, &bytes));
    match read_all(&support::framed(&[stream], 1 << 20)) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

/// A foreign CARv1: a real CAR header (one tag-42 root, or the roots given),
/// then the body sections, framed the way a zstd'd file arrives.
fn foreign_car(roots: Vec<Cid>, body: Vec<Vec<u8>>) -> Vec<u8> {
    let mut stream = section(&support::car_header(roots));
    for item in body {
        stream.extend_from_slice(&item);
    }
    support::framed(&[stream], 1 << 20)
}

#[test]
fn a_foreign_file_before_its_header_is_not_a_backup() {
    // A go-car CAR, header and checksummed frames included: its first body
    // section is a raw block, whose CID is not the DAG-CBOR one a backup block
    // has. It reaches the header check, not the CAR header's decode.
    let raw = cid::Cid::new_v1(
        0x55,
        cid::multihash::Multihash::wrap(0x12, &[7u8; 32]).expect("multihash"),
    );
    let block = section(&support::cided(&raw, b"raw block bytes"));
    let file = foreign_car(vec![raw], vec![block]);
    match read_all(&file) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }

    // A first section whose bytes read as a backup header but whose CID is not
    // the shape a backup block has: a dag-pb CID over the header record's bytes.
    let header_bytes = header_record().encode().expect("header");
    let hash = cid::multihash::Multihash::wrap(0x12, &sha2::Sha256::digest(&header_bytes))
        .expect("multihash");
    let other = cid::Cid::new_v1(0x70, hash);
    let block = section(&support::cided(&other, &header_bytes));
    let file = foreign_car(vec![other], vec![block]);
    match read_all(&file) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }

    // A short JSON document compressed the way the zstd tool does, checksum
    // included: it decompresses to JSON, whose first non-whitespace bytes are
    // not a CAR header, so it is not a backup.
    match read_all(&support::zstd_frame(br#"{"a":1}"#)) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }

    // A checksummed zstd frame over the frame bound, as the first and only
    // frame: the frame's declared size refuses it, and the file is not a
    // backup rather than a damaged one.
    let big = vec![0u8; (1 << 20) + 1];
    let compressed = support::zstd_frame(&big);
    let mut reader = ArchiveReader::new(ReaderOptions {
        max_frame: 1 << 20,
        ..ReaderOptions::default()
    })
    .expect("reader");
    reader.feed(&compressed).expect("feed");
    reader.end();
    let mut error = None;
    while error.is_none() {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(failure) => error = Some(failure),
        }
    }
    match error {
        Some(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

#[test]
fn a_zstd_ipfs_export_is_not_a_backup() {
    // `ipfs dag export | zstd`: a CARv1 whose single root and first block are
    // CIDv0 dag-pb, the most common CAR in the wild.
    let block = b"\x0a\x02\x08\x01";
    let root = support::cidv0(block);
    let mut body = root.to_bytes();
    body.extend_from_slice(block);
    let file = foreign_car(vec![root], vec![section(&body)]);
    match read_all(&file) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

#[test]
fn a_zstd_car_with_two_or_no_roots_is_not_a_backup() {
    let (first, second) = (
        record_cid(b"first").expect("cid"),
        record_cid(b"second").expect("cid"),
    );
    for roots in [vec![first, second], Vec::new()] {
        let mut body = first.to_bytes();
        body.extend_from_slice(b"first");
        let file = foreign_car(roots.clone(), vec![section(&body)]);
        match read_all(&file) {
            Err(Error::NotABackup) => {}
            other => panic!(
                "{} roots: expected not-a-backup, got {other:?}",
                roots.len()
            ),
        }
    }
}

#[test]
fn a_zstd_car_v2_header_is_not_a_backup() {
    // A CARv2 file starts with a version-2 header; a backup never does.
    let root = record_cid(b"root").expect("cid");
    let mut stream = section(&support::car_header_version(2, vec![root]));
    let mut body = root.to_bytes();
    body.extend_from_slice(b"root");
    stream.extend_from_slice(&section(&body));
    match read_all(&support::framed(&[stream], 1 << 20)) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

#[test]
fn a_zstd_car_whose_first_section_is_too_short_for_a_cid_is_not_a_backup() {
    let root = record_cid(b"root").expect("cid");
    let stream = [section(&support::car_header(vec![root])), section(&[])].concat();
    match read_all(&support::framed(&[stream], 1 << 20)) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

#[test]
fn a_file_shorter_than_a_frame_header_is_not_a_backup() {
    // A file of one to three bytes never reaches a frame's magic, and saying
    // "truncated" would claim it was a backup cut short.
    for file in [
        b"abc".as_slice(),
        b" ".as_slice(),
        b"  abc".as_slice(),
        b"\x0c{\"a\":1}".as_slice(),
    ] {
        match read_all(file) {
            Err(Error::NotABackup) => {}
            other => panic!("{} bytes: expected not-a-backup, got {other:?}", file.len()),
        }
    }

    // A JSON backup of a few bytes, or whitespace before it, is still JSON:
    // its first non-whitespace byte is an object or array open.
    for file in [
        b"{}".as_slice(),
        b"[]".as_slice(),
        b" \t\r\n{\"a\":1}".as_slice(),
    ] {
        match read_all(file) {
            Err(Error::JsonBackup) => {}
            other => panic!(
                "{} bytes: expected a JSON backup refusal, got {other:?}",
                file.len()
            ),
        }
    }

    // A skippable frame's header and nothing else: a seek table no backup
    // wrote.
    let mut truncated = car::seek_table::SKIPPABLE_MAGIC.to_le_bytes().to_vec();
    truncated.extend_from_slice(&9u32.to_le_bytes());
    match read_all(&truncated) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }

    // A whole skippable frame whose footer is not a seek table: the table
    // reader refuses it, and the file, having no backup header, is not a
    // backup rather than a damaged one.
    let mut table = car::seek_table::SKIPPABLE_MAGIC.to_le_bytes().to_vec();
    table.extend_from_slice(&9u32.to_le_bytes());
    table.push(0);
    table.extend_from_slice(&[0, 0, 0, 0]);
    table.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
    match read_all(&table) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

#[test]
fn a_header_whose_bytes_changed_is_a_cid_mismatch_before_its_fields_are_read() {
    // The header record's bytes changed under the CID the CAR root names, in
    // the fields a reader would read first: the bytes are damage to a backup,
    // so the answer is the CID mismatch, not a version or a CBOR error.
    let header = header_record();
    let bytes = header.encode().expect("header");
    let cid = record_cid(&bytes).expect("cid");
    let car_header = car::CarHeader::new(cid).encode().expect("car header");

    let mut flipped_major = header.clone();
    flipped_major.major = 2;
    let mut flipped_kind = bytes.clone();
    // The first byte is the map's head; the `$dbk` value's first byte follows
    // its key, so a flipped payload byte is enough to break the CID.
    flipped_kind[0] ^= 0x01;
    for other in [
        flipped_major.encode().expect("header"),
        flipped_kind,
        // Bytes that are no DAG-CBOR at all.
        b"not a record".to_vec(),
    ] {
        assert_ne!(other, bytes);
        let stream = [section(&car_header), section(&support::cided(&cid, &other))].concat();
        match read_all(&support::framed(&[stream], 1 << 20)) {
            Err(Error::BlockCidMismatch(mismatched)) => assert_eq!(mismatched, cid),
            other => panic!("expected a CID mismatch, got {other:?}"),
        }
    }
}

#[test]
fn a_frame_compressed_over_the_wire_bound_is_refused_however_it_is_fed() {
    // A frame that decompresses to one byte but takes far more bytes on the
    // wire than a frame of the reader's bound can: empty raw blocks, then the
    // one byte, with the checksum the reader requires.
    let max_frame = 1024;
    let mut frame = 0xFD2F_B528u32.to_le_bytes().to_vec();
    frame.extend_from_slice(&[0x24, 0x01]); // single segment, checksum, size 1
    for _ in 0..4000 {
        // An empty raw block.
        frame.extend_from_slice(&[0x00, 0x00, 0x00]);
    }
    // The last raw block: one byte, `x`.
    frame.extend_from_slice(&[0x09, 0x00, 0x00, b'x']);
    // The content checksum of "x", taken from a real zstd frame of it.
    let real = support::zstd_frame(b"x");
    frame.extend_from_slice(&real[real.len() - 4..]);

    // Fed in slices the reader offers room for, and a byte at a time: the
    // frame's wire size is what refuses it, so how it arrives changes nothing.
    for chunk in [64, 1] {
        let mut reader = FrameReader::new(max_frame).expect("frame reader");
        let mut rest = frame.as_slice();
        let mut error = None;
        while !rest.is_empty() && error.is_none() {
            let room = reader.input_room().min(rest.len()).min(chunk);
            assert!(room > 0, "chunk {chunk}: the reader took no input");
            reader
                .feed(&rest[..room])
                .unwrap_or_else(|failed| panic!("chunk {chunk}: feed: {failed:?}"));
            rest = &rest[room..];
            match reader.next_frame() {
                Ok(Some(_)) | Ok(None) => {}
                Err(failed) => error = Some(failed),
            }
        }
        match error {
            Some(Error::FrameOverWire(0)) => {}
            other => panic!("chunk {chunk}: expected the wire bound to refuse, got {other:?}"),
        }
    }
}

/// A file read through the whole `ArchiveReader` discipline, so a failure's
/// verdict is the answer a caller really gets.
fn read_through(file: &[u8], max_frame: usize) -> Result<(), Error> {
    let mut reader = ArchiveReader::new(ReaderOptions {
        max_frame,
        ..ReaderOptions::default()
    })?;
    let mut rest = file;
    while !rest.is_empty() {
        let room = reader.input_room().min(rest.len()).min(4096);
        assert!(room > 0, "the reader took no input with nothing to drain");
        reader.feed(&rest[..room])?;
        rest = &rest[room..];
        while reader.next_event()?.is_some() {}
    }
    reader.end();
    while reader.next_event()?.is_some() {}
    Ok(())
}

#[test]
fn a_foreign_frame_over_the_wire_bound_before_the_header_is_not_a_backup() {
    // One byte of content behind four thousand empty raw blocks, checksummed: a
    // zstd frame far over the bound a reader of one-kilobyte frames holds. It
    // reaches `FrameOverWire(0)`, which before the header is another file rather
    // than a damaged backup.
    let mut frame = 0xFD2F_B528u32.to_le_bytes().to_vec();
    frame.extend_from_slice(&[0x24, 0x01]); // single segment, checksum, size 1
    for _ in 0..4000 {
        frame.extend_from_slice(&[0x00, 0x00, 0x00]);
    }
    frame.extend_from_slice(&[0x09, 0x00, 0x00, b'x']);
    let real = support::zstd_frame(b"x");
    frame.extend_from_slice(&real[real.len() - 4..]);
    match read_through(&frame, 1024) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

#[test]
fn a_streamed_zstd_file_over_the_bound_is_not_a_backup() {
    // `head -c 2M /dev/urandom | zstd`: a checksummed frame naming no content
    // size, so only its output or its wire bytes can stop it.
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let noise: Vec<u8> = (0..2 << 20)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        })
        .collect();
    let mut encoder = zstd::stream::Encoder::new(Vec::new(), 3).expect("encoder");
    encoder.include_checksum(true).expect("checksum");
    encoder.include_contentsize(false).expect("no size");
    std::io::Write::write_all(&mut encoder, &noise).expect("write");
    let file = encoder.finish().expect("finish");
    match read_through(&file, 1 << 20) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

#[test]
fn a_zstd_stream_of_nothing_is_not_a_backup() {
    // `zstd < /dev/null`: one checksummed frame with no content.
    match read_all(&support::zstd_frame(b"")) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

#[test]
fn a_damaged_header_record_stays_a_cid_mismatch() {
    // A header record whose bytes changed under the CID the CAR root names: a
    // backup, damaged.
    let header = header_record();
    let bytes = header.encode().expect("header");
    let cid = record_cid(&bytes).expect("cid");
    let mut other = header.clone();
    other.node = "12D3KooWSomeoneElse".to_string();
    let other_bytes = other.encode().expect("header");
    assert_ne!(other_bytes, bytes);

    let car_header = car::CarHeader::new(cid).encode().expect("car header");
    let stream = [
        section(&car_header),
        section(&support::cided(&cid, &other_bytes)),
    ]
    .concat();
    let file = support::framed(&[stream], 1 << 20);
    match read_all(&file) {
        Err(Error::BlockCidMismatch(mismatched)) => assert_eq!(mismatched, cid),
        other => panic!("expected a CID mismatch, got {other:?}"),
    }
}

#[test]
fn a_frame_that_stops_part_way_yields_nothing() {
    // A frame that has already written output, cut before its end: the drain
    // ends at the first "not yet" instead of a loop that never ends. Once the
    // partial frame's bytes are all taken the reader's queue is empty, and the
    // check for that comes before any step, so this is where the answer comes
    // from; the decoder's own zero-progress guard is the backstop behind it and
    // no input this crate can write reaches it.
    let bytes = vec![0u8; 1 << 20];
    let file = support::archive(&[bytes], 8 << 20);
    let (start, end) = support::frame_slices(&file)[0];
    // All but the frame's last eight bytes: it has written its output and has
    // not ended.
    let cut = end - 8;
    assert!(cut > start + 16, "the frame is {} bytes", end - start);
    let mut reader = FrameReader::new(ReaderOptions::default().max_frame).expect("frame reader");
    reader.feed(&file[..cut]).expect("feed the frame's bytes");
    // The first call writes the frame's bytes and is not yet done.
    assert!(reader.next_frame().expect("frame").is_none());
    // Every call after it is the same "not yet", and none of them takes input or
    // reports a frame.
    let pending = reader.pending().len();
    for attempt in 0..3 {
        assert!(
            reader.next_frame().expect("frame").is_none(),
            "call {attempt} moved past a paused frame"
        );
        assert_eq!(
            reader.pending().len(),
            pending,
            "call {attempt} took input without writing a frame"
        );
    }
}

#[test]
fn a_partial_frame_header_is_truncated() {
    let file = build(
        &header_record(),
        &[block(b"one block")],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    // Four zstd magic bytes and nothing more.
    match read_all(&file[..4]) {
        Err(Error::Truncated) => {}
        other => panic!("expected a truncated backup, got {other:?}"),
    }
}

#[test]
fn a_second_header_is_refused() {
    let header_bytes = header_record().encode().expect("header");
    let header_cid = record_cid(&header_bytes).expect("cid");
    let car_header = car::CarHeader::new(header_cid)
        .encode()
        .expect("car header");
    let stream = [
        section(&car_header),
        section(&support::cided(&header_cid, &header_bytes)),
        section(&support::cided(&header_cid, &header_bytes)),
    ]
    .concat();
    match read_all(&support::framed(&[stream], 1 << 20)) {
        Err(Error::SecondHeader) => {}
        other => panic!("expected a second header, got {other:?}"),
    }
}

#[test]
fn a_file_without_a_header_is_not_a_backup() {
    let (cid, bytes) = block(b"one block");
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    // Drop the header section's bytes from the start of the frame stream: the
    // CAR header stays, the record it names does not.
    let whole = support::car_stream(&file);
    let (header_len, after) = car::decode_varint(&whole).expect("varint").expect("varint");
    let header_end = whole.len() - after.len() + header_len as usize;
    let (record_len, after_record) = car::decode_varint(&whole[header_end..])
        .expect("varint")
        .expect("varint");
    let record_end =
        header_end + (whole.len() - header_end - after_record.len()) + record_len as usize;
    let mut stream = whole[..header_end].to_vec();
    stream.extend_from_slice(&whole[record_end..]);
    match read_all(&support::framed(&[stream], 1 << 20)) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }
}

#[test]
fn a_section_after_the_trailer_is_refused() {
    let (cid, bytes) = block(b"one block");
    let good = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    let mut stream = support::car_stream(&good);
    let extra = block(b"after the trailer");
    stream.extend_from_slice(&section(&support::cided(&extra.0, &extra.1)));
    match read_all(&support::framed(&[stream], 1 << 20)) {
        Err(Error::SectionAfterTrailer) => {}
        other => panic!("expected a section after the trailer, got {other:?}"),
    }
}

#[test]
fn a_frame_that_splits_a_section_is_refused() {
    let (cid, bytes) = block(b"one block");
    let mut digest = TrailerDigest::new();
    let header_bytes = header_record().encode().expect("header");
    let header_cid = record_cid(&header_bytes).expect("cid");
    let car_header = car::CarHeader::new(header_cid)
        .encode()
        .expect("car header");
    digest.section(&header_cid, header_bytes.len());
    digest.section(&cid, bytes.len());
    let trailer = digest.trailer();
    let trailer_bytes = trailer.encode().expect("trailer");
    let trailer_cid = record_cid(&trailer_bytes).expect("cid");

    let items: Vec<Vec<u8>> = vec![
        section(&car_header),
        section(&support::cided(&header_cid, &header_bytes)),
        section(&support::cided(&cid, &bytes)),
        section(&support::cided(&trailer_cid, &trailer_bytes)),
    ];
    let whole: Vec<u8> = items.concat();
    // One frame per section, except the header record's, which is cut in two.
    let mut writer = car::FrameWriter::new(1, 3).expect("frame writer");
    let mut chunks = writer.section(&items[0]).expect("car header");
    let split = items[1].len() / 2;
    chunks.extend(writer.section(&items[1][..split]).expect("first half"));
    chunks.extend(writer.section(&items[1][split..]).expect("second half"));
    for item in &items[2..] {
        chunks.extend(writer.section(item).expect("item"));
    }
    chunks.extend(writer.finish().expect("finish").0);
    let file = chunks.concat();
    assert_eq!(support::car_stream(&file), whole);

    match read_all(&file) {
        Err(Error::FrameSplitsSection(1)) => {}
        other => panic!("expected a split section, got {other:?}"),
    }
}

#[test]
fn a_frame_without_a_content_checksum_is_refused() {
    let blocks: Vec<(Cid, Vec<u8>)> = (0..4u8).map(|i| block(&[i; 400])).collect();
    let file = build(&header_record(), &blocks, None, 400, Tail::SeekTable);
    let slices = support::frame_slices(&file);
    assert!(slices.len() > 2, "the file needs a second frame");

    // The second frame's payload, compressed again with its checksum off.
    let mut reader = FrameReader::new(ReaderOptions::default().max_frame).expect("frame reader");
    reader.feed(&file).expect("feed");
    reader.next_frame().expect("frame").expect("one frame");
    let (second, _) = reader.next_frame().expect("frame").expect("second frame");
    let mut compressor = zstd::bulk::Compressor::new(3).expect("compressor");
    compressor
        .set_parameter(zstd::zstd_safe::CParameter::ChecksumFlag(false))
        .expect("checksum flag");
    let unchecked = compressor.compress(&second).expect("compress");
    let (start, end) = slices[1];

    let mut damaged = file[..start].to_vec();
    damaged.extend_from_slice(&unchecked);
    damaged.extend_from_slice(&file[end..]);
    match read_all(&damaged) {
        Err(Error::FrameChecksumMissing(1)) => {}
        other => panic!("expected a frame without a checksum, got {other:?}"),
    }
}

/// A zstd frame of `bytes` with its content checksum, the shape a backup writes.
fn checksummed_frame(bytes: &[u8]) -> Vec<u8> {
    let mut compressor = zstd::bulk::Compressor::new(3).expect("compressor");
    compressor
        .set_parameter(zstd::zstd_safe::CParameter::ChecksumFlag(true))
        .expect("checksum flag");
    compressor.compress(bytes).expect("compress")
}

#[test]
fn an_empty_frame_is_refused() {
    // Before the header, an empty frame is a zstd file of no content
    // (`zstd < /dev/null`), which is no backup rather than a damaged one.
    match read_all(&checksummed_frame(b"")) {
        Err(Error::NotABackup) => {}
        other => panic!("expected not-a-backup, got {other:?}"),
    }

    // After the header, an empty frame is a frame a backup never writes, and it
    // is named by its index.
    let (cid, bytes) = block(b"one block");
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    let mut damaged = Vec::new();
    // The header's own frame, then an empty one: the header is read before the
    // empty frame is reached.
    let (start, end) = support::frame_slices(&file)[0];
    assert!(start < end);
    damaged.extend_from_slice(&file[..end]);
    damaged.extend_from_slice(&checksummed_frame(b""));
    damaged.extend_from_slice(&file[end..]);
    match read_all(&damaged) {
        Err(Error::EmptyFrame(1)) => {}
        other => panic!("expected an empty frame after the header, got {other:?}"),
    }
}

#[test]
fn a_writer_keeps_its_frame_count_after_finish() {
    let blocks: Vec<Vec<u8>> = (0..8u8).map(|i| vec![i; 300]).collect();
    let mut writer = ArchiveWriter::new(WriterOptions {
        frame_target: 512,
        ..WriterOptions::default()
    })
    .expect("writer");
    let mut chunks = writer.header(&header_record()).expect("header");
    for block in &blocks {
        let cid = record_cid(block).expect("cid");
        chunks.extend(writer.block(&cid, block).expect("block"));
    }
    let before = writer.frames();
    assert!(before > 1, "the file needs several frames");
    let finish = writer.finish().expect("finish");
    chunks.extend(finish.chunks);
    // `finish` closes the last frame, so the count grows by it and is never
    // zero: it matches the table the file ends with, entry for entry.
    assert!(writer.frames() >= before);
    let file = chunks.concat();
    let table = car::SeekTable::decode(&support::tail_table(&file)).expect("table");
    assert_eq!(writer.frames(), table.len());
}

#[test]
fn a_writer_refuses_a_header_of_another_major() {
    let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
    let mut header = header_record();
    header.major = car::FORMAT_MAJOR_AWAITED + 1;
    match writer.header(&header) {
        Err(Error::UnsupportedVersion(major)) => {
            assert_eq!(major, car::FORMAT_MAJOR_AWAITED + 1)
        }
        other => panic!("expected an unsupported major, got {other:?}"),
    }
    // Nothing was written, so a header the reader accepts still can be.
    assert!(writer.header_cid().is_none());
    writer
        .header(&header_record())
        .expect("the supported header");
}

#[test]
fn a_writer_refuses_a_record_payload_as_a_block() {
    // The header record's own bytes, with the CID that matches them: the CID
    // check passes, but the reader would see a second header and refuse the
    // whole archive if the writer appended it as a plain block.
    let header = header_record();
    let bytes = header.encode().expect("header");
    let cid = record_cid(&bytes).expect("cid");
    let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
    writer.header(&header).expect("header");
    match writer.block(&cid, &bytes) {
        Err(Error::WriterOwnsRecord { kind }) if kind == "header" => {}
        other => panic!("expected the header record to be refused, got {other:?}"),
    }
    // A record of another kind goes to `record()`, not here.
    let doc = Record::Doc(car::DocRecord::new(cid, cid, vec![cid], None));
    let doc_bytes = doc.encode().expect("doc");
    let doc_cid = record_cid(&doc_bytes).expect("cid");
    assert!(matches!(
        writer.block(&doc_cid, &doc_bytes),
        Err(Error::WriterOwnsRecord { kind }) if kind == "doc"
    ));
    // An opaque payload with the same `$dbk`-free shape still goes through.
    let payload = serde_ipld_dagcbor::to_vec(&ipld_core::ipld::Ipld::Map(
        std::collections::BTreeMap::from([(
            "payload".to_string(),
            ipld_core::ipld::Ipld::String("bytes".to_string()),
        )]),
    ))
    .expect("payload");
    let payload_cid = record_cid(&payload).expect("cid");
    let mut chunks = writer.block(&payload_cid, &payload).expect("payload block");
    chunks.extend(writer.finish().expect("finish").chunks);
    let events = read_all(&chunks.concat()).expect("read");
    assert!(events
        .iter()
        .any(|event| matches!(event, car::Event::Block { bytes, .. } if *bytes == payload)));
}

#[test]
fn a_writer_refuses_options_a_reader_cannot_read() {
    // A frame target plus a section over the frame maximum.
    match ArchiveWriter::new(WriterOptions {
        frame_target: MAX_FRAME - 1,
        ..WriterOptions::default()
    }) {
        Err(Error::WriterBounds { max, .. }) => assert_eq!(max, MAX_FRAME),
        other => panic!("expected writer bounds to be refused, got {other:?}"),
    }

    // A target and a section whose sum is the frame maximum exactly: the
    // section's length prefix takes the frame over it, so the bounds are
    // refused rather than writing a frame the default reader would reject.
    match ArchiveWriter::new(WriterOptions {
        frame_target: 40 << 20,
        max_section: 24 << 20,
        ..WriterOptions::default()
    }) {
        Err(Error::WriterBounds { max, .. }) => assert_eq!(max, MAX_FRAME),
        other => panic!("expected writer bounds to be refused, got {other:?}"),
    }

    // The widest bounds whose frame fits, prefix included, are accepted, and a
    // byte more of target is not. The prefix is the length's own varint: a
    // 32 MiB section's length takes four bytes, not the ten a `u64` can.
    let prefix = car::varint::encoded_len(MAX_SECTION as u64);
    assert_eq!(prefix, 4, "a 32 MiB length is a four-byte varint");
    let target = MAX_FRAME - MAX_SECTION - prefix;
    ArchiveWriter::new(WriterOptions {
        frame_target: target,
        ..WriterOptions::default()
    })
    .expect("a frame exactly at the maximum is readable");
    match ArchiveWriter::new(WriterOptions {
        frame_target: target + 1,
        ..WriterOptions::default()
    }) {
        Err(Error::WriterBounds { .. }) => {}
        other => panic!("expected one byte over to be refused, got {other:?}"),
    }

    // The case the finding names: a target four bytes short of 32 MiB with a
    // 32 MiB section bound holds a frame of exactly MAX_FRAME once the
    // four-byte prefix is added, so it is accepted, and a frame written at that
    // bound really is read back.
    let target = (32 << 20) - 4;
    let options = WriterOptions {
        frame_target: target,
        max_section: 32 << 20,
        ..WriterOptions::default()
    };
    let mut writer = ArchiveWriter::new(options).expect("a frame exactly at the maximum fits");
    writer.header(&header_record()).expect("header");
    let block = vec![7u8; (32 << 20) - 64];
    let cid = record_cid(&block).expect("cid");
    let mut chunks = writer.block(&cid, &block).expect("block");
    chunks.extend(writer.finish().expect("finish").chunks);
    let events = read_all(&chunks.concat()).expect("the widest frame reads back");
    assert!(
        events
            .iter()
            .any(|event| matches!(event, car::Event::Block { bytes, .. } if *bytes == block)),
        "the block at the bound is in the file"
    );

    // A section bound over the readers' maximum.
    match ArchiveWriter::new(WriterOptions {
        max_section: MAX_SECTION + 1,
        ..WriterOptions::default()
    }) {
        Err(Error::WriterSectionBounds { max, .. }) => assert_eq!(max, MAX_SECTION),
        other => panic!("expected a section bound to be refused, got {other:?}"),
    }

    // The defaults are accepted.
    ArchiveWriter::new(WriterOptions::default()).expect("the defaults are readable");
}

#[test]
fn a_header_over_the_section_maximum_leaves_the_writer_untouched() {
    let mut writer = ArchiveWriter::new(WriterOptions {
        max_section: 1024,
        ..WriterOptions::default()
    })
    .expect("writer");
    let mut oversized = header_record();
    oversized.node = "peer".repeat(500);
    match writer.header(&oversized) {
        Err(Error::SectionTooLong { max, .. }) => assert_eq!(max, 1024),
        other => panic!("expected a header too long, got {other:?}"),
    }
    // Nothing was buffered: the writer has no header, so it can still take one.
    assert!(writer.header_cid().is_none());
    assert_eq!(writer.buffered_len(), 0);

    // A header that fits is written, and the file it finishes holds it: the CAR
    // root names a header record block the archive really has.
    let mut chunks = writer.header(&header_record()).expect("the smaller header");
    let cid = writer.header_cid().expect("the header is named");
    chunks.extend(writer.finish().expect("finish").chunks);
    let file = chunks.concat();
    let events = read_all(&file).expect("read");
    assert_eq!(
        events.first(),
        Some(&car::Event::Header(std::sync::Arc::new(header_record())))
    );
    assert!(matches!(events[1], car::Event::Trailer { .. }));
    let mut stream = car::SectionReader::new(1 << 20);
    stream.push(support::car_stream(&file));
    let header = stream.take_header().expect("car header").expect("header");
    let root = car::CarHeader::decode(&header)
        .expect("car header")
        .root()
        .expect("root");
    assert_eq!(root, cid);
}

#[test]
fn a_record_the_writer_owns_is_refused() {
    let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
    writer.header(&header_record()).expect("header");
    let record = Record::Header(HeaderRecord::new(
        car::BackupKind::Full,
        0,
        Vec::new(),
        "peer".to_string(),
        Vec::new(),
    ));
    assert!(matches!(
        writer.record(&record),
        Err(Error::WriterOwnsRecord { kind }) if kind == "header"
    ));
}

#[test]
fn a_frame_reader_takes_nothing_after_its_end() {
    let file = support::archive(&[b"one block".to_vec()], 1 << 20);
    let mut reader = FrameReader::new(ReaderOptions::default().max_frame).expect("frame reader");
    let room = reader.input_room();
    assert!(room >= file.len(), "the file fits in one feed");
    reader.feed(&file).expect("feed");
    reader.end();
    // The stream's length is declared: no room is offered and no byte is taken.
    assert_eq!(reader.input_room(), 0);
    assert!(matches!(reader.feed(b"more"), Err(Error::FeedAfterEnd)));
    // What arrived before the end still reads.
    let mut frames = 0;
    while reader.next_frame().expect("frame").is_some() {
        frames += 1;
    }
    assert!(frames > 0);
}

#[test]
fn a_table_the_frame_reader_refuses_is_not_read_past() {
    // A skippable frame whose payload length is not the table's: the frame reader
    // refuses it, and the refusal is the stream's last word on every later call.
    let file = support::archive(&[b"one block".to_vec()], 1 << 20);
    let mut damaged = file.clone();
    let start = support::frames_end(&file);
    damaged[start + 4..start + 8].copy_from_slice(&u32::MAX.to_le_bytes());

    let mut reader = FrameReader::new(ReaderOptions::default().max_frame).expect("frame reader");
    reader.feed(&damaged).expect("feed");
    while reader.next_frame().expect("frame").is_some() {}
    assert!(matches!(reader.take_seek_table(), Err(Error::SeekTable(_))));
    assert!(
        matches!(reader.take_seek_table(), Err(Error::AfterFailure(_))),
        "a refused table is not read again"
    );
    assert!(matches!(reader.next_frame(), Err(Error::AfterFailure(_))));
    assert_eq!(reader.input_room(), 0);
}

#[test]
fn a_frame_readers_room_after_its_table_sees_trailing_bytes() {
    // A taken table is not the end of the input: room is still offered, so bytes
    // after the table reach `feed` and are refused there. A reader that offered
    // no room would leave them unread while ending the file cleanly.
    let blocks: Vec<Vec<u8>> = (0..4u8).map(|i| vec![i; 64]).collect();
    let file = support::archive(&blocks, 128);
    let mut reader = FrameReader::new(ReaderOptions::default().max_frame).expect("frame reader");
    reader.feed(&file).expect("feed");
    while reader.next_frame().expect("frame").is_some() {}
    reader.take_seek_table().expect("table").expect("a table");
    assert!(reader.table_taken());
    assert!(reader.input_room() > 0, "the table is not the input's end");
    assert!(matches!(
        reader.feed(b"more"),
        Err(Error::SeekTableMismatch)
    ));
    // Bytes after the table refuse the file for good: the refusal is kept, so a
    // retry cannot answer differently and no frame is read after it.
    assert!(matches!(reader.feed(b""), Err(Error::AfterFailure(_))));
    assert_eq!(reader.input_room(), 0);
    assert!(matches!(reader.next_frame(), Err(Error::AfterFailure(_))));
}

#[test]
fn a_rejected_frame_is_not_read_past() {
    // An empty frame after the header is refused, and the answer does not change
    // on a retry: the reader's later calls repeat the refusal rather than
    // reading on to the seek table and closing cleanly.
    let (cid, bytes) = block(b"one block");
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    let (_, end) = support::frame_slices(&file)[0];
    let mut damaged = file[..end].to_vec();
    damaged.extend_from_slice(&checksummed_frame(b""));
    damaged.extend_from_slice(&file[end..]);

    let mut reader = FrameReader::new(ReaderOptions::default().max_frame).expect("frame reader");
    reader.feed(&damaged).expect("feed");
    reader
        .next_frame()
        .expect("frame")
        .expect("the header's frame");
    assert!(matches!(reader.next_frame(), Err(Error::EmptyFrame(1))));
    assert!(matches!(reader.next_frame(), Err(Error::AfterFailure(_))));
}

#[test]
fn an_archive_reader_reports_a_frame_latch_once() {
    // Two layers, both latching: the frame reader keeps the trailing bytes'
    // refusal, the archive reader meets it while taking events, and the answer the
    // caller gets says it once rather than once per layer.
    let file = support::archive(&[vec![1u8; 100]], 1 << 20);
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    while reader.next_event().expect("event").is_some() {}
    assert!(
        reader.feed(b"junk").is_err(),
        "the trailing bytes are refused"
    );
    let first = reader.next_event().unwrap_err().to_string();
    let second = reader.next_event().unwrap_err().to_string();
    assert_eq!(
        second.matches("refused the file").count(),
        1,
        "the refusal is wrapped twice: {second}"
    );
    assert!(
        second.contains(&first),
        "the archive reader keeps the frame reader's words: {second} then {first}"
    );
}

#[test]
fn a_terminally_failed_archive_hands_out_no_more_events() {
    // A trailer whose digest does not cover the sections before it: the header
    // and the block are already queued as events when the trailer is refused. A
    // reader that keeps its queue hands them out anyway; a reader that latches
    // the failure hands out nothing more.
    let (cid, bytes) = block(b"one block");
    let mut wrong = car::TrailerDigest::new();
    wrong.section(&cid, 1);
    let file = build(
        &header_record(),
        &[(cid, bytes)],
        Some(wrong.trailer()),
        1 << 20,
        Tail::SeekTable,
    );
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    reader.end();
    let mut error = None;
    while error.is_none() {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(failure) => error = Some(failure),
        }
    }
    assert!(
        matches!(error, Some(Error::TrailerMismatch)),
        "the trailer is the refusal: {error:?}"
    );
    // Every later call is the same refusal: no event from the refused stream and
    // no clean end.
    for _ in 0..3 {
        assert!(matches!(reader.next_event(), Err(Error::AfterFailure(_))));
    }
    // Nor does the refused file take more input, or offer room for it: the
    // refusal is the file's last word, not just its events'.
    let held = reader.buffered_len();
    assert_eq!(reader.input_room(), 0);
    assert!(matches!(
        reader.feed(&[0u8; 64]),
        Err(Error::AfterFailure(_))
    ));
    assert_eq!(
        reader.buffered_len(),
        held,
        "the refused bytes are not held"
    );
}

#[test]
fn a_feed_after_the_end_is_refused() {
    let file = support::archive(&[b"one block".to_vec()], 1 << 20);
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    reader.end();
    while reader.next_event().expect("event").is_some() {}
    assert!(matches!(reader.feed(b"more"), Err(Error::FeedAfterEnd)));
}

/// Which event a hold is measured over, so a caller's closure is the whole of
/// what [`hold_over`] takes.
trait Wanted: Fn(&car::Event) -> bool {}

impl<F> Wanted for F where F: Fn(&car::Event) -> bool {}

/// The bytes one event of `file` costs the reader's hold, and the event itself.
///
/// The hold is sampled immediately before and after that event is taken, with no
/// other buffer changing between the two samples: what the pair differs by is
/// that event's bytes and nothing else.
fn hold_over(file: &[u8], wanted: impl Wanted) -> (usize, car::Event) {
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(file).expect("feed");
    // The header, and then whichever event is under test, are queued.
    loop {
        let before = reader.buffered_len();
        let event = reader.next_event().expect("event").expect("an event");
        if wanted(&event) {
            return (before - reader.buffered_len(), event);
        }
    }
}

#[test]
fn the_hold_counts_block_bytes_a_record_does_not_add() {
    // The metric's documented scope: a block's queued bytes count, and a
    // record's decoded fields do not. Both blocks are the same size, so the
    // difference a record's own bytes make is what a document entry's CIDs
    // would add — which the documentation says is not counted.
    let payload = vec![9u8; 8192];
    let cid = record_cid(&payload).expect("cid");
    let doc = Record::Doc(car::DocRecord::new(cid, cid, vec![cid], None));

    let written = |records: &[Record]| {
        let mut writer = ArchiveWriter::new(WriterOptions {
            frame_target: 1 << 20,
            ..WriterOptions::default()
        })
        .expect("writer");
        let mut chunks = writer.header(&header_record()).expect("header");
        chunks.extend(writer.block(&cid, &payload).expect("block"));
        for record in records {
            chunks.extend(writer.record(record).expect("record"));
        }
        chunks.extend(writer.finish().expect("finish").chunks);
        chunks.concat()
    };

    let (block_bytes, event) = hold_over(&written(&[]), |event| {
        matches!(event, car::Event::Block { .. })
    });
    assert_eq!(
        event,
        car::Event::Block {
            cid,
            bytes: payload.clone()
        }
    );
    assert!(
        block_bytes >= payload.capacity(),
        "taking the queued block drops {block_bytes} bytes, under its {} bytes",
        payload.capacity()
    );

    let (record_bytes, event) = hold_over(&written(std::slice::from_ref(&doc)), |event| {
        matches!(event, car::Event::Record(_))
    });
    assert_eq!(event, car::Event::Record(doc.clone()));
    assert!(
        record_bytes < 1024,
        "taking the record drops {record_bytes} bytes, so its fields are counted"
    );
}

#[test]
fn a_peak_counts_input_that_does_not_complete_a_frame() {
    let file = support::archive(&[vec![0u8; 4096]], 1 << 20);

    // Three bytes: not even a whole magic number, so no frame starts and no
    // event is ever produced. What the reader holds is still real memory, and
    // `feed` itself is what records it: no `next_event` call follows here.
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    assert_eq!(reader.peak_len(), 0);
    reader.feed(&file[..3]).expect("feed");
    assert!(reader.buffered_len() > 0, "the input buffer is held");
    assert!(
        reader.peak_len() >= reader.buffered_len(),
        "feed alone did not record the {} bytes it holds: peak {}",
        reader.buffered_len(),
        reader.peak_len()
    );

    // A whole frame's first bytes, cut inside the frame: the decoder writes
    // part of the frame and stops. Its buffer is held even though no frame
    // completed, so the peak has to count it, over what the feed alone recorded.
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    let (start, end) = support::frame_slices(&file)[0];
    let cut = start + (end - start) / 2;
    reader.feed(&file[..cut]).expect("feed");
    let after_feed = reader.peak_len();
    // The bytes are a whole prefix of one frame, so no event completes and the
    // decoder's buffer is the only thing that can have grown.
    assert_eq!(reader.next_event().expect("event"), None);
    assert!(
        reader.peak_len() > after_feed,
        "the peak stayed at {after_feed} with the frame's bytes held"
    );
    assert!(
        reader.peak_len() >= reader.buffered_len(),
        "peak {} is under the {} bytes held",
        reader.peak_len(),
        reader.buffered_len()
    );
}

#[test]
fn a_file_fed_whole_is_refused_past_one_frames_input() {
    // Incompressible payloads in frames of about 512 bytes, so the file's
    // compressed bytes are dozens of frames' worth and far over the input bound
    // of a reader of one-kilobyte frames.
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let blocks: Vec<Vec<u8>> = (0..96)
        .map(|_| {
            (0..400)
                .map(|_| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed as u8
                })
                .collect()
        })
        .collect();
    let file = support::archive(&blocks, 512);
    let options = ReaderOptions {
        max_frame: 1 << 10,
        // A block is its payload plus its CID and length prefix.
        max_section: (1 << 10) + 64,
    };

    // The whole file in one feed is more compressed input than the reader
    // holds, and it says so instead of buffering the file.
    let mut reader = ArchiveReader::new(options).expect("reader");
    let bound = reader.input_room();
    match reader.feed(&file) {
        Err(Error::InputBackpressure { held, max }) => {
            assert_eq!(held, file.len());
            assert_eq!(max, bound);
        }
        other => panic!("expected the whole file to be refused, got {other:?}"),
    }
    assert!(file.len() > 4 * bound, "the file is {} bytes", file.len());

    // Exactly the room offered is accepted; a byte more, with nothing taken, is
    // not. The refused byte is not buffered either.
    reader
        .feed(&file[..bound])
        .expect("a chunk of exactly the room offered");
    assert_eq!(reader.input_room(), 0);
    assert!(matches!(
        reader.feed(b"-"),
        Err(Error::InputBackpressure { held, .. }) if held == bound + 1
    ));
    assert_eq!(reader.input_room(), 0);

    // The same file, fed within the room the reader offers and drained between
    // chunks, reads whole. The reader's hold is its input buffer, the frame
    // being decompressed, the sections parsed out of it and their events: a
    // doubling input buffer keeps at most twice the bound, and each of the
    // others is at most one frame.
    let held = 8 * bound;
    let mut reader = ArchiveReader::new(options).expect("reader");
    let mut events = Vec::new();
    let mut rest = file.as_slice();
    while !rest.is_empty() {
        let room = reader.input_room().min(rest.len()).min(256);
        assert!(room > 0, "the reader took no input with nothing to drain");
        reader
            .feed(&rest[..room])
            .expect("feed within the room offered");
        rest = &rest[room..];
        while let Some(event) = reader.next_event().expect("event") {
            events.push(event);
        }
        assert!(
            reader.buffered_len() <= held,
            "{} bytes held, over the {held} byte bound",
            reader.buffered_len()
        );
    }
    reader.end();
    while let Some(event) = reader.next_event().expect("event") {
        events.push(event);
    }
    assert_eq!(support::blocks_of(&events), blocks);
    assert!(
        reader.peak_len() <= held,
        "peak {} is over the {held} byte bound",
        reader.peak_len()
    );
}

#[test]
fn the_seek_table_is_counted_in_the_readers_hold() {
    // Many small blocks in one frame each: the seek table, eight bytes a
    // frame, outgrows everything else the reader holds.
    let blocks: Vec<Vec<u8>> = (0..2000u32).map(|i| i.to_le_bytes().to_vec()).collect();
    let file = support::archive(&blocks, 1);
    let options = ReaderOptions {
        max_frame: 1 << 10,
        max_section: (1 << 10) + 64,
    };
    let read = |slice: &[u8]| {
        let mut reader = ArchiveReader::new(options).expect("reader");
        let mut rest = slice;
        while !rest.is_empty() {
            let room = reader.input_room().min(rest.len()).min(256);
            assert!(room > 0, "the reader took no input with nothing to drain");
            reader.feed(&rest[..room]).expect("feed");
            rest = &rest[room..];
            while reader.next_event().expect("event").is_some() {}
        }
        reader.end();
        while let Ok(Some(_)) = reader.next_event() {}
        reader
    };

    // The table's own bytes, and the same file read without them: the table's
    // bytes are what the second run adds.
    let with_table = read(&file);
    let table = with_table.seek_table().expect("seek table");
    let frames = table.len();
    let without_table = read(&file[..support::frames_end(&file)]);
    assert!(
        without_table.seek_table().is_none(),
        "the cut file has no table"
    );
    assert!(
        frames * 8 > (1 << 10) + 64,
        "the table must outgrow the reader's other buffers: {frames} frames"
    );
    assert!(
        with_table.peak_len() >= without_table.peak_len() + frames * 8,
        "peak {} does not count the seek table's {} bytes over the {} without it",
        with_table.peak_len(),
        frames * 8,
        without_table.peak_len()
    );
}

#[test]
fn a_high_ratio_file_is_held_one_frame_at_a_time() {
    // Eight all-zero blocks of a mebibyte each, one frame apiece: kilobytes on
    // the wire, eight mebibytes once decompressed.
    let blocks: Vec<Vec<u8>> = (0..8).map(|_| vec![0u8; 1 << 20]).collect();
    let file = support::archive(&blocks, 1 << 20);
    assert!(
        support::frame_slices(&file).len() > 8,
        "one frame per block plus the header's"
    );
    assert!(
        file.len() < 16 << 10,
        "the file is {} bytes on the wire",
        file.len()
    );

    // Fed in small slices, the reader never holds more than the frame it is
    // decompressing plus the sections it parsed out of it.
    let options = ReaderOptions {
        // One block's frame, with room for the decoder's rounding.
        max_frame: (1 << 20) + (16 << 10),
        // A section is its block plus its CID and length.
        max_section: (1 << 20) + 64,
    };
    let chunk = 512;
    let mut reader = ArchiveReader::new(options).expect("reader");
    let mut blocks_seen = 0;
    // The frame being decompressed, the section buffer it moved into (at most
    // one section), a block event waiting to be returned, and the event queue's
    // slots: a few, since a frame here yields one event.
    let bound = options.max_frame
        + options.max_section
        + chunk
        + 8 * std::mem::size_of::<(car::Event, usize)>();
    for slice in file.chunks(chunk) {
        reader.feed(slice).expect("feed");
        while let Some(event) = reader.next_event().expect("event") {
            if matches!(event, car::Event::Block { .. }) {
                blocks_seen += 1;
            }
            assert!(
                reader.buffered_len() <= bound,
                "{} bytes held after {} blocks",
                reader.buffered_len(),
                blocks_seen
            );
        }
    }
    assert_eq!(blocks_seen, blocks.len());
    let peak = reader.peak_len();
    assert!(
        peak > 1 << 20,
        "the test must measure real frame bytes, saw {peak}"
    );
    assert!(peak <= bound, "peak {peak} is over the {bound} byte bound");
}

#[test]
fn the_frames_of_a_file_are_read_as_one_car_stream() {
    let blocks: Vec<Vec<u8>> = (0..9u8).map(|i| vec![i; 77]).collect();
    let file = support::archive(&blocks, 200);
    let mut reader = FrameReader::new(ReaderOptions::default().max_frame).expect("frame reader");
    reader.feed(&file).expect("feed");
    reader.end();
    let mut stream = Vec::new();
    let mut sizes = Vec::new();
    while let Some((frame, entry)) = reader.next_frame().expect("frame") {
        // Each item is one whole frame, and the seek table's entry for it names
        // that frame's two sizes: the frames and the table describe each other.
        assert_eq!(entry.uncompressed as usize, frame.len());
        sizes.push(entry);
        stream.extend_from_slice(&frame);
    }
    assert_eq!(stream, support::car_stream(&file));
    let table = reader.take_seek_table().expect("table").expect("a table");
    assert_eq!(table.entries(), sizes.as_slice());

    // The stream is the same CAR the archive's sections hold: a fresh section
    // reader over the moved-in stream meets the header and every block once.
    let mut sections = car::SectionReader::new(1 << 20);
    sections.push(stream);
    assert!(sections.take_header().expect("header").is_some());
    let mut found = Vec::new();
    while let Some(section) = sections.next_section().expect("section") {
        if car::record_kind(&section.data).expect("kind").is_none() {
            found.push(section.data);
        }
    }
    assert_eq!(found, blocks);
}

#[test]
fn trailing_bytes_after_the_table_refuse_the_file_not_just_the_chunk() {
    // The table's bytes, drained first, then the file's tail fed on its own: the
    // refusal must be the file's, so `finish` cannot answer with an `End` for a
    // file the reader already refused.
    let file = support::archive(&[b"one block".to_vec()], 1 << 20);
    let table_start = support::frames_end(&file);
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file[..table_start]).expect("feed the frames");
    while let Some(event) = reader.next_event().expect("event") {
        assert!(
            !matches!(event, car::Event::End),
            "the table has not been read"
        );
    }
    reader
        .feed(&file[table_start..])
        .expect("feed the table's bytes");
    while let Some(event) = reader.next_event().expect("event") {
        assert!(!matches!(event, car::Event::End));
    }
    // The table is taken and nothing follows it: the reader is not at an end, it
    // only has nothing to return yet.
    assert!(reader.seek_table().is_some(), "the table is read");

    assert!(matches!(
        reader.feed(b"trailing"),
        Err(Error::SeekTableMismatch)
    ));
    // The file is refused from here on, so no clean end follows.
    match reader.finish() {
        Err(Error::AfterFailure(_)) => {}
        other => panic!("expected the refused file to stay refused, got {other:?}"),
    }
    assert!(matches!(reader.feed(b""), Err(Error::AfterFailure(_))));

    // The same drain sequence with no suffix ends cleanly: the refusal above is
    // the trailing bytes', not the drain's.
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file[..table_start]).expect("feed the frames");
    while reader.next_event().expect("event").is_some() {}
    reader
        .feed(&file[table_start..])
        .expect("feed the table's bytes");
    while reader.next_event().expect("event").is_some() {}
    let events = reader.finish().expect("a clean file ends");
    assert!(
        events.iter().any(|event| matches!(event, car::Event::End)),
        "a clean file ends with an End"
    );
}

#[test]
fn input_room_is_zero_after_a_section_refuses_the_file() {
    // A block whose bytes do not match its CID refuses the file while its events
    // are taken. The refusal is the file's last word there too: no room is offered
    // and no byte is taken for a stream that was already refused.
    let payload = vec![3u8; 4 << 10];
    let wrong = record_cid(b"other bytes").expect("cid");
    let file = build(
        &header_record(),
        &[(wrong, payload)],
        None,
        1 << 20,
        Tail::SeekTable,
    );
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    let error = loop {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => panic!("the mismatched block was not refused"),
            Err(error) => break error,
        }
    };
    assert!(matches!(error, Error::BlockCidMismatch(_)), "{error:?}");
    assert_eq!(reader.input_room(), 0, "a refused reader offers room");
    assert!(matches!(reader.feed(b"x"), Err(Error::AfterFailure(_))));
}

#[test]
fn a_feed_after_a_refused_file_is_refused_and_offers_no_room() {
    // A file the reader refused takes no more input, and offers no room for it:
    // the refusal is the file's last word on both counts.
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(b"not a backup at all").expect("feed");
    assert!(reader.next_event().is_err(), "the file is refused");
    let held = reader.buffered_len();
    assert_eq!(reader.input_room(), 0);
    assert!(matches!(
        reader.feed(&[0u8; 1 << 10]),
        Err(Error::AfterFailure(_))
    ));
    assert_eq!(
        reader.buffered_len(),
        held,
        "the refused bytes are not held"
    );
}

#[test]
fn a_latched_message_is_not_wrapped_twice() {
    // The frame reader keeps its own refusal, and the archive reader meets it:
    // the answer the caller sees says it once, however many layers kept it.
    let mut reader = FrameReader::new(1 << 10).expect("frame reader");
    let mut bytes = 0xFD2F_B528u32.to_le_bytes().to_vec();
    bytes.extend_from_slice(&[0x24, 0x01, 0x09, 0x00, 0x00, 0x02, 0x03, 0, 0, 0, 0]);
    reader.feed(&bytes).expect("feed");
    let first = reader.next_frame().unwrap_err().to_string();
    let second = reader.next_frame().unwrap_err().to_string();
    assert_eq!(
        second.matches("refused").count(),
        1,
        "the refusal is wrapped twice: {second}"
    );
    assert!(
        second.contains(&first),
        "the second answer keeps the first's words: {second} then {first}"
    );
}

#[test]
fn a_peak_samples_the_events_a_failing_frame_queued() {
    // One frame holds a large valid block and then a block whose bytes do not
    // match its CID. The first block is a queued event when the second refuses
    // the file, so the reader holds the section buffer and the event's own bytes
    // at once. A reader that sampled only the section buffer would report about
    // one payload, not two.
    let payload = vec![3u8; 32 << 10];
    let cid = record_cid(&payload).expect("cid");
    let other = vec![4u8; 4 << 10];
    let wrong = record_cid(&other).expect("cid");
    let mut damaged = other.clone();
    damaged[0] ^= 0x01;
    let file = build(
        &header_record(),
        &[(cid, payload.clone()), (wrong, damaged)],
        None,
        1 << 20,
        Tail::SeekTable,
    );

    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    let mut error = None;
    while error.is_none() {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(failure) => error = Some(failure),
        }
    }
    assert!(
        matches!(error, Some(Error::BlockCidMismatch(_))),
        "the second block is the refusal: {error:?}"
    );
    // What the reader still holds is the frame's section buffer and the queued
    // block's own bytes. The peak has to be at least that: a reader that only
    // sampled the section buffer before the frame was parsed never saw the two
    // together.
    let held = reader.buffered_len();
    assert!(
        held >= payload.capacity() + payload.len(),
        "the reader holds {held} bytes for a {} byte block",
        payload.len()
    );
    assert!(
        reader.peak_len() >= held,
        "the peak {} is under the {held} bytes the refused file still holds",
        reader.peak_len()
    );
}

#[test]
fn a_peak_counts_the_frame_a_failure_stopped_in() {
    // One mebibyte of zeros in a frame of a few hundred bytes, its checksum
    // broken at the last byte: zstd writes the whole frame before it refuses it,
    // so the decoder holds a mebibyte when the refusal is raised. The input alone
    // is under a kilobyte, so a reader that measured only feeds would report a
    // peak far under what it held.
    let file = support::archive(&[vec![0u8; 1 << 20]], 1 << 20);
    let table = car::SeekTable::decode(&support::tail_table(&file)).expect("table");
    let largest = table
        .entries()
        .iter()
        .enumerate()
        .max_by_key(|(_, entry)| entry.uncompressed)
        .map(|(frame, _)| frame)
        .expect("a frame");
    let slices = support::frame_slices(&file);
    let (_, end) = slices[largest];
    let compressed = end - slices[largest].0;
    assert!(compressed < 4096, "the frame is {compressed} bytes");
    let mut damaged = file.clone();
    damaged[end - 1] ^= 0xff;

    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&damaged).expect("feed");
    let mut error = None;
    while error.is_none() {
        match reader.next_event() {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(failure) => error = Some(failure),
        }
    }
    assert!(error.is_some(), "the damaged frame is refused");
    assert!(
        reader.peak_len() > 1 << 20,
        "the peak {} does not count the frame the failure stopped in",
        reader.peak_len()
    );
}

#[test]
fn a_block_over_the_section_bound_is_refused_before_its_cid_is_checked() {
    let options = WriterOptions {
        max_section: 1 << 10,
        ..WriterOptions::default()
    };
    let mut writer = ArchiveWriter::new(options).expect("writer");
    writer.header(&header_record()).expect("header");
    // One byte over the bound, under a CID that is not its own: a writer that
    // checked the CID first would answer the mismatch, so the length is what
    // refused it.
    let payload = vec![1u8; (1 << 10) + 1];
    let wrong = record_cid(b"other bytes").expect("cid");
    match writer.block(&wrong, &payload) {
        Err(Error::SectionTooLong { length, max }) => {
            assert_eq!(max, 1 << 10);
            assert_eq!(length as usize, wrong.encoded_len() + payload.len());
        }
        other => panic!("expected the section bound to refuse the block, got {other:?}"),
    }
}

#[test]
fn a_record_the_readers_decoder_refuses_is_never_written() {
    // An index's config is a value this crate carries and never reads, so a depth
    // inside it is only ever met by the decoder. The writer checks a record by
    // running the reader's own decode of it, so the two cannot disagree about
    // where the decoder's nesting budget runs out: the boundary is found from the
    // reader, and both sides of it are checked against the writer.
    let nested =
        |depth: usize| (0..depth).fold(Ipld::Integer(1.into()), |inner, _| Ipld::List(vec![inner]));
    let record = |config: Ipld| {
        use car::record::{IndexDef, IndexField, IndexKind, VersionState};
        let collection = record_cid(b"collection").expect("cid");
        let version = record_cid(b"version").expect("cid");
        Record::State(car::StateRecord::Version(VersionState::new(
            collection,
            version,
            true,
            vec![IndexDef {
                name: "index".to_string(),
                unique: false,
                fields: vec![IndexField {
                    name: "field".to_string(),
                    descending: false,
                }],
                kind: IndexKind::Ordered,
                config,
            }],
            Vec::new(),
            None,
        )))
    };
    // Whether a file holding just this record reads.
    let reads = |record: &Record| {
        let bytes = record.encode().expect("encode");
        let cid = record_cid(&bytes).expect("cid");
        let file = build(
            &header_record(),
            &[(cid, bytes)],
            None,
            1 << 20,
            Tail::SeekTable,
        );
        read_all(&file)
    };

    // The reader's own refusal: the shallowest configuration it turns down.
    let mut refused_at = None;
    for depth in 100..=260 {
        if reads(&record(nested(depth))).is_err() {
            refused_at = Some(depth);
            break;
        }
    }
    let refused_at = refused_at.expect("the decoder refuses some depth in this range");
    assert!(
        reads(&record(nested(refused_at - 1))).is_ok(),
        "depth {} must read for the boundary to be the shallowest refusal",
        refused_at - 1
    );
    // The decoder spends two steps of its 256-value budget per nested level, so
    // this shape is refused from 126 lists on. Pinned so a decoder bump, a change
    // to the record's shape, or a count kept apart from the decoder is seen here.
    assert_eq!(
        refused_at, 126,
        "the reader's first refusal moved from 126 to {refused_at}"
    );

    // Both sides of the boundary: the writer takes the depth the reader reads and
    // refuses the one it does not. A count kept apart from the decoder that was
    // off by a factor of two would fail on one side or the other.
    let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
    writer.header(&header_record()).expect("header");
    writer
        .record(&record(nested(refused_at - 1)))
        .unwrap_or_else(|error| {
            panic!(
                "depth {} reads but the writer refuses it: {error:?}",
                refused_at - 1
            )
        });
    // The writer's refusal names the nesting, not a misread kind: the archive it
    // would have written is one its own reader turns down.
    match writer.record(&record(nested(refused_at))) {
        Err(Error::RecordTooDeep { max }) => assert_eq!(max, 256, "the decoder's budget"),
        other => {
            panic!("depth {refused_at}: the writer should refuse it for nesting, got {other:?}")
        }
    }

    // Checked without a writer, both sides of the boundary get the writer's
    // answers, so a caller can refuse before its first byte what the writer
    // would refuse after it.
    let state = |depth| match record(nested(depth)) {
        Record::State(state) => state,
        other => panic!("expected a state record, got {other:?}"),
    };
    car::check_state(&state(refused_at - 1)).expect("the depth the writer takes");
    match car::check_state(&state(refused_at)) {
        Err(Error::RecordTooDeep { max }) => assert_eq!(max, 256, "the decoder's budget"),
        other => {
            panic!("depth {refused_at}: the check should refuse it for nesting, got {other:?}")
        }
    }

    // Only a state record carries opaque values, so only it can nest past the
    // decoder: a doc record's CIDs are a fixed shape, and the writer does not
    // decode one on its way out (its `kind` is written from the value, not read
    // back). A state record of the same depth is refused, which is what the
    // branch above shows; a doc record is taken and reads back.
    let doc = Record::Doc(car::DocRecord::new(
        record_cid(b"genesis").expect("cid"),
        record_cid(b"collection").expect("cid"),
        vec![record_cid(b"head").expect("cid")],
        None,
    ));
    let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
    writer.header(&header_record()).expect("header");
    writer.record(&doc).expect("a doc record is taken");
    // A state record is the one kind the writer decodes, and its refusal is the
    // decoder's.
    assert!(
        matches!(
            writer.record(&record(nested(refused_at))),
            Err(Error::RecordTooDeep { .. })
        ),
        "a state record past the budget is refused"
    );

    // A payload of the same depth is not a record: nothing scans it for a kind,
    // so its nesting is the block's own business and the block is stored as is.
    let deep_payload = {
        let mut bytes = vec![0xa1, 0x61, b'a'];
        bytes.extend((0..130).fold(vec![0x01], |inner, _| {
            let mut list = vec![0x81];
            list.extend(inner);
            list
        }));
        bytes
    };
    let cid = record_cid(&deep_payload).expect("cid");
    let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
    writer.header(&header_record()).expect("header");
    writer
        .block(&cid, &deep_payload)
        .expect("a deep payload is a block, not a record");

    // And the whole range agrees, not just the two points around the boundary.
    for depth in [1usize, 64, 100, refused_at - 1, refused_at, 200, 300] {
        let reads = reads(&record(nested(depth))).is_ok();
        let mut writer = ArchiveWriter::new(WriterOptions::default()).expect("writer");
        writer.header(&header_record()).expect("header");
        let writes = writer.record(&record(nested(depth))).is_ok();
        assert_eq!(
            reads,
            writes,
            "depth {depth}: the reader {} but the writer {}",
            if reads { "reads it" } else { "refuses it" },
            if writes { "took it" } else { "refused it" },
        );
    }
}
