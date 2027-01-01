use defra_core::merge::{BlockMetadata, ExplicitReplayAuthorization};

/// A block's metadata, owned, so it can outlive the call that brought it: a
/// merge handed to its worker, or a question a merge attempt ends with.
#[derive(Debug)]
pub(crate) struct OwnedMetadata {
    doc_id: Option<String>,
    collection_id: Option<String>,
    creator: Option<String>,
    sender_peer: Option<String>,
    is_explicit_replicator: bool,
    explicit_replay_authorization: Option<ExplicitReplayAuthorization>,
    verified_creator: Option<String>,
    is_recovery: bool,
    is_schema_block: bool,
    is_restore: bool,
}

impl OwnedMetadata {
    pub(crate) fn of(metadata: &BlockMetadata<'_>) -> Self {
        let owned = |value: Option<&str>| value.map(str::to_owned);
        Self {
            doc_id: owned(metadata.doc_id),
            collection_id: owned(metadata.collection_id),
            creator: owned(metadata.creator),
            sender_peer: owned(metadata.sender_peer),
            is_explicit_replicator: metadata.is_explicit_replicator,
            explicit_replay_authorization: metadata.explicit_replay_authorization.clone(),
            verified_creator: metadata.verified_creator.clone(),
            is_recovery: metadata.is_recovery,
            is_schema_block: metadata.is_schema_block,
            is_restore: metadata.is_restore,
        }
    }

    pub(crate) fn borrowed(&self) -> BlockMetadata<'_> {
        BlockMetadata {
            doc_id: self.doc_id.as_deref(),
            collection_id: self.collection_id.as_deref(),
            creator: self.creator.as_deref(),
            sender_peer: self.sender_peer.as_deref(),
            is_explicit_replicator: self.is_explicit_replicator,
            explicit_replay_authorization: self.explicit_replay_authorization.clone(),
            verified_creator: self.verified_creator.clone(),
            is_recovery: self.is_recovery,
            is_schema_block: self.is_schema_block,
            is_restore: self.is_restore,
        }
    }
}
