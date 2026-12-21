//! Shared helpers: building sections, archives and reading a file back.
//!
//! Each test binary compiles its own copy, so a helper one binary does not call
//! is not dead code.
#![allow(dead_code)]

use car::{
    record_cid, ArchiveReader, ArchiveWriter, Error, Event, FrameReader, ReaderOptions,
    WriterOptions,
};

/// The bytes of one length-prefixed item: its length, then the item.
pub fn section(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    car::encode_varint(body.len() as u64, &mut out);
    out.extend_from_slice(body);
    out
}

/// Writer options at the library defaults, with the given frame target.
pub fn options(frame_target: usize) -> WriterOptions {
    WriterOptions {
        frame_target,
        ..WriterOptions::default()
    }
}

/// Writes an archive of one header and the given blocks, with the given frame
/// target, and returns the file's bytes.
pub fn archive(blocks: &[Vec<u8>], frame_target: usize) -> Vec<u8> {
    archive_with(blocks, &[], options(frame_target))
}

/// Writes an archive of one header, the given blocks and the given records.
pub fn archive_with(
    blocks: &[Vec<u8>],
    records: &[car::Record],
    options: WriterOptions,
) -> Vec<u8> {
    let mut writer = ArchiveWriter::new(options).expect("writer");
    let mut out = writer.header(&header_record()).expect("header");
    for block in blocks {
        let cid = record_cid(block).expect("block hashes");
        out.extend(writer.block(&cid, block).expect("block"));
    }
    for record in records {
        out.extend(writer.record(record).expect("record"));
    }
    out.extend(writer.finish().expect("finish").chunks);
    out.concat()
}

/// A header record for a full backup.
pub fn header_record() -> car::HeaderRecord {
    car::HeaderRecord::new(
        car::BackupKind::Full,
        1_700_000_000_000,
        vec!["Book".to_string()],
        "12D3KooWPeer".to_string(),
        Vec::new(),
    )
}

/// The decompressed CAR stream of a file, frame by frame.
pub fn car_stream(file: &[u8]) -> Vec<u8> {
    let mut reader = FrameReader::new(ReaderOptions::default().max_frame).expect("frame reader");
    reader.feed(file).expect("feed");
    reader.end();
    let mut stream = Vec::new();
    while let Some((frame, _)) = reader.next_frame().expect("frame") {
        stream.extend_from_slice(&frame);
    }
    stream
}

/// Reads a whole file in slices of `chunk` bytes, then to its end.
pub fn read_in_chunks(file: &[u8], chunk: usize) -> Result<Vec<Event>, Error> {
    let mut reader = ArchiveReader::new(ReaderOptions::default())?;
    let mut events = Vec::new();
    for slice in file.chunks(chunk.max(1)) {
        reader.feed(slice)?;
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

/// Reads a whole file, feeding it a chunk at a time and draining the events
/// between chunks, which is the discipline the reader's input bound asks for.
pub fn read_all(file: &[u8]) -> Result<Vec<Event>, Error> {
    read_in_chunks(file, 64 << 10)
}

/// The blocks a file's events hold, in order.
pub fn blocks_of(events: &[Event]) -> Vec<Vec<u8>> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Block { bytes, .. } => Some(bytes.clone()),
            _ => None,
        })
        .collect()
}

/// A section body: the CID's bytes, then the payload.
pub fn cided(cid: &cid::Cid, bytes: &[u8]) -> Vec<u8> {
    let mut body = cid.to_bytes();
    body.extend_from_slice(bytes);
    body
}

/// What a hand-built file holds after its last section.
#[derive(Debug, Clone, Copy)]
pub enum Tail {
    /// The seek table a good file ends with.
    SeekTable,
    /// Nothing after the last section.
    Nothing,
}

