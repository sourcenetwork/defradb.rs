//! The seek table: what a resume reads, and the offsets it lands on.

mod support;

use car::{
    record_cid, ArchiveReader, ArchiveWriter, FrameReader, FrameWriter, ReaderOptions, SeekTable,
    SeekTableEntry, WriterOptions,
};
use support::{archive, header_record, read_all, tail_table};

/// Writes a backup of `blocks` with the given frame target, and its seek table.
fn write_archive(blocks: &[Vec<u8>], frame_target: usize) -> (Vec<u8>, SeekTable) {
    let file = archive(blocks, frame_target);
    let mut reader = ArchiveReader::new(ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    reader.end();
    while reader.next_event().expect("event").is_some() {}
    let table = reader.seek_table().expect("seek table").clone();
    (file, table)
}

/// Every length-prefixed item of a CAR stream, as raw bodies.
fn items(stream: &[u8]) -> Vec<&[u8]> {
    let mut rest = stream;
    let mut items = Vec::new();
    while !rest.is_empty() {
        let (len, after) = car::decode_varint(rest)
            .expect("varint")
            .expect("whole varint");
        let len = len as usize;
        items.push(&after[..len]);
        rest = &after[len..];
    }
    items
}

#[test]
fn the_table_round_trips() {
    let table = SeekTable::new(vec![
        SeekTableEntry {
            compressed: 12,
            uncompressed: 34,
        },
        SeekTableEntry {
            compressed: 56,
            uncompressed: 78,
        },
    ]);
    let bytes = table.encode().expect("encode");
    assert_eq!(&bytes[..4], &car::seek_table::SKIPPABLE_MAGIC.to_le_bytes());
    assert_eq!(
        &bytes[bytes.len() - 4..],
        &car::seek_table::SEEKABLE_MAGIC.to_le_bytes()
    );
    assert_eq!(SeekTable::decode(&bytes).expect("decode"), table);
}

#[test]
fn a_resume_reads_exactly_the_rest() {
    let blocks: Vec<Vec<u8>> = (0..40u8).map(|i| vec![i; 200]).collect();
    let (file, table) = write_archive(&blocks, 512);
    assert!(table.len() > 2, "the file needs several frames");

    let whole = support::car_stream(&file);
    let whole_items = items(&whole);
    assert_eq!(support::blocks_of(&read_all(&file).expect("read")), blocks);

    for frame in 0..table.len() {
        let offsets = table.offsets(frame).expect("offsets");
        let rest = table.slice_from(&file, frame).expect("slice");
        let mut reader = FrameReader::new(64 << 20).expect("frame reader");
        reader.feed(rest).expect("feed");
        reader.end();
        let mut stream = Vec::new();
        while let Some((bytes, _)) = reader.next_frame().expect("frame") {
            stream.extend_from_slice(&bytes);
        }
        assert_eq!(
            stream,
            whole[offsets.uncompressed as usize..],
            "frame {frame} resumes at its uncompressed offset"
        );
        let pass = sections_before(&whole, offsets.uncompressed as usize);
        assert_eq!(
            items(&stream),
            whole_items[pass..],
            "frame {frame} resume yields whole sections, cut only at boundaries"
        );
    }
}

#[test]
fn a_resumed_slice_holds_frames_only_so_the_whole_table_still_weighs_it() {
    // The table describes every frame of the file, so a reader started at frame
    // one sees only the frames it was handed: a slice that carried the table
    // would weigh the file's three entries against the two frames left and
    // refuse it ("payload length mismatch"). The slice therefore stops at the
    // frames' end and the table stays the caller's.
    let blocks: Vec<Vec<u8>> = (0..40u8).map(|i| vec![i; 200]).collect();
    let (file, table) = write_archive(&blocks, 512);
    assert!(table.len() > 2, "the file needs several frames");
    let table_len = table.encode().expect("encode").len();
    let frames = &file[..file.len() - table_len];

    for frame in 1..table.len() {
        let rest = table.slice_from(&file, frame).expect("slice");
        let start = table.offsets(frame).expect("offsets").compressed as usize;
        assert_eq!(
            rest,
            &frames[start..],
            "frame {frame}: the slice is the frames from it, with no table"
        );

        let mut reader = FrameReader::new(64 << 20).expect("frame reader");
        reader.feed(rest).expect("feed");
        reader.end();
        let mut seen = 0;
        while let Some((_, entry)) = reader.next_frame().expect("frame") {
            // The entries the reader folds are the table's, from `frame` on.
            assert_eq!(
                entry,
                table.entries()[frame + seen],
                "frame {}: the reader closes frame {seen}",
                frame
            );
            seen += 1;
        }
        assert_eq!(seen, table.len() - frame, "frame {frame}: the rest reads");
        assert!(
            !reader.at_seek_table(),
            "frame {frame}: no table in the slice"
        );
        assert_eq!(
            reader.seen().count() as usize,
            table.len() - frame,
            "frame {frame}: the table's entries from here are what it saw"
        );
    }
}

/// How many items of `stream` start before `offset`.
fn sections_before(stream: &[u8], offset: usize) -> usize {
    let mut rest = stream;
    let mut count = 0;
    while !rest.is_empty() {
        let (len, after) = car::decode_varint(rest)
            .expect("varint")
            .expect("whole varint");
        let len = (rest.len() - after.len()) + len as usize;
        if stream.len() - rest.len() >= offset {
            break;
        }
        count += 1;
        rest = &rest[len..];
    }
    count
}

#[test]
fn offsets_name_each_frame_start() {
    let mut writer = FrameWriter::new(8, 3).expect("writer");
    let mut file = Vec::new();
    for index in 0..6u8 {
        file.extend(writer.section(&[index; 5]).expect("section").concat());
    }
    let (chunks, table) = writer.finish().expect("finish");
    file.extend(chunks.concat());

    let mut uncompressed = 0usize;
    for (frame, entry) in table.entries().iter().enumerate() {
        let offsets = table.offsets(frame).expect("offsets");
        assert_eq!(offsets.uncompressed as usize, uncompressed);
        let start = offsets.compressed as usize;
        let mut reader = FrameReader::new(64 << 20).expect("frame reader");
        reader.feed(&file[start..]).expect("feed");
        let (bytes, read) = reader.next_frame().expect("frame").expect("one frame");
        assert_eq!(read, *entry, "frame {frame} starts where the table says");
        assert_eq!(bytes.len(), entry.uncompressed as usize);
        uncompressed += entry.uncompressed as usize;
    }
    let end = table.offsets(table.len()).expect("end");
    assert_eq!(
        end.compressed as usize,
        file.len() - table.encode().expect("encode").len()
    );
    assert_eq!(end.uncompressed as usize, uncompressed);
}

#[test]
fn a_resume_frame_past_the_table_is_refused() {
    let table = SeekTable::new(vec![SeekTableEntry {
        compressed: 1,
        uncompressed: 1,
    }]);
    assert!(table.offsets(2).is_err());
    assert!(table.offsets(1).is_ok());
}

#[test]
fn a_damaged_table_is_refused() {
    let table = SeekTable::new(vec![SeekTableEntry {
        compressed: 10,
        uncompressed: 20,
    }]);
    let bytes = table.encode().expect("encode");

    let mut flipped = bytes.clone();
    flipped[0] ^= 0xff;
    assert!(SeekTable::decode(&flipped).is_err(), "magic");

    let mut short = bytes.clone();
    short.pop();
    assert!(SeekTable::decode(&short).is_err(), "footer");

    let mut descriptor = bytes.clone();
    let len = descriptor.len();
    descriptor[len - 5] = 0x80;
    assert!(
        SeekTable::decode(&descriptor).is_err(),
        "checksum flag is not used"
    );

    // Bits 0 and 1 are reserved too: this crate writes zero and reads zero.
    for bit in [0x01, 0x02, 0x03] {
        let mut descriptor = bytes.clone();
        let len = descriptor.len();
        descriptor[len - 5] = bit;
        assert!(
            SeekTable::decode(&descriptor).is_err(),
            "descriptor {bit:#04x} is not zero"
        );
    }
}

#[test]
fn a_table_with_a_huge_count_is_refused_not_overflowed() {
    // Seventeen bytes whose footer counts 2^29 pairs and whose payload length
    // matches what they hold, so the length check passes and the count is what is
    // refused: the count times an entry's eight bytes is more than the body
    // holds.
    let count = 0x2000_0000u32;
    // The payload is the footer alone, which is the length the header declares:
    // the length check passes, so the count is what is weighed.
    let payload = car::seek_table::FOOTER_LEN as u32;
    let mut bytes = car::seek_table::SKIPPABLE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&payload.to_le_bytes());
    bytes.extend_from_slice(&count.to_le_bytes());
    bytes.push(car::seek_table::DESCRIPTOR);
    bytes.extend_from_slice(&car::seek_table::SEEKABLE_MAGIC.to_le_bytes());
    assert_eq!(
        bytes.len(),
        car::seek_table::SKIPPABLE_HEADER_LEN + car::seek_table::FOOTER_LEN
    );
    match SeekTable::decode(&bytes) {
        Err(car::Error::SeekTable(reason)) => {
            assert_eq!(reason, "entry count mismatch", "the count is the refusal")
        }
        other => panic!("expected the count to be refused, got {other:?}"),
    }

    // On a 32-bit target `2^29 * 8` does not fit a `usize`, so the check must not
    // multiply into an overflow (a panic in debug, a wrapped zero that matches an
    // empty body in release); on a 64-bit one it does, and the entry-count check
    // above is what refuses it there.
    let count = usize::try_from(count).expect("a 32-bit usize holds the count");
    let fits = count.checked_mul(car::seek_table::ENTRY_LEN).is_some();
    assert_eq!(
        fits,
        usize::BITS > 32,
        "the count overflows a 32-bit usize, which is the case the reader checks"
    );
}

