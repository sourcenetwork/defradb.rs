//! A replicated composite of a document under a document policy, judged with
//! its document as a local write is (`access::documents`): refused when it
//! is unsigned, attested by another node, or refused by the rules; stored
//! otherwise, its document's state then made the merge of its valid blocks.

use super::composite::{CompositeMergeContext, CompositeMergeState};
use super::*;
use crate::access::authorship::read_author;
use crate::access::documents::{DocumentError, Incoming};

impl<S, B> DbMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    pub(crate) async fn persist_merged_document(
        &self,
        datastore: &mut NamespaceView,
        systemstore: &NamespaceView,
        context: &CompositeMergeContext<'_, '_>,
        state: &mut CompositeMergeState,
    ) -> std::result::Result<Option<MergeOutcome>, MergeError> {
        let outcome = self
            .persist_merged_document_unjudged(datastore, systemstore, context, state)
            .await?;
        if outcome.is_some() {
            return Ok(outcome);
        }
        let Some(collection) = context.collection.as_ref() else {
            return Ok(None);
        };
        let Some(policy_id) = self.db.judged_policy(collection) else {
            return Ok(None);
        };
        let refused = |error: DocumentError| Ok(Some(MergeOutcome::rejected(error.to_string())));
        let Some(signer) = self
            .verify_block_signature_merge(context.cid, context.block, &[])
            .await?
        else {
            return refused(DocumentError::Unsigned {
                doc_id: context.doc_id_str.to_owned(),
                cid: context.cid.to_string(),
            });
        };
        let node = self.db.node_did().map(|did| did.to_string());
        let attested = context.block.attested.as_deref();
        let Some(author) = read_author(&signer, attested, node.as_deref()) else {
            return refused(DocumentError::ForeignAttestation {
                doc_id: context.doc_id_str.to_owned(),
                cid: context.cid.to_string(),
                attested: attested.unwrap_or_default().to_owned(),
                signer,
            });
        };
        let settled = self
            .db
            .settle_block(
                systemstore,
                Incoming {
                    policy_id: &policy_id,
                    collection,
                    doc_id: context.doc_id_str,
                    doc_short_id: context.doc_short_id,
                    cid: *context.cid,
                    block: context.block,
                    author,
                    local: false,
                    merged: true,
                    se_key: self.se_enc_key(),
                },
            )
            .await;
        match settled {
            Ok(_) => {
                if self.db.options().auto_finalize
                    && crate::access::documents::auto_stamp::wants_stamp(context.block)
                {
                    crate::access::documents::auto_stamp::owe_stamp(
                        systemstore,
                        collection.resolved_root_id(),
                        context.doc_short_id,
                        &self.db.owed.requests,
                    )
                    .await
                    .map_err(|e| MergeError::MergeFailed(e.to_string()))?;
                }
                Ok(None)
            }
            Err(error @ DocumentError::Refused { .. })
            | Err(error @ DocumentError::BadPin { .. }) => refused(error),
            Err(error) => Err(MergeError::MergeFailed(error.to_string())),
        }
    }
}
