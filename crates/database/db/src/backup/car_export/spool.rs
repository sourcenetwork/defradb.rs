//! A parent chain's entries as an export's caller sends them over HTTP
//! (`defra.backup.car.incremental`): one
//! document or collection entry a frame, a length prefix then its record, each
//! file's frames behind a boundary frame, so a node reads them as they arrive
//! and a spool replays one file's entries for each of the export's passes.
//!
//! Each frame is `[u32 big-endian length][one byte kind][DAG-CBOR record]`, the
//! kind `1` for a document entry, `2` for a collection entry, `3` for a file's
//! boundary, its entries following it up to the next boundary, and `4` for the
//! body's end. A spool holds the frames on disk, so the export opens each
//! file's range as many times as it has passes and still never holds the chain.
//!
//! A frame's length counts its kind byte and its record: a frame with no bytes
//! after its length, or one longer than a record may be, is refused before it
//! is read, so a body of a few bytes, or one naming a frame of 4 GiB, costs
//! neither a panic nor the allocation. A body that stops before its end frame
//! is refused too: a chain body cut short is never read as a shorter chain.

use std::path::Path;
use std::sync::Arc;

use car::{Event, Record, RecordKind};
use cid::Cid;

use super::chain::{ChainDocs, ChainEntry, ChainSource};
use super::file_chain::{open, replay_cursor};
use crate::backup::BackupError;

/// A request frame's kind: the JSON request and the parent headers.
const REQUEST: u8 = 0;
/// A document entry's frame kind.
const DOC: u8 = 1;
/// A collection entry's frame kind.
const COLL: u8 = 2;
/// A parent file's boundary: the entries after it, up to the next, are its own.
const FILE: u8 = 3;
/// The body's end: the last frame, after the last file's entries.
const END: u8 = 4;

/// The longest record a frame may hold: one section's bytes
/// (`defra.backup.car.format.records`).
const MAX_RECORD: usize = car::MAX_SECTION;
/// The longest a frame's length may be: its record and its kind byte.
const MAX_FRAME: usize = MAX_RECORD + 1;

/// Writes the parent file at `path` to `sink`: its boundary, then its entries,
/// so a chain of them keeps each file's range apart, each read on `pool` (the
/// process default pool without one).
pub async fn write_file(
    path: &Path,
    expected: Option<Cid>,
    identities: Option<&crate::backup::Identities>,
    sink: &mut dyn super::emit::Emit,
    pool: Option<&workers::Pool>,
) -> crate::Result<()> {
    frame(sink, FILE, &[]).await?;
    write_entries(path, expected, identities, sink, pool).await
}

