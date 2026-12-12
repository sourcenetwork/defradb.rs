use clap::{Args, Subcommand};

use super::{http_client::HttpClient, ClientContext};
use crate::error::Result;

#[derive(Args, Debug)]
pub struct StorageArgs {
    #[command(subcommand)]
    command: StorageCommand,
}

#[derive(Subcommand, Debug)]
enum StorageCommand {
    /// Report logical byte counts as JSON.
    Stats {
        /// Count document and field versions (uses memory proportional to document count).
        #[arg(long)]
        versions: bool,
    },
    /// Back up the node's whole store into its backup directory, list those
    /// backups, or purge old ones.
    Backup {
        #[command(subcommand)]
        command: BackupCommand,
    },
}

#[derive(Subcommand, Debug)]
enum BackupCommand {
    /// Back the store up and print the backup as JSON.
    Create,
    /// Print every backup in the node's backup directory as JSON, oldest first.
    List,
    /// Delete every backup but the newest ones.
    Purge {
        /// How many of the newest backups to keep.
        #[arg(long)]
        keep: usize,
    },
}

impl StorageArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);
        let report = match &self.command {
            StorageCommand::Stats { versions } => {
                client
                    .storage_stats(*versions, ctx.tx_id.as_deref())
                    .await?
            }
            StorageCommand::Backup { command } => match command {
                BackupCommand::Create => serde_json::to_value(client.store_backup_create().await?)?,
                BackupCommand::List => serde_json::to_value(client.store_backup_list().await?)?,
                BackupCommand::Purge { keep } => return client.store_backup_purge(*keep).await,
            },
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        Ok(())
    }
}
