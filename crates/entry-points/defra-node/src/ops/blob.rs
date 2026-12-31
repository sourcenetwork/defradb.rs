//! Blob values read as the caller `context` names.

use std::sync::Arc;

use db::{BlobReader, BlobSeekReader};
use defra_core::RequestContext;

use super::acting_identity;
use crate::{run_on_pool, Error, Node, Result};

impl Node {
    /// [`crate::Node::read_blob`].
    pub(crate) async fn read_blob_in(
        &self,
        context: &RequestContext,
        collection: &str,
        doc_id: &str,
        field: &str,
        version: Option<&str>,
    ) -> Result<BlobSeekReader> {
        let identity = acting_identity(context)?;
        // Never the unbound handle: it knows nothing of who is asking.
        let rest = self.state().rest.bind_request(context).ok_or_else(|| {
            Error::Query(query::QueryError::execution(
                "Blob reads are not available on this node",
            ))
        })?;
        let (collection, doc_id) = (collection.to_owned(), doc_id.to_owned());
        let (field, version) = (field.to_owned(), version.map(str::to_owned));
        let handle = run_on_pool!(self.pool(), async move {
            rest.get_blob(
                &collection,
                &doc_id,
                &field,
                version.as_deref(),
                identity.as_ref(),
            )
            .await
            .map_err(Error::from)
        })?;
        let reader = BlobReader::new(Arc::clone(&self.state().database), handle);
        Ok(BlobSeekReader::new(reader))
    }
}
