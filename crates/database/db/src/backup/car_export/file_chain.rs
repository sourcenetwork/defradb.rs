//! A parent file read from disk, one frame at a time
//! (`defra.backup.car.incremental`): what the CLI, FFI and a test hand an
//! incremental export, one source a file, and what `compact` reads a chain
//! with.
//!
//! A file is opened and read a frame at a time and held not at all but the
//! entry being looked at. [`read_headers`] reads every file of a chain's header
//! and trailer, small and once, so a chain is checked before an export's first
//! byte.
//!
//! A file may be encrypted (`defra.backup.car.encrypt`): its first bytes say
//! whether it is, and an encrypted one is read through its age plaintext, a
//! piece at a time, on the blocking pool.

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
    /// The file's plaintext, when it is encrypted: its pieces feed the reader
    /// instead of the file's own reads.
    plain: Option<crate::backup::Decrypted>,
    /// The keys the file's plaintext is read with, until its first bytes say
    /// how it is read.
    identities: Option<crate::backup::Identities>,
    /// Whether the file's first bytes decide how it is read, `false` once
    /// they have.
    undecided: bool,
    offset: u64,
    ended: bool,
}

impl FileCursor {
    /// Opens the backup file at `path` as `identities` say it is read: its
    /// first bytes decide, before its first section is read
    /// (`defra.backup.car.encrypt`).
    pub async fn open(
        path: impl Into<PathBuf>,
        identities: Option<&crate::backup::Identities>,
    ) -> crate::Result<Self> {
        let path = path.into();
        let mut cursor = Self::unopened(path, identities.cloned());
        cursor.decide().await?;
        Ok(cursor)
    }

    /// The cursor over the file at `path`, its first bytes read by the first
    /// [`Self::next`]: a source's passes open the file here, off the worker
    /// path.
    fn unopened(path: PathBuf, identities: Option<crate::backup::Identities>) -> Self {
        Self {
            reader: ArchiveReader::new(ReaderOptions::default())
                .expect("the default reader is valid"),
            path,
            plain: None,
            identities,
            undecided: true,
            offset: 0,
            ended: false,
        }
    }

    /// Reads the file's first bytes and settles how it is read: its own
    /// bytes, or its age plaintext (`defra.backup.car.encrypt`), as one of a
    /// chain's files, which may mix.
    async fn decide(&mut self) -> crate::Result<()> {
        if !self.undecided {
            return Ok(());
        }
        self.undecided = false;
        let identities = self.identities.take();
        let Some(head) = read_at(&self.path, 0).await? else {
            return Ok(());
        };
        match crate::backup::choose_chain(&head, identities)? {
            crate::backup::Reading::Plaintext => {}
            crate::backup::Reading::Encrypted(identities) => {
                self.plain = Some(crate::backup::decrypt(self.path.clone(), identities));
            }
        }
        Ok(())
    }

    /// The next event, reading more of the file as needed, `None` at its end.
    pub async fn next(&mut self) -> crate::Result<Option<Event>> {
        self.decide().await?;
        loop {
            if let Some(event) = self.reader.next_event().map_err(BackupError::from)? {
                return Ok(Some(event));
            }
            if self.ended {
                return Ok(None);
            }
            match &mut self.plain {
                Some(plain) => match plain.next().await? {
                    Some(piece) => self.reader.feed(&piece).map_err(BackupError::from)?,
                    None => {
                        self.ended = true;
                        self.reader.end();
                    }
                },
                None => match read_at(&self.path, self.offset).await? {
                    Some(piece) => {
                        self.offset += piece.len() as u64;
                        self.reader.feed(&piece).map_err(BackupError::from)?;
                    }
                    None => {
                        self.ended = true;
                        self.reader.end();
                    }
                },
            }
        }
    }
}

/// A file's header and trailer, read a frame at a time and held not at all.
///
/// A seal the trailer carries is checked here, before the file is read for
/// anything else: every caller of this reads a chain, and a file whose seal
/// does not verify fails every one of them as it fails `defra.backup.car.verify`
/// (`defra.backup.car.compact`). A file with no seal is accepted.
async fn header_and_trailer(
    path: &Path,
    identities: Option<&crate::backup::Identities>,
) -> crate::Result<(HeaderRecord, Cid)> {
    let mut file = FileCursor::open(path, identities).await?;
    let mut header = None;
    let mut trailer = None;
    while let Some(event) = file.next().await? {
        match event {
            Event::Header(record) => header = Some(std::sync::Arc::unwrap_or_clone(record)),
            Event::Trailer { cid, record } => {
                crate::backup::seal::verify(&record)?;
                trailer = Some(cid);
            }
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

/// One source a chain file, in the order `paths` names them, each read with
/// `identities` (`defra.backup.car.encrypt`).
pub fn file_sources(
    paths: &[PathBuf],
    identities: Option<crate::backup::Identities>,
) -> Vec<std::sync::Arc<dyn ChainSource>> {
    paths
        .iter()
        .map(|path| {
            std::sync::Arc::new(FileChainSource::new(path, identities.clone()))
                as std::sync::Arc<dyn ChainSource>
        })
        .collect()
}

/// The header and trailer CID of each file of a chain, in order, each read
/// with `identities` (`defra.backup.car.encrypt`).
pub async fn read_headers(
    paths: &[PathBuf],
    identities: Option<&crate::backup::Identities>,
) -> crate::Result<Vec<ChainHeader>> {
    let mut headers = Vec::with_capacity(paths.len());
    for path in paths {
        let (header, trailer) = header_and_trailer(path, identities).await?;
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
    /// The keys the file's plaintext is read with, when it is encrypted.
    identities: Option<crate::backup::Identities>,
}

impl FileChainSource {
    /// The source of the parent file at `path`, read with `identities`.
    pub fn new(path: impl Into<PathBuf>, identities: Option<crate::backup::Identities>) -> Self {
        Self {
            path: path.into(),
            identities,
        }
    }
}

impl ChainSource for FileChainSource {
    fn docs(&self) -> Box<dyn ChainDocs> {
        // The file's first bytes are read by its first entry, on the blocking
        // path a piece is read on, never here.
        Box::new(FileChainDocs {
            file: FileCursor::unopened(self.path.clone(), self.identities.clone()),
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