/// Writes the entries of the parent file at `path` as frames to `sink`: what a
/// node spools after a file's boundary.
async fn write_entries(
    path: &Path,
    expected: Option<Cid>,
    identities: Option<&crate::backup::Identities>,
    sink: &mut dyn super::emit::Emit,
    pool: Option<&workers::Pool>,
) -> crate::Result<()> {
    let file = open(path).await?;
    let mut file = replay_cursor(file, path, expected, identities, pool).await?;
    while let Some(event) = file.next().await? {
        match event {
            Event::Record(Record::Doc(doc)) => {
                let bytes = Record::Doc(doc).encode().map_err(BackupError::from)?;
                frame(sink, DOC, &bytes).await?;
            }
            Event::Record(Record::Coll(coll)) => {
                let bytes = Record::Coll(coll).encode().map_err(BackupError::from)?;
                frame(sink, COLL, &bytes).await?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Writes the entries of an already-checked source to `sink` as frames: its
/// boundary, then its entries, from the same open handle the source was
/// checked from, so a path replaced after the check cannot change the body.
pub async fn write_source(
    source: &dyn super::chain::ChainSource,
    sink: &mut dyn super::emit::Emit,
) -> crate::Result<()> {
    frame(sink, FILE, &[]).await?;
    let mut docs = source.docs();
    while let Some(entry) = docs.next().await? {
        match entry {
            super::chain::ChainEntry::Doc(doc) => {
                let bytes = Record::Doc(doc).encode().map_err(BackupError::from)?;
                frame(sink, DOC, &bytes).await?;
            }
            super::chain::ChainEntry::Coll {
                collection_id,
                heads,
            } => {
                let bytes = Record::Coll(car::CollRecord::new(collection_id, heads))
                    .encode()
                    .map_err(BackupError::from)?;
                frame(sink, COLL, &bytes).await?;
            }
        }
    }
    Ok(())
}

/// One frame, as [`read_frame`] reads it back.
async fn frame(sink: &mut dyn super::emit::Emit, kind: u8, bytes: &[u8]) -> crate::Result<()> {
    let len = u32::try_from(bytes.len() + 1).map_err(|_| {
        BackupError::Corrupt("a parent entry is larger than a frame can name".to_owned())
    })?;
    sink.write(&len.to_be_bytes()).await?;
    sink.write(&[kind]).await?;
    sink.write(bytes).await
}

/// Writes the request frame: the JSON request and the parent headers.
pub async fn write_request(sink: &mut dyn super::emit::Emit, request: &[u8]) -> crate::Result<()> {
    frame(sink, REQUEST, request).await
}

/// Writes the body's end frame, after the last parent file's entries: a body
/// without one is cut short, and refused (`defra.backup.car.incremental`).
pub async fn write_end(sink: &mut dyn super::emit::Emit) -> crate::Result<()> {
    frame(sink, END, &[]).await
}

/// The request a chain body opens with, and its parent headers.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChainRequest {
    /// The JSON export request, as a chain-less request's body holds it.
    pub request: serde_json::Value,
    /// Each parent file's header, full backup first.
    pub parents: Vec<ParentHeader>,
}

/// A chain body as it arrives: the request frame and the parent entries,
/// spooled to a file, so the export opens each file of it once per pass and
/// never holds the chain.
///
/// The file has no name: a chain body holds its parents' plaintext entries,
/// and one with a name would outlive a process that died holding it
/// (`defra.backup.car.incremental`).
pub struct ChainSpool {
    file: nuclei::Handle<std::fs::File>,
    offset: u64,
}

impl ChainSpool {
    /// A spool on an unnamed scratch file, freed when it is dropped.
    pub async fn temp() -> crate::Result<Self> {
        let unnamed = tempfile::tempfile().map_err(spool_error)?;
        let file = nuclei::Handle::new(unnamed).map_err(spool_error)?;
        Ok(Self { file, offset: 0 })
    }

    /// Appends bytes as they arrive.
    pub async fn append(&mut self, bytes: &[u8]) -> crate::Result<()> {
        self.file
            .write_all_at(bytes, self.offset)
            .await
            .map_err(spool_error)?;
        self.offset += bytes.len() as u64;
        Ok(())
    }

    /// The spool's file, for the caller that sends it: a chain body is sent as
    /// it was spooled.
    pub fn file(&self) -> &nuclei::fs::File {
        &self.file
    }

    /// The spool's file, given to the caller that sends it: the body streams
    /// out of it and the file goes with the stream.
    pub fn into_file(self) -> nuclei::fs::File {
        self.file
    }

    /// The request the body opens with, and the parent headers.
    pub async fn request(&self) -> crate::Result<ChainRequest> {
        read_request(&self.file).await
    }

    /// The parent files' entries, one source a file, for as long as the spool
    /// is kept: an export streams its response after the request that spooled
    /// it has answered, so the spool goes with the sources.
    pub async fn into_sources(self, parents: usize) -> crate::Result<Vec<Arc<dyn ChainSource>>> {
        // The cursors read through the one handle the spool holds, so the file
        // is never opened again: an unnamed file has no name to open.
        SpoolSource {
            file: Arc::new(self.file),
            range: (0, u64::MAX),
            length: self.offset,
        }
        .split(parents)
        .await
    }
}

#[async_trait::async_trait]
impl super::emit::Emit for ChainSpool {
    async fn write(&mut self, chunk: &[u8]) -> crate::Result<()> {
        self.append(chunk).await
    }
}

fn spool_error(error: std::io::Error) -> BackupError {
    BackupError::Corrupt(format!("spooling a parent chain: {error}"))
}

/// A spool file's entries, one source a parent file.
pub struct SpoolSource {
    file: Arc<nuclei::fs::File>,
    /// The frames of the one parent file this source reads.
    range: (u64, u64),
    /// The spool file's whole length, checked against the frames read.
    length: u64,
}

impl SpoolSource {
    /// One source a parent file, in the order the files were spooled. A file's
    /// range runs from after its boundary frame to the next file's boundary,
    /// the request frame before the first file left out, and the body must end
    /// with its end frame: one that stops before it is refused, never read as a
    /// chain with fewer entries.
    async fn split(self, parents: usize) -> crate::Result<Vec<Arc<dyn ChainSource>>> {
        let length = self.length;
        let mut offset = 0u64;
        let mut ranges: Vec<(u64, u64)> = Vec::new();
        let mut files = 0usize;
        let mut ended = false;
        while let Some((kind, start, end)) = skip_frame(&self.file, &mut offset).await? {
            if end > length {
                return Err(
                    BackupError::Corrupt("a parent entry's frame is cut short".to_owned()).into(),
                );
            }
            match kind {
                FILE => {
                    files += 1;
                    if files <= parents {
                        // The file before ends where this one's boundary begins;
                        // this one holds the entries after it.
                        if let Some((_, file_end)) = ranges.last_mut() {
                            *file_end = start;
                        }
                        ranges.push((offset, u64::MAX));
                    }
                }
                END => {
                    if end != start + 5 {
                        return Err(BackupError::Corrupt(
                            "a chain body's end frame holds a payload".to_owned(),
                        )
                        .into());
                    }
                    if end != length {
                        return Err(BackupError::Corrupt(
                            "a chain body has bytes after its end".to_owned(),
                        )
                        .into());
                    }
                    if let Some((_, file_end)) = ranges.last_mut() {
                        *file_end = start;
                    }
                    ended = true;
                    break;
                }
                _ => {}
            }
        }
        if !ended {
            return Err(BackupError::Corrupt(
                "a chain body is cut short before its end".to_owned(),
            )
            .into());
        }
        if files != parents {
            return Err(BackupError::Corrupt(format!(
                "an incremental backup names {parents} parents but its body holds {files} files"
            ))
            .into());
        }
        Ok(ranges
            .into_iter()
            .map(|(start, end)| {
                Arc::new(SpoolSource {
                    file: Arc::clone(&self.file),
                    range: (start, end),
                    length,
                }) as Arc<dyn ChainSource>
            })
            .collect())
    }
}

impl ChainSource for SpoolSource {
    fn docs(&self) -> Box<dyn ChainDocs> {
        Box::new(SpoolDocs {
            file: Arc::clone(&self.file),
            offset: self.range.0,
            end: self.range.1,
        })
    }
}

/// A spool file read a frame at a time, between `offset` and `end`, through the
/// handle the spool holds.
struct SpoolDocs {
    file: Arc<nuclei::fs::File>,
    offset: u64,
    end: u64,
}

#[async_trait::async_trait]
impl ChainDocs for SpoolDocs {
    async fn next(&mut self) -> crate::Result<Option<ChainEntry>> {
        if self.offset >= self.end {
            return Ok(None);
        }
        let Some((kind, bytes)) = read_frame(&self.file, &mut self.offset).await? else {
            return Err(BackupError::Corrupt(
                "a chain body is cut short before its end".to_owned(),
            )
            .into());
        };
        let kind = match kind {
            REQUEST => {
                return Err(BackupError::Corrupt(
                    "a parent entry's frame holds the request".to_owned(),
                )
                .into())
            }
            DOC => RecordKind::Doc,
            COLL => RecordKind::Coll,
            other => {
                return Err(BackupError::Corrupt(format!(
                    "a parent entry's frame names kind {other}"
                ))
                .into())
            }
        };
        match Record::decode(&bytes, kind).map_err(BackupError::from)? {
            Record::Doc(doc) => Ok(Some(ChainEntry::Doc(doc))),
            Record::Coll(coll) => Ok(Some(ChainEntry::Coll {
                collection_id: coll.collection_id,
                heads: coll.heads,
            })),
            other => Err(BackupError::Corrupt(format!(
                "a parent entry's frame holds a {} record",
                other.kind().as_str()
            ))
            .into()),
        }
    }
}

/// One frame at `offset`, its kind (`0` the request, `1` a document entry, `2` a
/// collection entry, `3` a file's boundary, `4` the body's end) and bytes,
/// `None` at the spool's end.
async fn read_frame(
    file: &nuclei::fs::File,
    offset: &mut u64,
) -> crate::Result<Option<(u8, Vec<u8>)>> {
    let Some(len) = read_len(file, *offset).await? else {
        return Ok(None);
    };
    *offset += 4;
    if len == 0 {
        return Err(BackupError::Corrupt("a parent entry's frame is empty".to_owned()).into());
    }
    if len > MAX_FRAME {
        return Err(too_long());
    }
    let Some(frame) = read_exact(file, *offset, len).await? else {
        return Err(BackupError::Corrupt("a parent entry's frame is cut short".to_owned()).into());
    };
    *offset += len as u64;
    match frame[0] {
        REQUEST | DOC | COLL | FILE => Ok(Some((frame[0], frame[1..].to_vec()))),
        other => {
            Err(BackupError::Corrupt(format!("a parent entry's frame names kind {other}")).into())
        }
    }
}

/// The kind of the frame at `offset`, its start, and where it ends; moving past
/// it without reading its record. `None` at the file's end.
async fn skip_frame(
    file: &nuclei::fs::File,
    offset: &mut u64,
) -> crate::Result<Option<(u8, u64, u64)>> {
    let start = *offset;
    let Some(len) = read_len(file, *offset).await? else {
        return Ok(None);
    };
    if len == 0 {
        return Err(BackupError::Corrupt("a parent entry's frame is empty".to_owned()).into());
    }
    let Some(kind) = read_exact(file, *offset + 4, 1).await? else {
        return Err(BackupError::Corrupt("a parent entry's frame is cut short".to_owned()).into());
    };
    let end = *offset + 4 + len as u64;
    *offset = end;
    Ok(Some((kind[0], start, end)))
}

/// The length a frame's four-byte prefix names, refused when it is past what a
/// frame may hold; `None` at the file's end.
async fn read_len(file: &nuclei::fs::File, offset: u64) -> crate::Result<Option<usize>> {
    let Some(prefix) = read_exact(file, offset, 4).await? else {
        return Ok(None);
    };
    let len = u32::from_be_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as usize;
    if len > MAX_FRAME {
        return Err(too_long());
    }
    Ok(Some(len))
}

/// The refusal of a frame past what a record may take, before it is read.
fn too_long() -> crate::Error {
    BackupError::Corrupt(format!(
        "a parent entry's frame is larger than the {MAX_RECORD} bytes a record may take"
    ))
    .into()
}

/// Exactly `len` bytes of `file` from `offset`, `None` at its end. Reads into
/// the buffer it returns, once.
async fn read_exact(
    file: &nuclei::fs::File,
    offset: u64,
    len: usize,
) -> crate::Result<Option<Vec<u8>>> {
    let (read, mut bytes) = file.read_at_owned(Vec::with_capacity(len), offset).await;
    let read = read.map_err(|error| {
        BackupError::Corrupt(format!("failed to read the chain body's spool: {error}"))
    })?;
    if read < len {
        return Ok(None);
    }
    bytes.truncate(len);
    Ok(Some(bytes))
}

/// A parent file's header and trailer, as a client sends them ahead of its
/// entries: the trailer CID and what an incremental is checked against, in
/// text.
#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct ParentHeader {
    /// The trailer CID.
    pub trailer: String,
    /// `full` or `incremental`.
    pub kind: String,
    /// The parent trailer CIDs, full backup first.
    #[serde(default)]
    pub parents: Vec<String>,
    /// The collections chosen, empty for every collection.
    #[serde(default)]
    pub collections: Vec<String>,
    /// The peer ID of the node that made the file.
    pub node: String,
}

impl ChainRequest {
    /// Builds the export's chain from the spooled body: the headers, and the
    /// entries the spool replays.
    pub fn chain(
        &self,
        sources: Vec<std::sync::Arc<dyn ChainSource>>,
    ) -> crate::Result<super::chain::ChainInput> {
        let headers = self
            .parents
            .iter()
            .map(super::spool::ParentHeader::chain_header)
            .collect::<crate::Result<Vec<_>>>()?;
        Ok(super::chain::ChainInput::new(headers, sources))
    }
}

impl From<&super::chain::ChainHeader> for ParentHeader {
    fn from(header: &super::chain::ChainHeader) -> Self {
        Self {
            trailer: header.trailer.to_string(),
            kind: match header.kind {
                car::BackupKind::Full => "full".to_owned(),
                car::BackupKind::Incremental => "incremental".to_owned(),
            },
            parents: header.parents.iter().map(ToString::to_string).collect(),
            collections: header.collections.clone(),
            node: header.node.clone(),
        }
    }
}

impl ParentHeader {
    /// The header, as the node's chain check reads it.
    pub(super) fn chain_header(&self) -> crate::Result<super::chain::ChainHeader> {
        let parse = |cid: &str| {
            Cid::try_from(cid).map_err(|error| {
                BackupError::Corrupt(format!(
                    "a parent header names a CID that does not parse: {error}"
                ))
            })
        };
        let kind = match self.kind.as_str() {
            "full" => car::BackupKind::Full,
            "incremental" => car::BackupKind::Incremental,
            other => {
                return Err(
                    BackupError::Corrupt(format!("a parent header names kind {other}")).into(),
                )
            }
        };
        let parents = self
            .parents
            .iter()
            .map(|cid| parse(cid))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(super::chain::ChainHeader::new(
            parse(&self.trailer)?,
            kind,
            parents,
            self.collections.clone(),
            self.node.clone(),
        ))
    }
}

/// Reads the request frame a chain body opens with: the JSON request and the
/// parent headers.
async fn read_request(file: &nuclei::fs::File) -> crate::Result<ChainRequest> {
    let mut offset = 0u64;
    let Some((kind, bytes)) = read_frame(file, &mut offset).await? else {
        return Err(BackupError::Corrupt("a chain body is empty".to_owned()).into());
    };
    if kind != 0 {
        return Err(
            BackupError::Corrupt("a chain body does not open with its request".to_owned()).into(),
        );
    }
    serde_json::from_slice(&bytes).map_err(|error| {
        BackupError::Corrupt(format!("a chain body's request does not parse: {error}")).into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_bytes(kind: u8, payload: &[u8]) -> Vec<u8> {
        let len = (payload.len() + 1) as u32;
        let mut bytes = len.to_be_bytes().to_vec();
        bytes.push(kind);
        bytes.extend_from_slice(payload);
        bytes
    }

    async fn split(
        body: &[u8],
        parents: usize,
    ) -> crate::Result<Vec<std::sync::Arc<dyn ChainSource>>> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chain");
        std::fs::write(&path, body).unwrap();
        let file = crate::backup::car_export::file_chain::open(&path)
            .await
            .unwrap();
        let source = SpoolSource {
            file,
            range: (0, u64::MAX),
            length: body.len() as u64,
        };
        source.split(parents).await
    }

    #[test]
    fn a_body_naming_more_files_than_parents_is_refused_before_storing_them() {
        workers::block_on(async {
            let mut body = frame_bytes(REQUEST, b"{}");
            for _ in 0..3 {
                body.extend(frame_bytes(FILE, &[]));
                body.extend(frame_bytes(DOC, b"x"));
            }
            body.extend(frame_bytes(END, &[]));
            let error = split(&body, 1).await.err().expect("the count differs");
            assert!(
                error
                    .to_string()
                    .contains("names 1 parents but its body holds 3 files"),
                "unexpected error: {error}"
            );
        })
        .unwrap();
    }

    #[test]
    fn an_end_frame_with_a_payload_or_trailing_bytes_is_refused() {
        workers::block_on(async {
            let mut payload_end = frame_bytes(REQUEST, b"{}");
            payload_end.extend(frame_bytes(FILE, &[]));
            payload_end.extend(frame_bytes(END, b"x"));
            assert!(split(&payload_end, 1).await.is_err());

            let mut trailing = frame_bytes(REQUEST, b"{}");
            trailing.extend(frame_bytes(FILE, &[]));
            trailing.extend(frame_bytes(END, &[]));
            trailing.push(0);
            assert!(split(&trailing, 1).await.is_err());
        })
        .unwrap();
    }

    /// A parent's entries are written from the one open handle whose trailer
    /// was checked, never a second open that a replaced path could change
    /// (`defra.backup.car.incremental`).
    #[test]
    #[mantra_macros::req_test("defra.backup.car.incremental")]
    fn write_file_reads_a_parent_through_the_one_handle_it_checked() {
        workers::block_on(async {
            use std::sync::atomic::Ordering;

            use cid::multihash::Multihash;
            use sha2::Digest as _;

            use super::super::file_chain::testing::{ARMED, OPENS, WATCHED};

            let cid = |seed: u8| {
                let digest = sha2::Sha256::digest([seed]);
                Cid::new_v1(
                    car::DAG_CBOR_CODEC,
                    Multihash::wrap(0x12, &digest).expect("a 32-byte digest"),
                )
            };
            let mut writer = car::ArchiveWriter::new(car::WriterOptions::default()).unwrap();
            let header = car::HeaderRecord::new(
                car::BackupKind::Full,
                0,
                Vec::new(),
                "peer".to_owned(),
                Vec::new(),
            );
            let mut file = writer.header(&header).unwrap().concat();
            file.extend(
                writer
                    .record(&Record::Doc(car::DocRecord::new(
                        cid(1),
                        cid(2),
                        vec![cid(1)],
                        None,
                    )))
                    .unwrap()
                    .concat(),
            );
            let finish = writer.finish().unwrap();
            file.extend(finish.chunks.concat());
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("parent.car");
            std::fs::write(&path, &file).unwrap();

            struct Sink;
            #[async_trait::async_trait]
            impl super::super::emit::Emit for Sink {
                async fn write(&mut self, _chunk: &[u8]) -> crate::Result<()> {
                    Ok(())
                }
            }
            struct Clear;
            impl Drop for Clear {
                fn drop(&mut self) {
                    ARMED.store(false, Ordering::Relaxed);
                    WATCHED.lock().unwrap().take();
                }
            }
            *WATCHED.lock().unwrap() = Some(path.clone());
            OPENS.store(0, Ordering::Relaxed);
            ARMED.store(true, Ordering::Relaxed);
            let _clear = Clear;
            let mut sink = Sink;
            write_file(&path, Some(finish.trailer), None, &mut sink, None)
                .await
                .expect("the parent spools");
            let opened = OPENS.load(Ordering::Relaxed);
            assert_eq!(opened, 1, "a parent was opened more than once");
        })
        .unwrap();
    }
}
