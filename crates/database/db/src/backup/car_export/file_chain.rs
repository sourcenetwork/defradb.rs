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
//! [`read_headers`] reads every file of a chain's header and trailer, small and
//! once, so a chain is checked before an export's first byte.
//!
//! A file may be encrypted (`defra.backup.car.encrypt`): its first bytes say
//! whether it is, and an encrypted one is read through its age plaintext, a
//! piece at a time, on the blocking pool.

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
    /// The pool the owner gave this chain, when it has one; without it each
    /// encrypted read runs on the process default.
    pool: Option<workers::Pool>,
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
    /// A cursor over an already-open file, read as `identities` say it is.
    pub fn with_file(
        file: Arc<nuclei::fs::File>,
        path: PathBuf,
        identities: Option<&crate::backup::Identities>,
        pool: Option<&workers::Pool>,
    ) -> Self {
        Self {
            file,
            path,
            pool: pool.cloned(),
            reader: ArchiveReader::new(ReaderOptions::default())
                .expect("the default reader is valid"),
            plain: None,
            identities: identities.cloned(),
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
        // Keep `undecided` and the credentials until the probe has answered:
        // dropping this future while the read is pending must let the next
        // call probe again, never feed raw age bytes to the CAR reader.
        let Some(head) = read_at(&self.file, &self.path, 0).await? else {
            self.undecided = false;
            self.identities = None;
            return Ok(());
        };
        let reading = crate::backup::choose_chain(&head, self.identities.clone())?;
        match reading {
            crate::backup::Reading::Plaintext => {}
            crate::backup::Reading::Encrypted(identities) => {
                let cloned = self.file.try_clone().await.map_err(|error| {
                    BackupError::Corrupt(format!("failed to read {}: {error}", self.path.display()))
                })?;
                self.plain = Some(crate::backup::crypt::decrypt_file(
                    self.pool.as_ref(),
                    self.path.clone(),
                    cloned.into_inner(),
                    identities,
                ));
            }
        }
        self.identities = None;
        self.undecided = false;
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
                None => match read_at(&self.file, &self.path, self.offset).await? {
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

/// An opened chain file: the path it was opened from, that handle, and its
/// checked header.
pub(crate) struct OpenedFile {
    pub path: PathBuf,
    pub file: Arc<nuclei::fs::File>,
    pub header: ChainHeader,
}

/// Opens `paths`, oldest first, and reads each file's header and trailer from
/// the handle its entries will later be read from, checking its seal.
pub(crate) async fn open_chain(
    paths: &[PathBuf],
    identities: Option<&crate::backup::Identities>,
    pool: Option<&workers::Pool>,
) -> crate::Result<Vec<OpenedFile>> {
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let file = open(path).await?;
        let mut cursor = FileCursor::with_file(Arc::clone(&file), path.clone(), identities, pool);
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
    #[cfg(test)]
    if testing::ARMED.load(std::sync::atomic::Ordering::Relaxed) {
        let watched = testing::WATCHED.lock().unwrap();
        if watched.as_deref() == Some(path) {
            testing::OPENS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }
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
///
/// A seal the trailer carries is checked here, before the file is read for
/// anything else: every caller of this reads a chain, and a file whose seal
/// does not verify fails every one of them as it fails `defra.backup.car.verify`
/// (`defra.backup.car.compact`). A file with no seal is accepted.
async fn header_and_trailer(cursor: &mut FileCursor) -> crate::Result<(HeaderRecord, Cid)> {
    let mut header = None;
    let mut trailer = None;
    while let Some(event) = cursor.next().await? {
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

/// A cursor at the start of `file` after checking its seal and trailer CID
/// again for the replay that is about to read its entries. Unsealed files
/// remain accepted.
pub(super) async fn replay_cursor(
    file: Arc<nuclei::fs::File>,
    path: &Path,
    expected: Option<Cid>,
    identities: Option<&crate::backup::Identities>,
    pool: Option<&workers::Pool>,
) -> crate::Result<FileCursor> {
    let mut check = FileCursor::with_file(Arc::clone(&file), path.to_path_buf(), identities, pool);
    let mut trailer = None;
    while let Some(event) = check.next().await? {
        if let Event::Trailer { cid, record } = event {
            crate::backup::seal::verify(&record)?;
            trailer = Some(cid);
        }
    }
    let Some(actual) = trailer else {
        return Err(BackupError::Archive(car::Error::Truncated).into());
    };
    if let Some(expected) = expected {
        if actual != expected {
            return Err(BackupError::ParentTrailerMismatch {
                expected: Box::new(expected),
                actual: Box::new(actual),
            }
            .into());
        }
    }
    Ok(FileCursor::with_file(
        file,
        path.to_path_buf(),
        identities,
        pool,
    ))
}

/// One source a chain file, in the order `paths` names them, each read with
/// `identities` on `pool` (the process default pool without one)
/// (`defra.backup.car.encrypt`).
pub fn file_sources(
    paths: &[PathBuf],
    headers: &[ChainHeader],
    identities: Option<crate::backup::Identities>,
    pool: Option<&workers::Pool>,
) -> Vec<std::sync::Arc<dyn ChainSource>> {
    paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            std::sync::Arc::new(FileChainSource::new(
                path,
                headers.get(index).map(|header| header.trailer),
                identities.clone(),
                pool,
            )) as std::sync::Arc<dyn ChainSource>
        })
        .collect()
}

/// The header and trailer CID of each file of a chain, in order, each read
/// with `identities` on `pool` (the process default pool without one)
/// (`defra.backup.car.encrypt`).
pub async fn read_headers(
    paths: &[PathBuf],
    identities: Option<&crate::backup::Identities>,
    pool: Option<&workers::Pool>,
) -> crate::Result<Vec<ChainHeader>> {
    Ok(open_chain(paths, identities, pool)
        .await?
        .into_iter()
        .map(|file| file.header)
        .collect())
}

/// The chain `paths` names, oldest first: each file is opened once, its header
/// and trailer read, and its source reuses the same open file for every pass,
/// each on `pool` (the process default pool without one).
pub async fn read_chain(
    paths: &[PathBuf],
    identities: Option<&crate::backup::Identities>,
    pool: Option<&workers::Pool>,
) -> crate::Result<ChainInput> {
    let opened = open_chain(paths, identities, pool).await?;
    let mut headers = Vec::with_capacity(opened.len());
    let mut sources: Vec<Arc<dyn ChainSource>> = Vec::with_capacity(opened.len());
    for file in opened {
        let expected = Some(file.header.trailer);
        headers.push(file.header);
        sources.push(Arc::new(FileChainSource::with_file(
            file.file,
            file.path,
            expected,
            identities.cloned(),
            pool,
        )));
    }
    Ok(ChainInput::new(headers, sources))
}

/// The parent file at `path`, read for its entries after its replay trailer
/// has been checked.
struct FileChainDocs {
    file: Option<Arc<nuclei::fs::File>>,
    path: PathBuf,
    expected: Option<Cid>,
    identities: Option<crate::backup::Identities>,
    pool: Option<workers::Pool>,
    cursor: Option<FileCursor>,
}

#[async_trait::async_trait]
impl ChainDocs for FileChainDocs {
    async fn next(&mut self) -> crate::Result<Option<ChainEntry>> {
        let cursor = match &mut self.cursor {
            Some(cursor) => cursor,
            None => {
                let file = match &self.file {
                    Some(file) => Arc::clone(file),
                    None => open(&self.path).await?,
                };
                let replay = replay_cursor(
                    file,
                    &self.path,
                    self.expected,
                    self.identities.as_ref(),
                    self.pool.as_ref(),
                )
                .await?;
                self.cursor = Some(replay);
                self.cursor
                    .as_mut()
                    .expect("the replay cursor was just opened")
            }
        };
        loop {
            match cursor.next().await? {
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
    /// The already-open file whose header and trailer were read, when the
    /// source comes from [`read_chain`].
    file: Option<Arc<nuclei::fs::File>>,
    path: PathBuf,
    /// The trailer CID validated for this file.
    expected: Option<Cid>,
    /// The keys the file's plaintext is read with, when it is encrypted.
    identities: Option<crate::backup::Identities>,
    /// The pool its decryption runs on, when the caller has one.
    pool: Option<workers::Pool>,
}

impl FileChainSource {
    /// The source of the parent file at `path`, read with `identities` on
    /// `pool` (the process default pool without one).
    pub fn new(
        path: impl Into<PathBuf>,
        expected: Option<Cid>,
        identities: Option<crate::backup::Identities>,
        pool: Option<&workers::Pool>,
    ) -> Self {
        Self {
            file: None,
            path: path.into(),
            expected,
            identities,
            pool: pool.cloned(),
        }
    }

    /// A source of the already-open file whose header and trailer were read.
    pub(crate) fn with_file(
        file: Arc<nuclei::fs::File>,
        path: PathBuf,
        expected: Option<Cid>,
        identities: Option<crate::backup::Identities>,
        pool: Option<&workers::Pool>,
    ) -> Self {
        Self {
            file: Some(file),
            path,
            expected,
            identities,
            pool: pool.cloned(),
        }
    }
}

impl ChainSource for FileChainSource {
    fn docs(&self) -> Box<dyn ChainDocs> {
        // The file's first bytes are read by its first entry, on the blocking
        // path a piece is read on, never here.
        Box::new(FileChainDocs {
            file: self.file.clone(),
            path: self.path.clone(),
            expected: self.expected,
            identities: self.identities.clone(),
            pool: self.pool.clone(),
            cursor: None,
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

/// How many times a file was opened, for the tests that keep a read on the
/// handle it checked.
#[cfg(test)]
pub(crate) mod testing {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::Mutex;

    pub(crate) static OPENS: AtomicUsize = AtomicUsize::new(0);
    pub(crate) static ARMED: AtomicBool = AtomicBool::new(false);
    pub(crate) static WATCHED: Mutex<Option<PathBuf>> = Mutex::new(None);
}
