//! The sample archive CI hands to `zstd -d` and go-car's `car ls`.
//!
//! Its frame target is small on purpose: the sample must hold several frames,
//! since joining independent frames is the format's whole point.

mod support;

use car::{record_cid, ArchiveWriter, DocRecord, Record, WriterOptions};

/// How many length-prefixed items a CAR stream holds, its header included.
fn sections(stream: &[u8]) -> usize {
    let mut sections = car::SectionReader::new(32 << 20);
    sections.push(stream.to_vec());
    assert!(sections.take_header().expect("header").is_some());
    let mut count = 1;
    while sections.next_section().expect("section").is_some() {
        count += 1;
    }
    count
}

/// The blocks the sample holds.
const SAMPLE_BLOCKS: usize = 9;
/// The sections the CAR stream holds: its own header, the backup header record,
/// the blocks, the document entry and the trailer.
const SAMPLE_SECTIONS: usize = SAMPLE_BLOCKS + 4;
/// The lines `car ls` prints: every section but the CAR header, which names no
/// block.
const SAMPLE_LISTED: usize = SAMPLE_SECTIONS - 1;

/// The frame target of the sample: small enough for several frames.
const SAMPLE_FRAME_TARGET: usize = 4 << 10;

#[test]
fn a_sample_archive_is_written() {
    let mut writer = ArchiveWriter::new(WriterOptions {
        frame_target: SAMPLE_FRAME_TARGET,
        ..WriterOptions::default()
    })
    .expect("writer");
    let mut chunks = writer.header(&support::header_record()).expect("header");

    // Nine blocks, of the sizes a real backup has.
    for index in 0..SAMPLE_BLOCKS {
        let block = "defra block payload ".repeat(64 + index * 37);
        let cid = record_cid(block.as_bytes()).expect("cid");
        chunks.extend(writer.block(&cid, block.as_bytes()).expect("block"));
    }

    let genesis = record_cid(b"genesis").expect("cid");
    let collection = record_cid(b"collection").expect("cid");
    let record = Record::Doc(DocRecord::new(genesis, collection, vec![genesis], None));
    chunks.extend(writer.record(&record).expect("record"));
    chunks.extend(writer.finish().expect("finish").chunks);

    let file = chunks.concat();
    // The file reads back with every block and the record.
    let events = support::read_all(&file).expect("read");
    assert_eq!(support::blocks_of(&events).len(), SAMPLE_BLOCKS);
    assert!(events
        .iter()
        .any(|event| matches!(event, car::Event::Record(_))));

    assert_eq!(
        sections(&support::car_stream(&file)),
        SAMPLE_SECTIONS,
        "the sample lists the blocks and its three records"
    );

    // The seek table's frame count: the CI job reads it, and the sample must
    // hold more than one frame for `zstd -d` to join anything.
    let mut reader = car::ArchiveReader::new(car::ReaderOptions::default()).expect("reader");
    reader.feed(&file).expect("feed");
    reader.end();
    while reader.next_event().expect("event").is_some() {}
    let table = reader.seek_table().expect("seek table");
    let frames = table.len();
    assert!(frames > 1, "the sample holds {frames} frame(s)");

    if let Some(path) = std::env::var_os("CAR_SAMPLE_OUT") {
        std::fs::write(&path, &file).expect("write the sample");
        // The header record's CID, which is the CAR header's single root: the
        // CI job compares go-car's `car root` answer against it.
        let root = writer.header_cid().expect("the header is written");
        std::fs::write(format!("{}.root", path.to_string_lossy()), root.to_string())
            .expect("write the root");
        // go-car's `car ls` lists one line per section; the CI job compares
        // against this count.
        std::fs::write(
            format!("{}.sections", path.to_string_lossy()),
            SAMPLE_LISTED.to_string(),
        )
        .expect("write the section count");
        std::fs::write(
            format!("{}.frames", path.to_string_lossy()),
            frames.to_string(),
        )
        .expect("write the frame count");
    }
}
