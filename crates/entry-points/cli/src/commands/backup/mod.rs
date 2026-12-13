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
    /// The backup file
    #[arg(value_name = "FILE")]
    pub file: PathBuf,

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
        }
    }
}

impl VerifyArgs {
    async fn execute(&self) -> Result<()> {
        let mut verifier = db::backup::Verifier::new(self.signatures);
        for path in &self.files {
            let mut file = verifier.file()?;
            read_file(path, |bytes| file.feed(bytes)).await?;
            let trailer = file.finish()?;
            println!("ok {trailer}");
        }
        Ok(())
    }
}

impl LocalImportArgs {
    async fn execute(&self, config: &Config, edge: &edge::Edge) -> Result<()> {
        local::import(config, edge, &self.file, self.identity.as_deref()).await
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
