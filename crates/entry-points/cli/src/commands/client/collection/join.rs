//! `defradb client collection join`: add branchable collections another
//! identity owns, without registering them
//! (`defra.acp.branchable.join_existing`).

use std::path::PathBuf;

use clap::Args;

use crate::commands::client::ClientContext;
use crate::error::{Error, Result};

/// Arguments for collection join.
#[derive(Args, Debug)]
pub struct CollectionJoinArgs {
    /// The collection definition (SDL format): every collection must be
    /// `@branchable` and carry a `@policy`
    #[arg(value_name = "SDL")]
    pub sdl: Option<String>,

    /// Read collection definition from file(s)
    #[arg(long, short = 'f', value_name = "FILE")]
    pub file: Vec<PathBuf>,

    /// The DID that owns each collection object on the document ACP
    /// provider. The collections are added only when the provider holds
    /// their objects live under this owner; nothing is registered
    #[arg(long, value_name = "DID")]
    pub owner: Option<String>,

    /// Keep a collection that already exists with the same definition, once
    /// its collection object is verified against the owner too
    #[arg(long)]
    pub if_missing: bool,
}

impl CollectionJoinArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        // Optional to the parser so that a missing owner is refused in the
        // requirement's own words, as the server refuses it.
        let owner = self.owner.as_deref().unwrap_or_default().trim();
        if owner.is_empty() {
            return Err(Error::MissingInput(
                "joining an existing collection requires the DID of its owner".to_string(),
            ));
        }
        let mut sdl_parts: Vec<String> = self.sdl.iter().cloned().collect();
        for path in &self.file {
            let content = std::fs::read_to_string(path).map_err(|source| Error::ReadFile {
                path: path.clone(),
                source,
            })?;
            sdl_parts.push(content);
        }
        if sdl_parts.is_empty() {
            return Err(Error::MissingInput(
                "either SDL argument or --file must be provided".to_string(),
            ));
        }

        let client = super::super::http_client::HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);
        let joined = client
            .schema_join(
                &sdl_parts.join("\n"),
                owner,
                self.if_missing,
                ctx.tx_id.as_deref(),
            )
            .await?;
        println!("{}", serde_json::to_string_pretty(&joined)?);
        Ok(())
    }
}
