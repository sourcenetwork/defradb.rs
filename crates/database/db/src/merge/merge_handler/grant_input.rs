use super::*;
use crate::merge::owned_metadata::OwnedMetadata;

#[cfg(test)]
#[path = "../../../tests/merge/grant_input_contract.rs"]
mod tests;

pub(super) type GrantInputs = Arc<HopscotchMap<Vec<u8>, Option<MergeOutcome>, RandomState>>;

pub(super) fn inputs() -> GrantInputs {
    Arc::new(HopscotchMap::with_hasher(RandomState::default()))
}

/// The complete fallback hook request, resolved only after the attempt ends.
#[derive(Debug)]
pub struct GrantInput {
    key: Vec<u8>,
    collection: CollectionVersion,
    doc: String,
    metadata: OwnedMetadata,
    no_owner: bool,
}

impl DbMergeHandler {
    pub(super) fn with_grant_inputs(&self, inputs: GrantInputs) -> Self {
        let mut handler = self.clone();
        handler.grant_inputs = Some(inputs);
        handler
    }

    pub(super) async fn prepare_grant_fallback(
        &self,
        collection: &CollectionVersion,
        doc: &str,
        metadata: &BlockMetadata<'_>,
        no_owner: bool,
    ) -> Result<Option<MergeOutcome>, MergeError> {
        let hook = self
            .composite_merge_hook()
            .ok_or_else(|| MergeError::MergeFailed("ACP fallback has no hook".into()))?;
        let Some(inputs) = &self.grant_inputs else {
            return hook
                .on_protected_composite(doc, collection, metadata, no_owner)
                .await
                .map_err(MergeError::from);
        };
        let authorization = metadata.explicit_replay_authorization.as_ref().map(|a| {
            (
                &a.source_peer_id,
                &a.target_peer_id,
                &a.collection_id,
                &a.authorizer_did,
                a.expires_at,
                &a.capability,
            )
        });
        let key = serde_json::to_vec(&(
            collection,
            doc,
            no_owner,
            metadata.doc_id,
            metadata.collection_id,
            metadata.creator,
            metadata.sender_peer,
            metadata.is_explicit_replicator,
            authorization,
            &metadata.verified_creator,
            metadata.is_recovery,
            metadata.is_schema_block,
        ))
        .map_err(MergeError::GrantInputEncode)?;
        if let Some(answer) = inputs.get(&key) {
            return Ok(answer);
        }
        Err(MergeError::NeedsGrantInput(Box::new(GrantInput {
            key,
            collection: collection.clone(),
            doc: doc.into(),
            metadata: OwnedMetadata::of(metadata),
            no_owner,
        })))
    }

    pub(super) async fn answer_grant_input(
        &self,
        inputs: &GrantInputs,
        request: GrantInput,
    ) -> Result<(), MergeError> {
        if inputs.contains_key(&request.key) {
            return Err(MergeError::MergeFailed(
                "merge requested an ACP fallback it already received".into(),
            ));
        }
        let hook = self
            .composite_merge_hook()
            .ok_or_else(|| MergeError::MergeFailed("ACP fallback has no hook".into()))?;
        let answer = hook
            .on_protected_composite(
                &request.doc,
                &request.collection,
                &request.metadata.borrowed(),
                request.no_owner,
            )
            .await?;
        inputs.insert(request.key, answer);
        Ok(())
    }

    /// Answers what one pass over a batch asked, together. Blocks of one
    /// document can ask the same question, which is answered once.
    pub(super) async fn answer_grant_inputs(
        &self,
        inputs: &GrantInputs,
        requests: Vec<GrantInput>,
    ) -> Result<(), MergeError> {
        let mut asked = RapidHashSet::default();
        let answers: Vec<_> = requests
            .into_iter()
            .filter(|request| asked.insert(request.key.clone()))
            .map(|request| self.answer_grant_input(inputs, request))
            .collect();
        futures::future::try_join_all(answers).await.map(drop)
    }
}
