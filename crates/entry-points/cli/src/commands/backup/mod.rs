//! `defradb backup`: block backup files, and importing one into the store on
//! this machine, with no node running.

mod local;

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};

use crate::config::Config;
use crate::error::{Error, Result};

/// The bytes one read of a backup file takes.
const READ_BYTES: usize = 1 << 20;

/// Check or describe block backup files, without a node
#[derive(Args, Debug)]
pub struct BackupFileArgs {
    #[command(subcommand)]
    pub command: BackupFileCommand,
}

/// Backup file subcommands
#[derive(Subcommand, Debug)]
#[non_exhaustive]
pub enum BackupFileCommand {
    /// Verify backup files: every frame's checksum, every block against its
    /// CID, the trailer, and that every block a block names is in the file
    /// or in a file before it. Prints `ok <trailer CID>` for each good file.
    Verify(VerifyArgs),
    /// Print what a backup file holds: its header, each collection's
    /// documents and blocks, its frames and sizes, and its trailer CID.
    Inspect(InspectArgs),
    /// Restore a backup into the store on this machine, with no node running
    Import(LocalImportArgs),
    /// Compact a chain of backup files into one full backup, with no node
    /// running
    Compact(CompactArgs),
}

/// Arguments for `backup verify`
#[derive(Args, Debug)]
pub struct VerifyArgs {
    /// The backup files, a full backup first and each incremental after
    /// its parent
    #[arg(value_name = "FILE", required = true)]
    pub files: Vec<PathBuf>,

    /// Also verify every block's signature
    #[arg(long)]
    pub signatures: bool,

    /// Require the files to form one chain, in order: a full backup first,
    /// then each incremental naming the files before it
    #[arg(long)]
    pub chain: bool,
}

/// Arguments for `backup compact`
///
/// Writes one full backup holding everything a chain holds: the full backup
/// and its incrementals, read in order and checked as `backup verify --chain`
/// checks them. The file is written to `<OUTPUT>.temp` and renamed once
/// whole. Importing it into an empty node gives the same documents as
/// importing the chain in order.
#[derive(Args, Debug)]
pub struct CompactArgs {
    /// The backup files, a full backup first and each incremental after its
    /// parent
    #[arg(value_name = "FILE", required = true)]
    pub files: Vec<PathBuf>,

    /// The full backup to write
    #[arg(long, short = 'o', value_name = "FILE")]
    pub output: PathBuf,
}

/// Arguments for `backup inspect`
#[derive(Args, Debug)]
pub struct InspectArgs {
    /// The backup file
    #[arg(value_name = "FILE")]
    pub file: PathBuf,
}

/// Arguments for `backup import --local`
///
/// Restores a block backup into the store this machine holds for the node,
/// with no node running: the config's `datastore.path`, opened for this one
/// command. The file is read a piece at a time, so it is never held whole. A
/// run cut short leaves what it merged, and running the same whole file again
/// finishes it; a damaged file stops at its first bad block, and the same
/// file retried stops there again, so it is replaced with an intact copy
/// first. A store a running node holds is refused.
#[derive(Args, Debug)]
pub struct LocalImportArgs {
    /// The backup files, a full backup first and each incremental after its
    /// parent: a chain is imported in order
    #[arg(value_name = "FILE", required = true)]
    pub files: Vec<PathBuf>,

    /// Restore into the store on this machine instead of a running node
    ///
    /// Required and never read: the subcommand exists only for this form, and
    /// the flag keeps it from being taken for `defradb client backup import`,
    /// which imports into a running node over HTTP.
    #[arg(long, required = true)]
    pub local: bool,

    /// Private key of the caller the import acts as, hex, its type read by
    /// its length (32 bytes secp256k1, 64 ed25519), or `<type>:<hex>`
    #[arg(long, short = 'i')]
    pub identity: Option<String>,
}

impl BackupFileArgs {
    pub async fn execute(&self, config: &Config, edge: &edge::Edge) -> Result<()> {
        match &self.command {
            BackupFileCommand::Verify(args) => args.execute().await,
            BackupFileCommand::Inspect(args) => args.execute().await,
            BackupFileCommand::Import(args) => args.execute(config, edge).await,
            BackupFileCommand::Compact(args) => args.execute().await,
        }
    }
}

