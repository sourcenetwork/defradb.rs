//! Views as the caller `context` names, on the database's worker pool.

use defra_core::RequestContext;
use schema::CollectionVersion;

use super::handle::NodeOps;
use crate::{run_on_pool, Result};

impl NodeOps {
    /// [`crate::Node::add_view`].
    pub(crate) async fn add_view(
        &self,
        context: &RequestContext,
        source_query: &str,
        target_sdl: &str,
        transform: Option<&str>,
    ) -> Result<Vec<CollectionVersion>> {
        let (ops, context) = (self.schema_ops.clone(), context.clone());
        let (query, sdl) = (source_query.to_owned(), target_sdl.to_owned());
        let transform = transform.map(str::to_owned);
        run_on_pool!(self.pool(), async move {
            ops.add_view(&context, &query, &sdl, transform.as_deref())
                .await
        })
    }

    /// [`crate::Node::refresh_views`].
    pub(crate) async fn refresh_views(
        &self,
        context: &RequestContext,
        selector: db::CollectionSelector,
    ) -> Result<()> {
        let (ops, context) = (self.schema_ops.clone(), context.clone());
        run_on_pool!(self.pool(), async move {
            ops.refresh_views(&context, selector).await
        })
    }
}
