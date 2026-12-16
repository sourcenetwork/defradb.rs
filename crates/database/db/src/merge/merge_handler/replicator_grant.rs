use super::*;
use crate::merge::replica::ReplicaStep;

#[cfg(test)]
#[path = "../../../tests/merge/replicator_grant_contract.rs"]
mod tests;

pub(super) struct ReplicatorDecision<'request, 'metadata> {
    doc_id_str: &'request str,
    collection: Option<&'request Collection>,
    metadata: &'request BlockMetadata<'metadata>,
    replica: &'request ReplicaStep,
    no_owner: bool,
}

impl<'request, 'metadata> ReplicatorDecision<'request, 'metadata> {
    pub(super) fn new(
        collection: Option<&'request Collection>,
        metadata: &'request BlockMetadata<'metadata>,
        doc: &'request str,
        no_owner: bool,
        replica: &'request ReplicaStep,
    ) -> Self {
        Self {
            doc_id_str: doc,
            collection,
            metadata,
            replica,
            no_owner,
        }
    }
}

impl<S, B> DbMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    pub(super) async fn check_replicator_grant(
        &self,
        systemstore: &NamespaceView,
        context: ReplicatorDecision<'_, '_>,
    ) -> Result<Option<MergeOutcome>, MergeError> {
        let Some(collection) = context.collection else {
            return Ok(None);
        };
        if collection.schema().policy.is_none()
            || self.is_governed(collection.schema())
            || !matches!(
                context.replica,
                ReplicaStep::Gate | ReplicaStep::Adopt { .. }
            )
        {
            return Ok(None);
        }
        let Some(hook) = self.composite_merge_hook() else {
            return Ok(None);
        };
        if !hook.uses_replicator_bypass() {
            return Ok(None);
        }
        let mut metadata = context.metadata.clone();
        if metadata.is_explicit_replicator && metadata.explicit_replay_authorization.is_none() {
            let peerstore = systemstore.sibling(storage::namespace::Namespace::Peerstore);
            metadata.is_explicit_replicator = match metadata.sender_peer {
                Some(peer) => storage::stores::Peerstore::<S>::replicator_in(&peerstore, peer)
                    .await
                    .map_err(crate::Error::from)?
                    .map(|bytes| p2p::ReplicatorInfo::from_bytes(&bytes))
                    .transpose()
                    .map_err(MergeError::ReplicatorGrant)?
                    .is_some_and(|info| {
                        info.collections
                            .iter()
                            .any(|id| id == collection.collection_id())
                    }),
                None => false,
            };
        }
        if metadata.allows_explicit_replay_for(collection.collection_id()) {
            return Ok(None);
        }
        if hook.supports_transactions() {
            let scoped = hook
                .bind_transaction(systemstore.sibling(storage::namespace::Namespace::Acpstore))
                .ok_or_else(|| {
                    MergeError::MergeFailed(
                        "transactional ACP hook did not bind the merge transaction".into(),
                    )
                })?;
            return scoped
                .on_protected_composite(
                    context.doc_id_str,
                    collection.schema(),
                    &metadata,
                    context.no_owner,
                )
                .await
                .map_err(MergeError::from);
        }
        self.prepare_grant_fallback(
            collection.schema(),
            context.doc_id_str,
            &metadata,
            context.no_owner,
        )
        .await
    }
}