impl VerifyArgs {
    async fn execute(&self) -> Result<()> {
        let mut verifier = match self.chain {
            true => db::backup::Verifier::chain(self.signatures),
            false => db::backup::Verifier::new(self.signatures),
        };
        for path in &self.files {
            let mut file = verifier.file()?;
            // A file is checked as it arrives, a chain's break at its header:
            // its error is the chain's, named by the files' paths.
            let handle = open_backup(path).await?;
            let mut offset = 0u64;
            let mut breakage = None;
            while let Some(piece) = read_chunk(&handle, &mut offset, path).await? {
                if let Err(error) = file.feed(&piece) {
                    breakage = Some(error);
                    break;
                }
            }
            let outcome = match breakage {
                Some(error) => Err(error),
                None => file.finish(),
            };
            match outcome {
                Ok(trailer) => println!("ok {trailer}"),
                Err(error) => return Err(chain_error(path, &self.files, error)),
            }
        }
        Ok(())
    }
}

/// The error a file's check gave, a chain's break named by the files' paths
/// (`defra.backup.car.verify.chain`).
fn chain_error(path: &Path, files: &[PathBuf], error: db::Error) -> Error {
    let db::Error::Backup(db::backup::BackupError::Chain(chain)) = &error else {
        return error.into();
    };
    let base = files.first().map(PathBuf::as_path).unwrap_or(path);
    Error::ChainBroken {
        message: chain.message(path, base),
        error: chain.clone(),
    }
}

impl CompactArgs {
    async fn execute(&self) -> Result<()> {
        let temp = temp_path(&self.output);
        // The temporary path is the output's own name, `.temp` after it: an
        // input already there would be truncated before it is read, and the
        // cleanup would then delete it (`defra.backup.car.compact`).
        if let Some(held) = self.files.iter().find(|path| path.as_path() == temp) {
            return Err(Error::CheckFailed(format!(
                "the output's temporary file {} is one of the inputs: choose another output",
                held.display()
            )));
        }
        let written = self.write(&temp).await;
        let renamed = match written {
            Ok(()) => nuclei::fs::rename(&temp, &self.output)
                .await
                .map_err(|error| Error::CreateFile {
                    path: self.output.clone(),
                    source: error,
                }),
            Err(error) => Err(error),
        };
        if renamed.is_err() {
            let _ = nuclei::fs::remove_file(&temp).await;
        }
        renamed?;
        println!(
            "Compacted {} files into {}",
            self.files.len(),
            self.output.display()
        );
        Ok(())
    }

    /// Writes the compacted backup to `temp`, a piece at a time as it is
    /// produced.
    async fn write(&self, temp: &Path) -> Result<()> {
        let create = |source| Error::CreateFile {
            path: temp.to_path_buf(),
            source,
        };
        let file = nuclei::Handle::<std::fs::File>::create(temp)
            .await
            .map_err(create)?;
        let written = {
            let mut sink = FileSink {
                file: &file,
                offset: 0,
            };
            db::backup::compact(&self.files, &mut sink).await
        };
        written.map_err(Error::CheckFailedDb)?;
        file.sync_all().await.map_err(create)
    }
}

/// A file a compaction writes, `chunk` after `chunk`.
struct FileSink<'file> {
    file: &'file nuclei::Handle<std::fs::File>,
    offset: u64,
}

#[async_trait::async_trait]
impl db::backup::Emit for FileSink<'_> {
    async fn write(&mut self, chunk: &[u8]) -> db::Result<()> {
        self.file
            .write_all_at(chunk, self.offset)
            .await
            .map_err(|source| {
                db::Error::Backup(db::backup::BackupError::WriteCompact { source })
            })?;
        self.offset += chunk.len() as u64;
        Ok(())
    }
}

/// The temporary file `path` is written to before it is renamed.
fn temp_path(path: &Path) -> PathBuf {
    let mut temp = path.as_os_str().to_owned();
    temp.push(".temp");
    PathBuf::from(temp)
}

impl LocalImportArgs {
    async fn execute(&self, config: &Config, edge: &edge::Edge) -> Result<()> {
        local::import(config, edge, &self.files, self.identity.as_deref()).await
    }
}

impl InspectArgs {
    async fn execute(&self) -> Result<()> {
        let mut inspector = db::backup::Inspector::new()?;
        read_file(&self.file, |bytes| inspector.feed(bytes)).await?;
        println!("{}", inspector.finish()?);
        Ok(())
    }
}

/// Takes the next bytes of a backup file.
trait FeedCallback: FnMut(&[u8]) -> db::Result<()> {}

impl<CallbackImplementation> FeedCallback for CallbackImplementation where
    CallbackImplementation: FnMut(&[u8]) -> db::Result<()> + ?Sized
{
}

