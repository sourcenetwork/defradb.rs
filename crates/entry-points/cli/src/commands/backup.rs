//! `defradb backup`: block backup files read with no node running.

use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};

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

impl BackupFileArgs {
    pub async fn execute(&self) -> Result<()> {
        match &self.command {
            BackupFileCommand::Verify(args) => args.execute().await,
            BackupFileCommand::Inspect(args) => args.execute().await,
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

/// Feeds the bytes of the file at `path` to `feed`, a read at a time.
async fn read_file(path: &Path, mut feed: impl FeedCallback) -> Result<()> {
    let open = |source| Error::OpenFile {
        path: path.to_path_buf(),
        source,
    };
    let mut options = nuclei::fs::OpenOptions::new();
    options.read(true);
    let file = options.open(path).await.map_err(open)?;
    let mut buffer = vec![0u8; READ_BYTES];
    let mut offset = 0u64;
    loop {
        let read = file.read_at(&mut buffer, offset).await.map_err(open)?;
        if read == 0 {
            return Ok(());
        }
        feed(&buffer[..read])?;
        offset += read as u64;
    }
}
