//! A parent file read from disk, one frame at a time
//! (`defra.backup.car.incremental`): what the CLI, FFI and a test hand an
//! incremental export, one source a file, and what `compact` reads a chain
//! with.
//!
//! A file is opened once and read a frame at a time and held not at all but the
//! entry being looked at. [`read_chain`] opens every file of a chain once, reads
//! its header and trailer from that handle, and hands out sources that read
//! the same open file, so a path replaced after the check cannot change the
//! entries an export or compaction compares against the checked trailer.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use car::{ArchiveReader, Event, HeaderRecord, ReaderOptions, Record};
use cid::Cid;

use super::chain::{ChainDocs, ChainEntry, ChainHeader, ChainInput, ChainSource};
use crate::backup::BackupError;

/// How many bytes of a file one read takes.
const READ_BYTES: usize = 1 << 20;

/// A backup file, read a frame at a time through one open handle.
pub struct FileCursor {
    file: Arc<nuclei::fs::File>,
    path: PathBuf,
    reader: ArchiveReader,
    offset: u64,
    ended: bool,
}

impl FileCursor {
    /// Opens the backup file at `path`.
    pub async fn open(path: impl Into<PathBuf>) -> crate::Result<Self> {
        let path = path.into();
        let file = open(&path).await?;
        Ok(Self::with_file(file, path))
    }

    /// A cursor over an already-open file.
    pub fn with_file(file: Arc<nuclei::fs::File>, path: PathBuf) -> Self {
        Self {
            file,
            path,
            reader: ArchiveReader::new(ReaderOptions::default())
                .expect("the default reader is valid"),
            offset: 0,
            ended: false,
        }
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
            match read_at(&self.file, &self.path, self.offset).await? {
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

/// An opened chain file: the path it was opened from, that handle, and its
/// checked header.
pub(crate) struct OpenedFile {
    pub path: PathBuf,
    pub file: Arc<nuclei::fs::File>,
    pub header: ChainHeader,
}

/// Opens `paths`, oldest first, and reads each file's header and trailer from
/// the handle its entries will later be read from.
pub(crate) async fn open_chain(paths: &[PathBuf]) -> crate::Result<Vec<OpenedFile>> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let file = open(path).await?;
        let mut cursor = FileCursor::with_file(Arc::clone(&file), path.clone());
        let (header, trailer) = header_and_trailer(&mut cursor).await?;
        files.push(OpenedFile {
            path: path.clone(),
            file,
            header: ChainHeader::new(
                trailer,
                header.kind,
                header.parents.clone(),
                header.collections.clone(),
                header.node.clone(),
            ),
        });
    }
    Ok(files)
}

/// The file at `path`, opened to read it.
pub async fn open(path: &Path) -> crate::Result<Arc<nuclei::fs::File>> {
    let opened = nuclei::fs::OpenOptions::new().read(true).open(path).await;
    match opened {
        Ok(file) => Ok(Arc::new(file)),
        Err(error) => {
            Err(BackupError::Corrupt(format!("failed to read {}: {error}", path.display())).into())
        }
    }
}

/// A file's header and trailer, read from `cursor` a frame at a time and held
/// not at all.
async fn header_and_trailer(cursor: &mut FileCursor) -> crate::Result<(HeaderRecord, Cid)> {
    let mut header = None;
    let mut trailer = None;
    while let Some(event) = cursor.next().await? {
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

/// The chain `paths` names, oldest first: each file is opened once, its header
/// and trailer read, and its source reuses the same open file for every pass.
pub async fn read_chain(paths: &[PathBuf]) -> crate::Result<ChainInput> {
    let opened = open_chain(paths).await?;
    let mut headers = Vec::with_capacity(opened.len());
    let mut sources: Vec<Arc<dyn ChainSource>> = Vec::with_capacity(opened.len());
    for file in opened {
        headers.push(file.header);
        sources.push(Arc::new(FileChainSource::with_file(file.file, file.path)));
    }
    Ok(ChainInput::new(headers, sources))
}

/// The header and trailer CID of each file of a chain, in order.
pub async fn read_headers(paths: &[PathBuf]) -> crate::Result<Vec<ChainHeader>> {
    Ok(open_chain(paths)
        .await?
        .into_iter()
        .map(|file| file.header)
        .collect())
}

/// The parent file at `path`, read for its entries through the open handle
/// its header was checked from.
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
/// from its first entry of the file whose header was checked.
pub struct FileChainSource {
    file: Arc<nuclei::fs::File>,
    path: PathBuf,
}

impl FileChainSource {
    /// A source of the already-open file whose header and trailer were read.
    pub(crate) fn with_file(file: Arc<nuclei::fs::File>, path: PathBuf) -> Self {
        Self { file, path }
    }
}

impl ChainSource for FileChainSource {
    fn docs(&self) -> Box<dyn ChainDocs> {
        Box::new(FileChainDocs {
            file: FileCursor::with_file(Arc::clone(&self.file), self.path.clone()),
        })
    }
}

/// The next bytes of the file at `path` from `offset`, `None` at its end.
async fn read_at(
    file: &nuclei::fs::File,
    path: &Path,
    offset: u64,
) -> crate::Result<Option<Vec<u8>>> {
    let unread = |error: std::io::Error| {
        BackupError::Corrupt(format!("failed to read {}: {error}", path.display()))
    };
    let (read, piece) = file
        .read_at_owned(Vec::with_capacity(READ_BYTES), offset)
        .await;
    let read = read.map_err(unread)?;
    Ok((read > 0).then_some(piece))
}