/// `path` as [`Error::OpenFile`] reports it.
fn open_error(path: &Path, source: std::io::Error) -> Error {
    Error::OpenFile {
        path: path.to_path_buf(),
        source,
    }
}

/// `path` as [`Error::ReadFile`] reports it.
fn read_error(path: &Path, source: std::io::Error) -> Error {
    Error::ReadFile {
        path: path.to_path_buf(),
        source,
    }
}

/// The file at `path`, open for reading.
pub(super) async fn open_backup(path: &Path) -> Result<nuclei::fs::File> {
    let mut options = nuclei::fs::OpenOptions::new();
    options.read(true);
    options
        .open(path)
        .await
        .map_err(|error| open_error(path, error))
}

/// The next piece of the file at `path`, and the offset after it: the one
/// read loop the file commands and the import share, so both take the same
/// pieces of a file. `None` at the file's end.
pub(super) async fn read_chunk(
    file: &nuclei::fs::File,
    offset: &mut u64,
    path: &Path,
) -> Result<Option<Vec<u8>>> {
    let (read, piece) = file
        .read_at_owned(Vec::with_capacity(READ_BYTES), *offset)
        .await;
    let read = read.map_err(|error| read_error(path, error))?;
    *offset += read as u64;
    Ok((read > 0).then_some(piece))
}

/// Feeds the bytes of the file at `path` to `feed`, a read at a time.
async fn read_file(path: &Path, mut feed: impl FeedCallback) -> Result<()> {
    let file = open_backup(path).await?;
    let mut offset = 0u64;
    while let Some(piece) = read_chunk(&file, &mut offset, path).await? {
        feed(&piece)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chain_of<'a>(
        error: &'a (dyn std::error::Error + 'static),
    ) -> Vec<&'a (dyn std::error::Error + 'static)> {
        let mut found = vec![error];
        let mut current = error;
        while let Some(source) = current.source() {
            found.push(source);
            current = source;
        }
        found
    }

    /// A chain's break keeps its structured cause while printing the same
    /// path-aware message (`defra.backup.car.verify.chain`).
    #[test]
    fn a_chain_error_keeps_its_structured_cause() {
        let files = [PathBuf::from("full.car"), PathBuf::from("inc.car")];
        let broken = chain_error(
            &files[1],
            &files,
            db::Error::Backup(db::backup::BackupError::Chain(
                db::backup::ChainError::FirstIncremental,
            )),
        );
        assert_eq!(
            broken.to_string(),
            "backup inc.car is an incremental with no parent before it"
        );
        assert!(
            chain_of(&broken)
                .iter()
                .any(|source| source.downcast_ref::<db::backup::ChainError>().is_some()),
            "the structured chain error is not a source: {broken:?}"
        );
    }

    /// A compacted backup write keeps the original I/O error as its source
    /// (`defra.backup.car.compact`).
    #[test]
    fn a_compacted_backup_write_keeps_the_io_cause() {
        workers::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("read-only.car");
            std::fs::write(&path, b"").unwrap();
            let mut options = nuclei::fs::OpenOptions::new();
            options.read(true);
            let file = options.open(&path).await.unwrap();
            let mut sink = FileSink {
                file: &file,
                offset: 0,
            };
            let refused = db::backup::Emit::write(&mut sink, b"bytes")
                .await
                .expect_err("writing a read-only handle fails");
            assert!(
                chain_of(&refused).iter().any(|source| {
                    source.downcast_ref::<std::io::Error>().is_some_and(|io| {
                        io.kind() == std::io::ErrorKind::PermissionDenied
                            || io.raw_os_error().is_some()
                    })
                }),
                "the I/O error is not a source: {refused:?}"
            );
            assert!(
                refused
                    .to_string()
                    .starts_with("failed to write the compacted backup: "),
                "unexpected message: {refused}"
            );
        })
        .unwrap();
    }

    /// A database failure while compacting keeps the database error as its
    /// source (`defra.backup.car.compact`).
    #[test]
    fn a_compaction_failure_keeps_the_database_cause() {
        workers::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let broken = directory.path().join("broken.car");
            std::fs::write(&broken, b"not a backup").unwrap();
            let temp = directory.path().join("out.car.temp");
            let args = CompactArgs {
                files: vec![broken],
                output: directory.path().join("out.car"),
            };
            let error = args
                .write(&temp)
                .await
                .expect_err("compacting a broken file fails");
            assert!(
                chain_of(&error)
                    .iter()
                    .any(|source| source.downcast_ref::<db::Error>().is_some()),
                "the database error is not a source: {error:?}"
            );
        })
        .unwrap();
    }
}