/// A hand-built backup file, so a test can write a section or a trailer the
/// writer would refuse.
///
/// The trailer is computed over the header and `body` unless `trailer` names
/// one instead; `target` is the frame size.
pub fn build(
    header: &car::HeaderRecord,
    body: &[(cid::Cid, Vec<u8>)],
    trailer: Option<car::TrailerRecord>,
    target: usize,
    tail: Tail,
) -> Vec<u8> {
    let mut digest = car::TrailerDigest::new();
    let header_bytes = header.encode().expect("header encodes");
    let header_cid = record_cid(&header_bytes).expect("header hashes");
    let car_header = car::CarHeader::new(header_cid)
        .encode()
        .expect("car header");
    digest.section(&header_cid, header_bytes.len());
    for (cid, bytes) in body {
        digest.section(cid, bytes.len());
    }
    let trailer = trailer.unwrap_or_else(|| digest.trailer());
    let trailer_bytes = trailer.encode().expect("trailer encodes");
    let trailer_cid = record_cid(&trailer_bytes).expect("trailer hashes");

    let pieces = vec![
        section(&car_header),
        section(&cided(&header_cid, &header_bytes)),
    ];
    let mut pieces = pieces;
    for (cid, bytes) in body {
        pieces.push(section(&cided(cid, bytes)));
    }
    pieces.push(section(&cided(&trailer_cid, &trailer_bytes)));
    let mut file = framed(&pieces, target);
    if matches!(tail, Tail::Nothing) {
        let len = tail_table(&file).len();
        file.truncate(file.len() - len);
    }
    file
}

/// Frames the raw pieces, then appends the seek table.
pub fn framed(pieces: &[Vec<u8>], target: usize) -> Vec<u8> {
    let mut writer = car::FrameWriter::new(target, 3).expect("frame writer");
    let mut chunks = Vec::new();
    for piece in pieces {
        chunks.extend(writer.section(piece).expect("piece"));
    }
    chunks.extend(writer.finish().expect("finish").0);
    chunks.concat()
}

/// The seek table bytes off the end of a file.
pub fn tail_table(file: &[u8]) -> Vec<u8> {
    let footer = &file[file.len() - car::seek_table::FOOTER_LEN..];
    let count = u32::from_le_bytes(footer[..4].try_into().expect("four bytes")) as usize;
    let len = car::seek_table::SKIPPABLE_HEADER_LEN
        + count * car::seek_table::ENTRY_LEN
        + car::seek_table::FOOTER_LEN;
    file[file.len() - len..].to_vec()
}

/// The compressed slices of each frame, from the file's own seek table.
pub fn frame_slices(file: &[u8]) -> Vec<(usize, usize)> {
    let table = car::SeekTable::decode(&tail_table(file)).expect("table");
    (0..table.len())
        .map(|frame| {
            let start = table.offsets(frame).expect("offsets").compressed as usize;
            let end = table.offsets(frame + 1).expect("offsets").compressed as usize;
            (start, end)
        })
        .collect()
}

/// Where the frames end, which is where the seek table starts.
pub fn frames_end(file: &[u8]) -> usize {
    file.len() - tail_table(file).len()
}

/// The CIDv0 of `bytes`: a SHA-256 multihash with no version or codec, the
/// shape `ipfs dag export` writes for a dag-pb block.
pub fn cidv0(bytes: &[u8]) -> cid::Cid {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(bytes);
    let hash = cid::multihash::Multihash::wrap(0x12, &digest).expect("multihash");
    cid::Cid::new_v0(hash).expect("cidv0")
}

/// A CARv1 header's DAG-CBOR bytes: its version and the roots it names.
pub fn car_header(roots: Vec<cid::Cid>) -> Vec<u8> {
    car_header_version(1, roots)
}

/// A CAR header's DAG-CBOR bytes of any version, so a test can write the CARv2
/// header a foreign file starts with.
pub fn car_header_version(version: u64, roots: Vec<cid::Cid>) -> Vec<u8> {
    let mut map = std::collections::BTreeMap::new();
    map.insert(
        "roots".to_string(),
        ipld_core::ipld::Ipld::List(roots.into_iter().map(ipld_core::ipld::Ipld::Link).collect()),
    );
    map.insert(
        "version".to_string(),
        ipld_core::ipld::Ipld::Integer(version as i128),
    );
    serde_ipld_dagcbor::to_vec(&ipld_core::ipld::Ipld::Map(map)).expect("car header")
}

/// A zstd frame of `bytes` the way the `zstd` tool writes one: its content
/// checksum and its size in the header.
pub fn zstd_frame(bytes: &[u8]) -> Vec<u8> {
    let mut compressor = zstd::bulk::Compressor::new(3).expect("compressor");
    compressor
        .set_parameter(zstd::zstd_safe::CParameter::ChecksumFlag(true))
        .expect("checksum flag");
    compressor
        .set_parameter(zstd::zstd_safe::CParameter::ContentSizeFlag(true))
        .expect("content size flag");
    compressor.compress(bytes).expect("compress")
}
