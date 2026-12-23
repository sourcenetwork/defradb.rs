//! Serve-boundary read gate primitives for the CAR serve path.

use std::sync::Arc;

use async_trait::async_trait;
use cid::Cid;
use defra_core::{is_lens_block, Block as DefraBlock, Signature};

use crate::peer_identity::{PeerIdentityResolver, Unproved};
use crate::transport::PeerId;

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
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait BlockReadGate: defra_core::thread_bounds::MaybeSendSync {
    /// Whether the blocks `meta` attributes may be sent to the peer that
    /// proved `identity`: under a policy judged with a relationship log,
    /// whether that identity holds `share` on one of the documents.
    async fn may_read(&self, identity: &acp::Identity, meta: &BlockAcpMeta) -> bool;

    /// Whether this gate alone decides who is sent the blocks `meta`
    /// attributes, so that being a registered replicator, or holding a
    /// rooted grant, sends nothing the gate refuses.
    fn decides_alone(&self, _meta: &BlockAcpMeta) -> bool {
        false
    }

    /// What the gate decides document `doc_id` of `collection_id` by, when
    /// it alone decides who is sent that document; `None` otherwise.
    async fn document_meta(&self, _collection_id: &str, _doc_id: &str) -> Option<BlockAcpMeta> {
        None
    }
}

pub struct ServeAcp {
    pub resolver: Arc<dyn PeerIdentityResolver>,
    pub gate: Arc<dyn BlockReadGate>,
}

impl ServeAcp {
    /// The identity `peer_id` proves, or anonymous.
    pub async fn identity_of(&self, peer_id: &PeerId) -> acp::Identity {
        self.proved_identity(peer_id)
            .await
            .unwrap_or(acp::Identity::Anonymous)
    }

    /// The identity `peer_id` proves, anonymous when it has none; an error
    /// when its challenge did not complete.
    pub async fn proved_identity(&self, peer_id: &PeerId) -> Result<acp::Identity, Unproved> {
        Ok(match self.resolver.prove(peer_id).await? {
            Some(did) => acp::Identity::Authenticated(did),
            None => acp::Identity::Anonymous,
        })
    }

    /// Whether document `doc_id` of `collection_id` may be pushed to
    /// `peer_id`: always, unless the gate alone decides who is sent it, and
    /// then as it decides for the identity the peer proves.
    pub async fn may_send_document(
        &self,
        peer_id: &PeerId,
        collection_id: &str,
        doc_id: &str,
    ) -> SendDecision {
        let Some(meta) = self.gate.document_meta(collection_id, doc_id).await else {
            return SendDecision::Send;
        };
        match self.proved_identity(peer_id).await {
            Ok(identity) => SendDecision::of(self.gate.may_read(&identity, &meta).await),
            Err(Unproved) => SendDecision::Undecided,
        }
    }
}

/// Whether a document may be pushed to a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendDecision {
    Send,
    /// The peer's identity does not hold `share` on it here: nothing is
    /// sent, and nothing is owed until the log changes for it.
    NotShared,
    /// The peer did not prove its identity: the push stays owed.
    Undecided,
}

impl SendDecision {
    /// [`Self::Send`] when `allowed`, else [`Self::NotShared`].
    pub fn of(allowed: bool) -> Self {
        if allowed {
            Self::Send
        } else {
            Self::NotShared
        }
    }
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

    /// [`ServeAcp::may_send_document`], or [`SendDecision::Send`] before the
    /// gate is bound.
    pub async fn may_send_document(
        &self,
        peer_id: &PeerId,
        collection_id: &str,
        doc_id: &str,
    ) -> SendDecision {
        match self.get() {
            Some(serve) => {
                serve
                    .may_send_document(peer_id, collection_id, doc_id)
                    .await
            }
            None => SendDecision::Send,
        }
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
