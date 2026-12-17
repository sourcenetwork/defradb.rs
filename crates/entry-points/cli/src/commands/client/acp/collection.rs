//! Collection-level ACP command implementations.

use clap::{Args, Subcommand};

use crate::commands::client::http_client::HttpClient;
use crate::commands::client::ClientContext;
use crate::error::Result;

/// ACP collection subcommands
#[derive(Args, Debug)]
pub struct AcpCollectionArgs {
    #[command(subcommand)]
    pub command: AcpCollectionCommand,
}

/// ACP collection subcommands
#[derive(Subcommand, Debug)]
#[non_exhaustive]
pub enum AcpCollectionCommand {
    /// Manage collection ACP relationships
    Relationship(AcpCollectionRelationshipArgs),
}

/// ACP collection relationship subcommands
#[derive(Args, Debug)]
pub struct AcpCollectionRelationshipArgs {
    #[command(subcommand)]
    pub command: AcpCollectionRelationshipCommand,
}

/// ACP collection relationship subcommands
#[derive(Subcommand, Debug)]
#[non_exhaustive]
pub enum AcpCollectionRelationshipCommand {
    /// Add a collection ACP relationship
    Add(AcpCollectionRelationshipAddArgs),
    /// Delete a collection ACP relationship
    Delete(AcpCollectionRelationshipDeleteArgs),
}

/// Arguments for `acp collection relationship add`
#[derive(Args, Debug)]
pub struct AcpCollectionRelationshipAddArgs {
    /// Collection name
    #[arg(long, short = 'c')]
    pub collection: Option<String>,

    /// Relation name
    #[arg(long, short = 'r')]
    pub relation: Option<String>,

    /// Actor (target identity)
    #[arg(long, short = 'a')]
    pub actor: Option<String>,
}

/// Arguments for `acp collection relationship delete`
#[derive(Args, Debug)]
pub struct AcpCollectionRelationshipDeleteArgs {
    /// Collection name
    #[arg(long, short = 'c')]
    pub collection: Option<String>,

    /// Relation name
    #[arg(long, short = 'r')]
    pub relation: Option<String>,

    /// Actor (target identity)
    #[arg(long, short = 'a')]
    pub actor: Option<String>,
}

impl AcpCollectionArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        match &self.command {
            AcpCollectionCommand::Relationship(args) => args.execute(ctx).await,
        }
    }
}

impl AcpCollectionRelationshipArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        match &self.command {
            AcpCollectionRelationshipCommand::Add(args) => args.execute(ctx).await,
            AcpCollectionRelationshipCommand::Delete(args) => args.execute(ctx).await,
        }
    }
}

impl AcpCollectionRelationshipAddArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let collection = self.collection.as_deref().ok_or_else(|| {
            crate::error::Error::MissingInput("--collection is required".to_string())
        })?;
        let relation = self.relation.as_deref().ok_or_else(|| {
            crate::error::Error::MissingInput("--relation is required".to_string())
        })?;
        let actor = self
            .actor
            .as_deref()
            .ok_or_else(|| crate::error::Error::MissingInput("--actor is required".to_string()))?;

        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);

        let result = client
            .nac_add_collection_relationship(collection, relation, actor, ctx.tx_id.as_deref())
            .await?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        Ok(())
    }
}

impl AcpCollectionRelationshipDeleteArgs {
    pub async fn execute(&self, ctx: &ClientContext) -> Result<()> {
        let collection = self.collection.as_deref().ok_or_else(|| {
            crate::error::Error::MissingInput("--collection is required".to_string())
        })?;
        let relation = self.relation.as_deref().ok_or_else(|| {
            crate::error::Error::MissingInput("--relation is required".to_string())
        })?;
        let actor = self
            .actor
            .as_deref()
            .ok_or_else(|| crate::error::Error::MissingInput("--actor is required".to_string()))?;

        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);

        let result = client
            .nac_remove_collection_relationship(collection, relation, actor, ctx.tx_id.as_deref())
            .await?;
        println!("{}", serde_json::to_string_pretty(&result)?);
        Ok(())
    }
}
