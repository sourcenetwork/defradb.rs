//! A replicated composite of a document under a document policy, judged with
//! its document as a local write is (`access::documents`): refused when it
//! is unsigned, attested by another node, or refused by the rules for a
//! reason no record can change; kept apart, committed with no head, when its
//! author lacks standing in what it pins; stored otherwise, its document's
//! state then made the merge of its valid blocks.

use super::composite::{CompositeMergeContext, CompositeMergeState};
use super::*;
use crate::access::authorship::read_author;
use crate::access::documents::{DocumentError, Incoming, Missing};
use crate::merge::governance::WaitKey;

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
        if context.block.heads.as_deref().is_none_or(<[Cid]>::is_empty) {
            let links = self
                .merged_relationships(collection.schema(), &state.field_values)
                .await;
            self.db
                .bind_received_first_block(
                    systemstore,
                    &policy_id,
                    context.doc_id_str,
                    &author,
                    collection.collection_id(),
                    &links,
                )
                .await
                .map_err(|e| MergeError::MergeFailed(e.to_string()))?;
        }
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
            Ok(crate::access::documents::Settled {
                kept_apart: Some(reason),
                ..
            }) => {
                state.kept_apart = true;
                Ok(Some(MergeOutcome::terminal_skip(reason)))
            }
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

    /// What the received block `cid` of `doc_id`, in a collection under a
    /// document policy, waits for before it is merged: `None` when nothing,
    /// or when the collection has no policy this node judges.
    pub(crate) async fn access_wait(
        &self,
        cid: &Cid,
        block: &Block,
        doc_id: &str,
        collection: &crate::collection::Collection,
        sender: Option<&str>,
    ) -> std::result::Result<Option<Vec<WaitKey>>, MergeError> {
        let Some(policy_id) = self.db.judged_policy(collection) else {
            return Ok(None);
        };
        if let Some(sender) = sender.filter(|sender| !sender.is_empty()) {
            self.access_senders
                .insert((sender.to_owned(), policy_id.clone()), ());
        }
        let txn = self.db.new_txn(true).await.map_err(MergeError::Database)?;
        let systemstore = txn.systemstore().map_err(MergeError::Database)?;
        let missing =
            crate::access::documents::missing(&systemstore, &policy_id, doc_id, cid, block).await;
        let _ = txn.discard();
        let missing = match missing {
            Ok(missing) => missing,
            Err(DocumentError::BadPin { .. }) => return Ok(None),
            Err(error) => return Err(MergeError::MergeFailed(error.to_string())),
        };
        if missing.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            missing
                .into_iter()
                .map(|missing| match missing {
                    Missing::Policy => WaitKey::Policy(policy_id.clone()),
                    Missing::Operation(cid) => WaitKey::Operation(cid),
                    Missing::Create => WaitKey::Created(doc_id.to_owned()),
                })
                .collect(),
        ))
    }
}

impl<S, B> DbMergeHandler<S, B>
where
    S: Store + 'static,
    B: blockstore::Blockstore + 'static,
{
    /// The peers that sent this node blocks of a collection under
    /// `policy_id`.
    pub fn access_senders(&self, policy_id: &str) -> Vec<String> {
        self.access_senders
            .iter()
            .filter(|((_, policy), ())| policy == policy_id)
            .map(|((peer, _), ())| peer)
            .collect()
    }

    /// Re-drive the received blocks held back for `operations` of a policy,
    /// the creates of `created` documents among them, or for `policies` the
    /// node now holds: they were stored by a transaction that committed.
    pub async fn release_access(
        &self,
        operations: &[Cid],
        created: &[String],
        policies: &[String],
    ) {
        if !self.deferred.has_waiters() {
            return;
        }
        let keys = operations
            .iter()
            .map(|cid| WaitKey::Operation(*cid))
            .chain(created.iter().map(|doc| WaitKey::Created(doc.clone())))
            .chain(policies.iter().map(|id| WaitKey::Policy(id.clone())));
        self.deferred.release(keys);
        self.redrive_deferred().await;
    }

    /// Re-drive what waits on `doc_id`, whose verdicts a commit changed so
    /// that a block of it left waiting or the blocks that count changed: the
    /// blocks built on its first block, and a peer's chunks of it.
    pub(crate) async fn release_judged_document(&self, doc_id: String) {
        self.deferred
            .release([WaitKey::Created(doc_id.clone()), WaitKey::Document(doc_id)]);
        self.redrive_deferred().await;
    }
}
