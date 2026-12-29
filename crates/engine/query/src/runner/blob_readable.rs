//! Finds a document a writer may read among those that hold a Blob value.

use std::sync::Arc;

use identity::Did;

use crate::error::{QueryError, Result};
use crate::fetcher::{BlobHolder, BlobHolders};
use crate::prepared::PreparedInputRequest;

use super::QueryRunner;

/// How node access control words a refusal, whatever else may have failed.
const REFUSED: &str = "not authorized to perform operation. Permission: ";

impl QueryRunner {
    pub(super) async fn resolve_blob_readable_input(
        &self,
        input: &PreparedInputRequest,
    ) -> Result<Arc<[u8]>> {
        let asked = BlobHolders::from_request(input)?;
        let identity = asked
            .identity
            .as_deref()
            .map(Did::new)
            .transpose()
            .map_err(|error| QueryError::execution(error.to_string()))?;
        let bypassing = self.with_dac_bypass_as_decided(asked.dac_bypass);
        let runner = bypassing.as_ref().unwrap_or(self);
        for (place, holder) in asked.holders.iter().enumerate() {
            if runner.may_read_holder(identity.as_ref(), holder).await? {
                return BlobHolders::answer(Some(place));
            }
        }
        BlobHolders::answer(None)
    }

    /// Whether a query by `identity` would show the document `holder` names.
    async fn may_read_holder(&self, identity: Option<&Did>, holder: &BlobHolder) -> Result<bool> {
        let Some(collection) = self
            .effective_provider()
            .get_collection_by_collection_id(&holder.collection_id)
            .await?
        else {
            return Ok(false);
        };
        let context = self
            .context()
            .into_owned()
            .with_txn(None)
            .with_identity(identity.map(ToString::to_string));
        let read = acp::nac::NodePermission::DocumentRead;
        let node = self
            .registry
            .check_collection_access_as(&context, &holder.collection_id, read)
            .await;
        if let Err(error) = node {
            let text = error.to_string();
            if text.starts_with(REFUSED) {
                return Ok(false);
            }
            return Err(QueryError::execution(text));
        }
        match self.read_gate(identity, &collection) {
            Some(gate) => gate.allows(&holder.doc_id).await,
            None => Ok(true),
        }
    }
}
