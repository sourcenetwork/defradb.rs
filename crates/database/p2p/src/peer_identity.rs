//! Peer ACP identity resolution for serve-boundary checks.

use async_trait::async_trait;

use crate::transport::PeerId;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait PeerIdentityResolver: Send + Sync {
    /// The identity `peer_id` proves; `None` when it proves none, or when it
    /// could not be asked.
    async fn resolve(&self, peer_id: &PeerId) -> Option<identity::Did>;

    /// The identity `peer_id` proves, `None` when it has none; an error when
    /// the challenge did not complete, so nothing is known of it.
    async fn prove(&self, peer_id: &PeerId) -> Result<Option<identity::Did>, Unproved> {
        Ok(self.resolve(peer_id).await)
    }
}

/// A peer's identity challenge did not complete: it did not answer in time,
/// could not be reached, or answered with a token that does not verify.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the peer did not prove its identity")]
pub struct Unproved;

#[derive(Debug, Clone, Copy, Default)]
pub struct AnonymousResolver;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl PeerIdentityResolver for AnonymousResolver {
    async fn resolve(&self, _peer_id: &PeerId) -> Option<identity::Did> {
        None
    }
}
