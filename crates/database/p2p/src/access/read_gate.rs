//! Serve-boundary read gate primitives for the CAR serve path.

use std::sync::Arc;

use async_trait::async_trait;
use cid::Cid;
use defra_core::{is_lens_block, Block as DefraBlock, Signature};

use crate::peer_identity::PeerIdentityResolver;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockAcpMeta {
    pub collection_id: String,
    pub is_branchable: bool,
    pub policy: Option<(String, String)>,
    pub doc_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockClass {
    Allow,
    Data(BlockAcpMeta),
    Deny,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait BlockClassifier: defra_core::thread_bounds::MaybeSendSync {
    async fn classify(&self, cid: &Cid, data: &[u8]) -> BlockClass;

    /// Classify from durable metadata alone, for authorization decisions on
    /// payloads the caller must not read — an oversized block that can only
    /// be re-advertised as a notice must not cost its full disk read and hash
    /// merely to be denied. `None` means the metadata is unavailable; callers
    /// fail closed on it.
    async fn classify_indexed(&self, _cid: &Cid) -> Option<BlockClass> {
        None
    }

    fn receives_checkpoints(&self) -> bool {
        false
    }

    /// Stage a checkpoint for a CID rooted in the local fetch request.
    /// Return true only after verified evidence is durably staged.
    async fn stage_checkpoint(
        &self,
        _requested: &Cid,
        _notice: &crate::sync::car::CarCheckpoint,
    ) -> crate::error::Result<bool> {
        Ok(false)
    }

    /// Missing collection links already replaced by installed checkpoints.
    async fn compacted_collection_links(
        &self,
        _collection_version: &str,
        _missing: &[Cid],
    ) -> crate::error::Result<Vec<Cid>> {
        Ok(Vec::new())
    }

    /// Resolve a document from verified staged evidence during collection sync.
    async fn checkpoint_document(
        &self,
        _missing: &Cid,
        _cut: &Cid,
        _collection_version: &str,
    ) -> crate::error::Result<Option<String>> {
        Ok(None)
    }

    /// Heads needed to recover the requested document from a verified cut.
    async fn checkpoint_heads(
        &self,
        _missing: &Cid,
        _cut: &Cid,
        _doc_id: &str,
        _collection_version: &str,
    ) -> crate::error::Result<Option<Vec<Cid>>> {
        Ok(None)
    }

    /// Install a verified cut after its heads are durable locally.
    async fn install_checkpoint(
        &self,
        _missing: &Cid,
        _cut: &Cid,
        _doc_id: &str,
        _collection_version: &str,
    ) -> crate::error::Result<bool> {
        Ok(false)
    }

    /// Stored evidence for a removed block. The coordinator authorizes the
    /// removed block and its cut before disclosing the notice.
    async fn checkpoint_for(&self, _cid: &Cid) -> Option<crate::sync::car::CarCheckpoint> {
        None
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait BlockReadGate: defra_core::thread_bounds::MaybeSendSync {
    async fn may_read(&self, identity: &acp::Identity, meta: &BlockAcpMeta) -> bool;
}

pub struct ServeAcp {
    pub resolver: Arc<dyn PeerIdentityResolver>,
    pub gate: Arc<dyn BlockReadGate>,
}

pub struct LateBoundServeAcp(regolith::sync::OnceCell<ServeAcp>);

impl Default for LateBoundServeAcp {
    fn default() -> Self {
        Self(regolith::sync::OnceCell::new())
    }
}

impl LateBoundServeAcp {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&self, serve: ServeAcp) {
        let _ = self.0.set(serve);
    }

    pub fn get(&self) -> Option<&ServeAcp> {
        self.0.get()
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultBlockClassifier;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl BlockClassifier for DefaultBlockClassifier {
    async fn classify(&self, cid: &Cid, data: &[u8]) -> BlockClass {
        match defra_core::block::generate_cid_from_bytes(data) {
            Ok(actual) if &actual == cid => {}
            _ => return BlockClass::Deny,
        }

        if Signature::from_dag_cbor(data).is_ok() {
            return BlockClass::Allow;
        }

        match DefraBlock::from_dag_cbor(data) {
            Ok(block) => {
                if block.delta.is_definition() {
                    return BlockClass::Allow;
                }
                BlockClass::Deny
            }
            Err(_) if is_lens_block(data) => BlockClass::Allow,
            Err(_) => BlockClass::Deny,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AllowAllBlockReadGate;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl BlockReadGate for AllowAllBlockReadGate {
    async fn may_read(&self, _identity: &acp::Identity, _meta: &BlockAcpMeta) -> bool {
        true
    }
}
