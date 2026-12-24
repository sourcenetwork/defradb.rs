//! A local write to a document under a document policy: signed by its
//! author's key or attested by the node's, pinning the log's heads, and
//! judged in its own transaction before it commits.

use cid::Cid;
use defra_core::block::Block;
use defra_core::RequestContext;
use query::error::QueryError;
use storage::corekv::Store;

use super::settle::Incoming;
use crate::access::relationships::{pinning_heads, Stores};
use crate::access::signed::Signer;
use crate::block::builder::{BlockAccess, DocHeadsSnapshot};
use crate::collection::Collection;
use crate::database::DB;

impl<S> DB<S>
where
    S: Store,
{
    /// The policy `collection` is judged under, when this node judges its
    /// documents' blocks.
    pub(crate) fn judged_policy(&self, collection: &Collection) -> Option<String> {
        collection
            .schema()
            .policy
            .as_ref()
            .filter(|_| self.relationships_logged())
            .map(|policy| policy.id.clone())
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// `context` as a write to `collection` runs in: under a document policy
    /// it signs with its author's key or the node's, attesting the caller,
    /// whatever the node's signing setting; elsewhere it is unchanged.
    pub(crate) fn policy_context(
        &self,
        collection: &Collection,
        context: &RequestContext,
    ) -> query::error::Result<RequestContext> {
        if self.judged_policy(collection).is_none() {
            return Ok(context.clone());
        }
        let authorship = self
            .authorship(context)
            .map_err(|e| QueryError::permission_denied(e.to_string()))?;
        Ok(authorship.apply(context))
    }

    /// What an update, delete or stamp of the document `doc_short_id` of
    /// `collection` carries in the transaction of `systemstore`: the heads of
    /// the policy's log as the transaction reads them, covering what the
    /// document's heads pin, and the attested caller.
    pub(crate) async fn block_access(
        &self,
        collection: &Collection,
        systemstore: &datastore::NamespaceView,
        context: &RequestContext,
        doc_short_id: u64,
    ) -> query::error::Result<BlockAccess> {
        let Some(policy_id) = self.judged_policy(collection) else {
            return Ok(BlockAccess::default());
        };
        let parents = DocHeadsSnapshot::load(
            &systemstore.sibling(storage::namespace::Namespace::Headstore),
            doc_short_id,
        )
        .await
        .map_err(|e| QueryError::execution(e.to_string()))?
        .field_heads("C");
        let attested = context.attested().is_some();
        let heads = pinning_heads(&Stores::of(systemstore), &policy_id, attested, &parents)
            .await
            .map_err(|e| QueryError::execution(e.to_string()))?;
        Ok(BlockAccess {
            pin: Some(heads.iter().map(ToString::to_string).collect()),
            attested: context.attested().map(str::to_owned),
        })
    }

    /// The author of what `context` writes under a document policy: the
    /// caller it attests, or the key it signs with.
    pub(crate) fn written_by(context: &RequestContext) -> query::error::Result<String> {
        if let Some(attested) = context.attested() {
            return Ok(attested.to_owned());
        }
        context
            .signing()
            .cloned()
            .and_then(Signer::from_config)
            .map(|signer| signer.did().to_owned())
            .ok_or_else(|| {
                QueryError::permission_denied(
                    "a block of a collection with a document policy must be signed",
                )
            })
    }

    /// Judge the block `cid` this node just wrote to `doc_id`, in the
    /// transaction of `systemstore`; a block the node would judge void or
    /// refuse fails the write.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn settle_local(
        &self,
        systemstore: &datastore::NamespaceView,
        collection: &Collection,
        doc_id: &str,
        doc_short_id: u64,
        cid: Cid,
        block: &[u8],
        context: &RequestContext,
    ) -> query::error::Result<()> {
        let Some(policy_id) = self.judged_policy(collection) else {
            return Ok(());
        };
        let block =
            Block::from_dag_cbor(block).map_err(|e| QueryError::execution(e.to_string()))?;
        let author = Self::written_by(context)?;
        self.settle_block(
            systemstore,
            Incoming {
                policy_id: &policy_id,
                collection,
                doc_id,
                doc_short_id,
                cid,
                block: &block,
                author,
                local: true,
                merged: true,
                se_key: None,
            },
        )
        .await
        .map(|_| ())
        .map_err(|e| match e {
            super::DocumentError::Refused { .. } | super::DocumentError::Void { .. } => {
                QueryError::permission_denied(e.to_string())
            }
            other => QueryError::execution(other.to_string()),
        })
    }
}