#[test]
fn a_table_that_does_not_match_the_frames_is_refused() {
    let blocks: Vec<Vec<u8>> = (0..10u8).map(|i| vec![i; 300]).collect();
    let file = archive(&blocks, 512);

    // A table whose first frame claims another uncompressed size leaves the
    // blocks readable but the offsets wrong.
    let table = SeekTable::decode(&tail_table(&file)).expect("table");
    let table_len = table.encode().expect("encode").len();
    let mut tampered = file.clone();
    let start = tampered.len() - table_len + car::seek_table::SKIPPABLE_HEADER_LEN;
    let size = u32::from_le_bytes(
        tampered[start + 4..start + 8]
            .try_into()
            .expect("four bytes"),
    );
    tampered[start + 4..start + 8].copy_from_slice(&(size + 1).to_le_bytes());
    match read_all(&tampered) {
        Err(car::Error::SeekTableMismatch) => {}
        other => panic!("expected a seek table mismatch, got {other:?}"),
    }
}

#[test]
fn a_whole_archive_reads_back_with_its_table() {
    let mut writer = ArchiveWriter::new(WriterOptions {
        frame_target: 256,
        ..WriterOptions::default()
    })
    .expect("writer");
    let mut chunks = writer.header(&header_record()).expect("header");
    let cid = record_cid(b"a block").expect("cid");
    chunks.extend(writer.block(&cid, b"a block").expect("block"));
    let finish = writer.finish().expect("finish");
    chunks.extend(finish.chunks);
    let file = chunks.concat();
    assert_eq!(read_all(&file).expect("read").len(), 4);
}
