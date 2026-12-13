//! Backup command implementation for database export/import

use std::path::PathBuf;

use clap::{Args, Subcommand};

use super::http_client::HttpClient;
use super::{validate_identifier, ClientContext};
use crate::error::Result;

/// Manage database backups
#[derive(Args, Debug)]
pub struct BackupArgs {
    #[command(subcommand)]
    pub command: BackupCommand,
}

/// Backup subcommands
#[derive(Subcommand, Debug)]
#[non_exhaustive]
pub enum BackupCommand {
    /// Export database to a file
    Export(BackupExportArgs),
    /// Import a block backup from a file
    Import(BackupImportArgs),
}

/// Arguments for backup export command
///
/// Writes a block backup: every document of the chosen collections with its
/// whole history, their definitions, policies and relationships, as a
/// zstd-compressed CAR. The file is written to `<FILE>.temp` and renamed
/// once whole, so a failed export leaves no file. Check one with
/// `defradb backup verify`.
#[derive(Args, Debug)]
pub struct BackupExportArgs {
    /// Output file path for the backup
    #[arg(value_name = "FILE")]
    pub file: PathBuf,

    /// Collection(s) to export (can be specified multiple times); a
    /// collection's chunk collections come with it. Every collection when
    /// none is named.
    #[arg(long, short = 'c')]
    pub collections: Vec<String>,

    /// Write encrypted documents' keys into the backup, in plaintext. An
    /// export that reaches an encrypted document is refused without it.
    #[arg(long)]
    pub include_keys: bool,

    /// A parent backup, a full backup first and each incremental after its
    /// parent: writes what changed since the chain as an incremental backup
    #[arg(long, value_name = "FILE")]
    pub parent: Vec<PathBuf>,
}

/// Arguments for backup import command
///
/// Restores a block backup written by `defradb backup export`: its
/// collections, policies, documents with their whole history, and
/// relationships. The file streams to the node as it is read, with no time
/// limit on the whole import; it fails if the node takes nothing for two
/// minutes. A damaged file fails at its first bad block, leaving what came
/// before it imported; importing the file again finishes it. A node with a
/// `max_backup_size` refuses a larger file before it restores anything.
#[derive(Args, Debug)]
pub struct BackupImportArgs {
    /// Input file paths, a full backup first and each incremental after its
    /// parent: a chain is imported in order
    #[arg(value_name = "FILE", required = true)]
    pub files: Vec<PathBuf>,
}

impl BackupArgs {
    /// Execute the backup command
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        match &self.command {
            BackupCommand::Export(args) => args.execute(ctx).await,
            BackupCommand::Import(args) => args.execute(ctx).await,
        }
    }
}

impl BackupExportArgs {
    /// Execute the backup export command
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        // Validate collection names before making the request
        for col in &self.collections {
            validate_identifier(col)?;
        }

        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);

        client
            .backup_export(
                &self.file,
                &self.collections,
                self.include_keys,
                &self.parent,
            )
            .await?;

        println!("Backup exported to: {}", self.file.display());
        Ok(())
    }
}

impl BackupImportArgs {
    /// Execute the backup import command
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);

        for file in &self.files {
            client.backup_import(file).await?;
            println!("Backup imported from: {}", file.display());
        }
        Ok(())
    }
}
