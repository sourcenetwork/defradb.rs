use async_trait::async_trait;
use defra_core::merge::{BlockMetadata, MergeOutcome};
use defra_core::thread_bounds::{MaybeSend, MaybeSendSync};
use schema::CollectionVersion;

use super::MergeError;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait CompositePostCommitAction: MaybeSend {
    async fn run(self: Box<Self>) -> crate::Result<()>;
}

/// One composite frame as judged on its own, independent of the block that
/// carried it to this node.
#[derive(Debug, Clone, Copy)]
pub struct CompositeFrame<'a> {
    pub is_genesis: bool,
    pub status: u8,
    /// The DID this composite's own signature names. `None` when it is
    /// unsigned, its signature does not verify, or what the signature names
    /// is not a DID: then it names nobody a grant could cover.
    pub signer: Option<&'a identity::Did>,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait CompositeMergeHook: MaybeSendSync {
    fn supports_transactions(&self) -> bool {
        false
    }

    fn bind_transaction(
        &self,
        _view: datastore::NamespaceView,
    ) -> Option<std::sync::Arc<dyn CompositeMergeHook>> {
        None
    }

    /// Whether an unsigned document of `collection` is refused outright
    /// ([`crate::merge::unsigned`]).
    fn refuses_unsigned(&self, _collection: &CollectionVersion) -> bool {
        false
    }

    /// Whether `on_protected_update` can refuse anything, so the merge path
    /// only pays for per-frame signature verification when it matters.
    fn guards_protected_updates(&self) -> bool {
        false
    }

    /// Whether this hook lets current explicit replicators bypass its read gate.
    fn uses_replicator_bypass(&self) -> bool {
        false
    }

    async fn on_protected_update(
        &self,
        _doc_id: &str,
        _collection: &CollectionVersion,
        _frame: CompositeFrame<'_>,
    ) -> crate::Result<Option<MergeOutcome>> {
        Ok(None)
    }

    /// Whether a change to `collection` whose verified signer
    /// `on_protected_update` refuses is parked by its document and tried
    /// again when the document's relationships change, rather than
    /// rejected for good: the refusal depends on a remote provider's state,
    /// which a later grant changes.
    fn parks_refusals(&self, _collection: &CollectionVersion) -> bool {
        false
    }

    /// Whether frames of `collection` are planned by
    /// [`plan_replica`](Self::plan_replica): the node registers replicated
    /// documents of it with a remote provider.
    fn plans_replicas(&self, _collection: &CollectionVersion) -> bool {
        false
    }

    /// What the merge does about one frame of a collection
    /// [`plans_replicas`](Self::plans_replicas) names, before its
    /// transaction opens. `signer` is the DID verified from a genesis
    /// frame's own signature, and `None` for any other frame.
    async fn plan_replica(
        &self,
        _doc_id: &str,
        _collection: &CollectionVersion,
        _is_genesis: bool,
        _signer: Option<&str>,
    ) -> crate::Result<crate::merge::replica::ReplicaStep> {
        Ok(crate::merge::replica::ReplicaStep::Gate)
    }

    /// Whether a later frame of `doc_id` must let its genesis merge here
    /// first: the provider holds no registration for the document, and only
    /// the genesis says whether it has an owner to wait for
    /// ([`defra_core::Block::no_owner`]). Asked only about a document this
    /// node does not hold yet.
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "a merge decision, reported as the merge's own error"
        )
    )]
    async fn awaits_genesis(
        &self,
        _doc_id: &str,
        _collection: &CollectionVersion,
    ) -> Result<bool, MergeError> {
        Ok(false)
    }

    /// `no_owner` says the frame is the document's first block and states
    /// that the document has no owner. The statement is recorded only under
    /// the block's verified signature, which covers it, when the block is
    /// stored.
    async fn on_protected_composite(
        &self,
        _doc_id: &str,
        _collection: &CollectionVersion,
        _metadata: &BlockMetadata<'_>,
        _no_owner: bool,
    ) -> crate::Result<Option<MergeOutcome>> {
        Ok(None)
    }

    /// `no_owner` is as for
    /// [`on_protected_composite`](Self::on_protected_composite).
    async fn on_encrypted_link(
        &self,
        _doc_id: &str,
        _collection: &CollectionVersion,
        _metadata: &BlockMetadata<'_>,
        _no_owner: bool,
    ) -> crate::Result<Option<MergeOutcome>> {
        Ok(None)
    }

    /// What runs after a composite of `doc_id` committed. `relationships`
    /// are those the document carries through its `@policy(relation:)`
    /// fields, as far as this composite merged their values (a genesis
    /// does), which a registration of the document is sent with.
    fn post_commit_action(
        &self,
        _doc_id: &str,
        _collection: &CollectionVersion,
        _metadata: &BlockMetadata<'_>,
        _relationships: Vec<acp::DerivedRelationship>,
    ) -> Option<Box<dyn CompositePostCommitAction>> {
        None
    }
}
