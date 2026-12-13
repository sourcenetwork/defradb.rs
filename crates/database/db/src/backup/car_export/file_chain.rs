//! A parent file read from disk, one frame at a time
//! (`defra.backup.car.incremental`): what the CLI, FFI and a test hand an
//! incremental export, one source a file, and what `compact` reads a chain
//! with.
//!
//! A file is opened and read a frame at a time and held not at all but the
//! entry being looked at. [`read_headers`] reads every file of a chain's header
//! and trailer, small and once, so a chain is checked before an export's first
//! byte.

use std::path::{Path, PathBuf};

use car::{ArchiveReader, Event, HeaderRecord, ReaderOptions, Record};
use cid::Cid;

use super::chain::{ChainDocs, ChainEntry, ChainHeader, ChainSource};
use crate::backup::BackupError;

/// How many bytes of a file one read takes.
const READ_BYTES: usize = 1 << 20;

/// A backup file, read a frame at a time.
pub struct FileCursor {
    path: PathBuf,
    reader: ArchiveReader,
    offset: u64,
    ended: bool,
}

impl FileCursor {
    /// Opens the backup file at `path`.
    pub fn open(path: impl Into<PathBuf>) -> crate::Result<Self> {
        Ok(Self {
            path: path.into(),
            reader: ArchiveReader::new(ReaderOptions::default()).map_err(BackupError::from)?,
            offset: 0,
            ended: false,
        })
    }

    /// The next event, reading more of the file as needed, `None` at its end.
    pub async fn next(&mut self) -> crate::Result<Option<Event>> {
        loop {
            if let Some(event) = self.reader.next_event().map_err(BackupError::from)? {
                return Ok(Some(event));
            }
            if self.ended {
                return Ok(None);
            }
            match read_at(&self.path, self.offset).await? {
                Some(piece) => {
                    self.offset += piece.len() as u64;
                    self.reader.feed(&piece).map_err(BackupError::from)?;
                }
                None => {
                    self.ended = true;
                    self.reader.end();
                }
            }
        }
    }
}

/// A file's header and trailer, read a frame at a time and held not at all.
async fn header_and_trailer(path: &Path) -> crate::Result<(HeaderRecord, Cid)> {
    let mut file = FileCursor::open(path)?;
    let mut header = None;
    let mut trailer = None;
    while let Some(event) = file.next().await? {
        match event {
            Event::Header(record) => header = Some(std::sync::Arc::unwrap_or_clone(record)),
            Event::Trailer { cid, .. } => trailer = Some(cid),
            _ => {}
        }
    }
    let Some(header) = header else {
        return Err(BackupError::Archive(car::Error::NotABackup).into());
    };
    let Some(trailer) = trailer else {
        return Err(BackupError::Archive(car::Error::Truncated).into());
    };
    Ok((header, trailer))
}

/// One source a chain file, in the order `paths` names them.
pub fn file_sources(paths: &[PathBuf]) -> Vec<std::sync::Arc<dyn ChainSource>> {
    paths
        .iter()
        .map(|path| {
            std::sync::Arc::new(FileChainSource::new(path)) as std::sync::Arc<dyn ChainSource>
        })
        .collect()
}

/// The header and trailer CID of each file of a chain, in order.
pub async fn read_headers(paths: &[PathBuf]) -> crate::Result<Vec<ChainHeader>> {
    let mut headers = Vec::with_capacity(paths.len());
    for path in paths {
        let (header, trailer) = header_and_trailer(path).await?;
        headers.push(ChainHeader::new(
            trailer,
            header.kind,
            header.parents.clone(),
            header.collections.clone(),
            header.node.clone(),
        ));
    }
    Ok(headers)
}

/// The parent file at `path`, read for its entries.
struct FileChainDocs {
    file: FileCursor,
}

#[async_trait::async_trait]
impl ChainDocs for FileChainDocs {
    async fn next(&mut self) -> crate::Result<Option<ChainEntry>> {
        loop {
            match self.file.next().await? {
                Some(Event::Record(Record::Doc(doc))) => return Ok(Some(ChainEntry::Doc(doc))),
                Some(Event::Record(Record::Coll(coll))) => {
                    return Ok(Some(ChainEntry::Coll {
                        collection_id: coll.collection_id,
                        heads: coll.heads,
                    }))
                }
                Some(_) => {}
                None => return Ok(None),
            }
        }
    }
}

/// The parent file at `path`, opened as the export needs it: each pass starts
/// from its first entry.
pub struct FileChainSource {
    path: PathBuf,
}

impl FileChainSource {
    /// The source of the parent file at `path`.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }
}

impl ChainSource for FileChainSource {
    fn docs(&self) -> Box<dyn ChainDocs> {
        Box::new(FileChainDocs {
            file: FileCursor {
                path: self.path.clone(),
                reader: ArchiveReader::new(ReaderOptions::default())
                    .expect("the default reader is valid"),
                offset: 0,
                ended: false,
            },
        })
    }
}

/// The next bytes of the file at `path` from `offset`, `None` at its end.
async fn read_at(path: &Path, offset: u64) -> crate::Result<Option<Vec<u8>>> {
    let unread = |error: std::io::Error| {
        BackupError::Corrupt(format!("failed to read {}: {error}", path.display()))
    };
    let file = nuclei::fs::OpenOptions::new()
        .read(true)
        .open(path)
        .await
        .map_err(unread)?;
    let (read, piece) = file
        .read_at_owned(Vec::with_capacity(READ_BYTES), offset)
        .await;
    let read = read.map_err(unread)?;
    Ok((read > 0).then_some(piece))
}
