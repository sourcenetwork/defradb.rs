//! The PG wire protocol's schema manager over the node's client API.

use std::sync::Arc;

use async_trait::async_trait;
use defra_core::RequestContext;

/// [`pg_compat::SchemaManager`] over the node's [`db::Client`]: a PG client
/// adds collections as the node's own ambient caller.
pub(crate) struct PgSchema(pub(crate) Arc<dyn db::Client>);

#[async_trait]
impl pg_compat::SchemaManager for PgSchema {
    async fn add_collection(&self, sdl: &str) -> pg_compat::Result<()> {
        self.0
            .add_collection(&RequestContext::ambient(), sdl, schema::IfExists::Refuse)
            .await
            .map(|_| ())
            .map_err(|error| pg_compat::PgCompatError::Schema(error.to_string()))
    }
}
