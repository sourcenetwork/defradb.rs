//! An explicit finalize: an empty block on top of a document's heads, pinning
//! the log's heads, by a finalizer of the document; a caller who does not
//! finalize it in the log the transaction reads is refused, and a caller with
//! no identity is decided as everyone. In a document whose
//! create is final it is a stamp, and vouches for every block beneath it
//! whose author its pinned view accepts as a writer.
//!
//! The block's bytes come from the transaction's reads (the heads), so its
//! signature is a prepared input: an attempt that finds none for the exact
//! bytes ends, the key signs them outside the transaction, and the attempt
//! runs again.

use std::sync::Arc;

use cid::Cid;
use defra_core::block::Block;
use defra_core::RequestContext;
use query::error::QueryError;
use query::prepared::PreparedInputMemo;
use relationship_log::FINALIZE;
use storage::corekv::Store;

use super::settle::Incoming;
use super::DocumentError;
use crate::access::relationships::{current, Stores};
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
        let inputs = PreparedInputMemo::default();
        loop {
            match self
                .finalize_attempt(&collection, &context, &policy_id, &doc_id, &author, &inputs)
                .await
            {
                Err(crate::Error::Query(QueryError::NeedsInput(request))) => {
                    inputs
                        .answer_wave(&request, |wave| {
                            crate::write::prepare::resolve_inputs(self, &context, wave)
                        })
                        .await?;
                }
                outcome => return outcome,
            }
        }
    }

    /// One attempt of [`Self::finalize_document`], signing with what
    /// `inputs` holds.
    async fn finalize_attempt(
        self: &Arc<Self>,
        collection: &crate::collection::Collection,
        context: &RequestContext,
        policy_id: &str,
        doc_id: &str,
        author: &str,
        inputs: &PreparedInputMemo,
    ) -> crate::Result<Cid> {
        let db = Arc::clone(self);
        let (collection, context, policy_id, doc_id, author, inputs) = (
            collection.clone(),
            context.clone(),
            policy_id.to_owned(),
            doc_id.to_owned(),
            author.to_owned(),
            inputs.clone(),
        );
        self.transact_db(move |txn| {
            let (db, collection, context, policy_id, doc_id, author, inputs) = (
                db.clone(),
                collection.clone(),
                context.clone(),
                policy_id.clone(),
                doc_id.clone(),
                author.clone(),
                inputs.clone(),
            );
            Box::pin(async move {
                let systemstore = txn.systemstore()?;
                let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, &doc_id).await?
                else {
                    return Err(crate::Error::DocumentNotFound(doc_id.clone()));
                };
                // Decided on the log this transaction reads, so a revocation
                // that commits first aborts the stamp and the re-run refuses.
                let log = current(&Stores::of(&systemstore), &policy_id).await?;
                // A caller with no identity is decided as everyone, as its
                // update is, though the node writes the stamp as itself.
                let anonymous = context.identity().is_none_or(str::is_empty);
                let decided = if anonymous {
                    super::share::EVERYONE.to_owned()
                } else {
                    author.clone()
                };
                let finalizes = log
                    .state
                    .holds_permission(&doc_id, &decided, FINALIZE)
                    .map_err(|e| crate::access::relationships::RelationshipError::Judge {
                        policy_id: policy_id.clone(),
                        reason: e.to_string(),
                    })?;
                if !finalizes {
                    let refused = if anonymous {
                        DocumentError::AnonymousNotFinalizer {
                            doc_id: doc_id.clone(),
                        }
                    } else {
                        DocumentError::NotFinalizer {
                            doc_id: doc_id.clone(),
                            author: author.clone(),
                        }
                    };
                    return Err(refused.into());
                }
                let access = db
                    .block_access(&collection, &systemstore, &context, doc_ref.doc_short_id)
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
                    Some(&inputs),
                    None,
                    &access,
                    1,
                )
                .await
                .map_err(|e| crate::Error::Query(e.into_query_error()))?;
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
                .await?;
                super::announce::stamp_on_commit(
                    &super::announce::Publish::of(&db),
                    |callback| txn.on_commit(callback),
                    &collection,
                    &doc_id,
                    written.cid,
                    &written.block,
                    context.creator().map(str::to_owned),
                )?;
                Ok(written.cid)
            })
        })
        .await
    }
}
