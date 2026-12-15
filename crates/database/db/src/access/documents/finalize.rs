//! An explicit finalize: an empty block on top of a document's heads, pinning
//! the log's heads, by a finalizer of the document. In a document whose
//! create is final it is a stamp, and vouches for every block beneath it
//! whose author its pinned view accepts as a writer.

use std::sync::Arc;

use cid::Cid;
use defra_core::block::Block;
use defra_core::RequestContext;
use storage::corekv::Store;

use super::settle::Incoming;
use super::DocumentError;
use crate::block::builder::write_composite_block;
use crate::database::DB;

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Stamp the document `doc_id` of `collection_name` as the caller of
    /// `context`, returning the stamp's CID.
    pub async fn finalize_document(
        self: &Arc<Self>,
        context: &RequestContext,
        collection_name: &str,
        doc_id: &str,
    ) -> crate::Result<Cid> {
        let collection = self
            .get_collection(collection_name)?
            .ok_or_else(|| crate::Error::CollectionNotFound(collection_name.to_owned()))?;
        let Some(policy_id) = self.judged_policy(&collection) else {
            return Err(crate::Error::Other(format!(
                "collection {collection_name} has no document policy: only a document under one is finalized"
            )));
        };
        let context = self
            .policy_context(&collection, context)
            .map_err(|e| crate::Error::Other(e.to_string()))?;
        let author = Self::written_by(&context).map_err(|e| crate::Error::Other(e.to_string()))?;
        let doc_id = doc_id.to_owned();
        let db = Arc::clone(self);
        self.transact_db(move |txn| {
            let (db, collection, context, policy_id, doc_id, author) = (
                db.clone(),
                collection.clone(),
                context.clone(),
                policy_id.clone(),
                doc_id.clone(),
                author.clone(),
            );
            Box::pin(async move {
                let systemstore = txn.systemstore()?;
                let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, &doc_id).await?
                else {
                    return Err(crate::Error::DocumentNotFound(doc_id.clone()));
                };
                let access = db
                    .block_access(&collection, &systemstore, &context)
                    .await
                    .map_err(|e| crate::Error::Other(e.to_string()))?;
                let written = write_composite_block(
                    &txn.blockstore()?,
                    &txn.headstore()?,
                    &doc_id,
                    doc_ref.doc_short_id,
                    collection.version_id(),
                    context.signing(),
                    None,
                    None,
                    None,
                    &access,
                    1,
                )
                .await
                .map_err(|e| crate::Error::Other(e.to_string()))?;
                crate::docid::map::set_block_doc_id_mapping(
                    &systemstore,
                    &written.cid.to_string(),
                    &doc_id,
                )
                .await?;
                let block = Block::from_dag_cbor(&written.block)
                    .map_err(|e| crate::Error::Other(e.to_string()))?;
                db.settle_block(
                    &systemstore,
                    Incoming {
                        policy_id: &policy_id,
                        collection: &collection,
                        doc_id: &doc_id,
                        doc_short_id: doc_ref.doc_short_id,
                        cid: written.cid,
                        block: &block,
                        author,
                        local: true,
                        merged: false,
                        se_key: None,
                    },
                )
                .await
                .map_err(|e| match e {
                    DocumentError::Db(error) => *error,
                    other => crate::Error::Other(other.to_string()),
                })?;
                Ok(written.cid)
            })
        })
        .await
    }
}
