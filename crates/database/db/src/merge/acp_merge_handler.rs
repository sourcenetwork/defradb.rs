use std::sync::Arc;

use acp::{DocumentACP, DocumentPermission, Identity};
use async_trait::async_trait;
use cid::Cid;
use defra_core::merge::{
    BlockMetadata, ExplicitReplayAuthorization, MergeBlock, MergeHandler, MergeOutcome,
    RecoveredBlockMetadata,
};
use identity::Identity as _;
use schema::CollectionVersion;
use storage::corekv::Store;

use crate::merge::merge_handler::hook::{CompositeFrame, CompositeMergeHook};
use crate::merge::merge_handler::{DbMergeHandler, MergeError};

pub type AcpMergeError = MergeError;

fn lookup_failed(error: acp::Error) -> MergeError {
    MergeError::MergeFailed(format!("ACP registration lookup failed: {error}"))
}

pub struct AcpCompositeMergeHook {
    document_acp: regolith::sync::OnceCell<Arc<dyn DocumentACP>>,
    local_identity: Option<Identity>,
}

impl AcpCompositeMergeHook {
    pub fn new(local_identity: Option<Identity>) -> Self {
        Self {
            document_acp: regolith::sync::OnceCell::new(),
            local_identity,
        }
    }

    pub fn set_document_acp(&self, acp: Arc<dyn DocumentACP>) {
        let _ = self.document_acp.set(acp);
    }

    fn document_acp(&self) -> Option<&Arc<dyn DocumentACP>> {
        self.document_acp.get()
    }

    /// Whether `signer` holds `permission` on `object`. The node's own
    /// identity always does.
    async fn signer_may(
        &self,
        acp: &dyn DocumentACP,
        signer: identity::Did,
        permission: DocumentPermission,
        policy: &schema::PolicyDescription,
        object: &str,
    ) -> Result<bool, MergeError> {
        let signer = Identity::Authenticated(signer);
        if self.local_identity.as_ref() == Some(&signer) {
            return Ok(true);
        }
        acp.check_doc_access(
            &signer,
            permission,
            &policy.id,
            &policy.resource_name,
            object,
        )
        .await
        .map_err(|e| MergeError::MergeFailed(format!("ACP access check failed: {}", e)))
    }
}

const DELETED_STATUS: u8 = 2;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl CompositeMergeHook for AcpCompositeMergeHook {
    fn supports_transactions(&self) -> bool {
        self.document_acp()
            .is_some_and(|acp| acp.supports_transactions())
    }

    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn bind_transaction(
        &self,
        view: datastore::NamespaceView,
    ) -> Option<Arc<dyn CompositeMergeHook>> {
        let acp = self.document_acp()?.bind_transaction(view)?;
        let hook = Self::new(self.local_identity.clone());
        hook.set_document_acp(acp);
        Some(Arc::new(hook))
    }

    fn guards_protected_updates(&self) -> bool {
        self.document_acp().is_some()
    }

    async fn on_protected_update(
        &self,
        doc_id: &str,
        collection: &CollectionVersion,
        frame: CompositeFrame<'_>,
    ) -> crate::Result<Option<MergeOutcome>> {
        self.on_protected_update_merge(doc_id, collection, frame)
            .await
            .map_err(crate::Error::from)
    }
}

impl AcpCompositeMergeHook {
    pub(crate) async fn on_protected_update_merge(
        &self,
        doc_id: &str,
        collection: &CollectionVersion,
        frame: CompositeFrame<'_>,
    ) -> Result<Option<MergeOutcome>, MergeError> {
        let Some(acp) = self.document_acp() else {
            return Ok(None);
        };
        let Some(policy) = &collection.policy else {
            return Ok(None);
        };
        // Receiver read access (including explicit replay) is independent of
        // the verified signer's authority to update this particular composite.
        if frame.is_genesis {
            return Ok(None);
        }
        // Only a registered document has anybody to refuse.
        if !acp
            .is_doc_registered(&policy.id, &policy.resource_name, doc_id)
            .await
            .map_err(lookup_failed)?
        {
            return Ok(None);
        }
        let permission = if frame.status == DELETED_STATUS {
            DocumentPermission::Delete
        } else {
            DocumentPermission::Update
        };
        let signer = frame.signer;
        let allowed = match signer {
            Some(signer) => {
                self.signer_may(acp.as_ref(), signer.clone(), permission, policy, doc_id)
                    .await?
            }
            None => false,
        };
        if allowed {
            return Ok(None);
        }
        Ok(Some(MergeOutcome::rejected(format!(
            "signer {} lacks {} permission on protected document {}",
            signer.map_or("unsigned", identity::Did::as_str),
            permission.as_str(),
            doc_id
        ))))
    }
}

pub struct AcpMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    inner: Arc<DbMergeHandler<S, B>>,
    hook: Arc<AcpCompositeMergeHook>,
}

impl<S, B> AcpMergeHandler<S, B>
where
    S: Store,
    B: blockstore::Blockstore,
{
    pub fn new(inner: Arc<DbMergeHandler<S, B>>) -> Self {
        let local_identity = inner
            .db
            .node_identity()
            .and_then(|identity| identity.did().ok().map(Identity::from));
        // Non-Send on wasm32, where the ACP traits it holds drop their `Send`
        // bounds for the single-threaded browser runtime.
        #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
        let hook = Arc::new(AcpCompositeMergeHook::new(local_identity));
        inner.set_composite_merge_hook(hook.clone());
        Self { inner, hook }
    }

    pub fn with_document_acp(self, acp: Arc<dyn DocumentACP>) -> Self
    where
        S: 'static,
        B: 'static,
    {
        self.set_document_acp(acp);
        self
    }

    /// The hook decides with the provider as the database installed it.
    pub fn set_document_acp(&self, acp: Arc<dyn DocumentACP>)
    where
        S: 'static,
        B: 'static,
    {
        self.inner.db.set_document_acp(acp);
        if let Some(installed) = self.inner.db.document_acp() {
            self.hook.set_document_acp(installed.clone());
        }
    }

    pub fn document_acp(&self) -> Option<&Arc<dyn DocumentACP>> {
        self.hook.document_acp()
    }

    pub fn inner(&self) -> &Arc<DbMergeHandler<S, B>> {
        &self.inner
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<S, B> MergeHandler for AcpMergeHandler<S, B>
where
    S: Store + 'static,
    B: blockstore::Blockstore + 'static,
{
    type Error = AcpMergeError;

    async fn validate_authorization(
        &self,
        authorization: Option<&ExplicitReplayAuthorization>,
        block: &MergeBlock,
    ) -> Result<(), Self::Error> {
        self.inner
            .validate_authorization(authorization, block)
            .await
    }

    async fn recover_block_metadata(
        &self,
        cid: &Cid,
        block_data: &[u8],
    ) -> Result<Option<RecoveredBlockMetadata>, Self::Error> {
        self.inner.recover_block_metadata(cid, block_data).await
    }

    async fn handle_block(
        &self,
        cid: &Cid,
        block_data: &[u8],
        metadata: BlockMetadata<'_>,
    ) -> Result<MergeOutcome, Self::Error> {
        self.inner.handle_block(cid, block_data, metadata).await
    }

    async fn handle_block_batch(
        &self,
        blocks: &[MergeBlock],
    ) -> Vec<Result<MergeOutcome, Self::Error>> {
        self.inner.handle_block_batch(blocks).await
    }
}
