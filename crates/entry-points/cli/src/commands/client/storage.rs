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
}

impl StorageArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let StorageCommand::Stats { versions } = self.command;
        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);
        let report = client.storage_stats(versions, ctx.tx_id.as_deref()).await?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        Ok(())
    }
}
