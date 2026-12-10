//! `collection embeddings`: how many chunks still wait for their vectors.

use super::CollectionEmbeddingsArgs;
use crate::commands::client::http_client::HttpClient;
use crate::commands::client::ClientContext;
use crate::error::{Error, Result};

impl CollectionEmbeddingsArgs {
    /// Print the embedding status of the collection `--collection-name` names.
    pub async fn execute(&self, ctx: &ClientContext, name: Option<&str>) -> Result<()> {
        let name = name
            .ok_or_else(|| Error::MissingInput("--collection-name must be provided".to_string()))?;
        let client = HttpClient::new(&ctx.url, &ctx.edge)?
            .with_auth_token(ctx.auth_token.clone())
            .with_verbose(ctx.verbose);
        let status = client.collection_embeddings(name).await?;
        println!("{}", serde_json::to_string_pretty(&status)?);
        Ok(())
    }
}
