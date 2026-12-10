//! The node's hybrid pinc identity.

use std::sync::Arc;

use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use p2p::error::{Error, Result};
use p2p::transport::PeerId;
use pinc_crypto::{IdentityAlg, Keypair};

const HYBRID_SEED_CONTEXT: &[u8] = b"defradb/pinc/hybrid-ml-dsa-65-seed/v1";

#[derive(Clone)]
pub(super) struct PincIdentity {
    keypair: Arc<Keypair>,
    public_key: Vec<u8>,
    peer_id: PeerId,
}

impl PincIdentity {
    pub(super) fn from_ed_seed(seed: &[u8; 32]) -> Result<Self> {
        let seed = hybrid_seed(seed);
        let keypair = Keypair::from_seed(IdentityAlg::Hybrid, seed.as_slice())
            .map_err(|error| Error::Transport(format!("invalid pinc hybrid identity: {error}")))?;
        let node = keypair.node_id();
        let mut public_key = vec![0; IdentityAlg::Hybrid.public_key_len()];
        let len = keypair
            .public_key(&mut public_key)
            .map_err(|error| Error::Transport(format!("invalid pinc hybrid identity: {error}")))?;
        public_key.truncate(len);
        let peer_id = PeerId::new(pinc::node_to_string(&node));
        Ok(Self {
            keypair: Arc::new(keypair),
            public_key,
            peer_id,
        })
    }

    pub(super) fn keypair(&self) -> &Keypair {
        &self.keypair
    }

    pub(super) fn public_key(&self) -> &[u8] {
        &self.public_key
    }

    pub(super) fn peer_id(&self) -> &PeerId {
        &self.peer_id
    }
}

pub(super) fn pinc_identity(seed: &[u8; 32]) -> Result<pinc::Identity> {
    let seed = hybrid_seed(seed);
    pinc::Identity::from_seed_alg(IdentityAlg::Hybrid, seed.as_slice())
        .map_err(|error| Error::Transport(format!("invalid pinc hybrid identity: {error}")))
}

/// Derive the transport's peer ID from its stored Ed25519 seed.
pub fn peer_id_from_seed(seed: &[u8; 32]) -> crate::Result<PeerId> {
    let identity = pinc_identity(seed)?;
    Ok(super::addr::node_to_peer_id(&identity.node_id()))
}

pub(super) fn hybrid_seed(seed: &[u8; 32]) -> Zeroizing<[u8; 64]> {
    let mut hasher = Sha256::new();
    hasher.update(HYBRID_SEED_CONTEXT);
    hasher.update(seed);
    let ml_dsa_seed: Zeroizing<[u8; 32]> = Zeroizing::new(hasher.finalize().into());
    let mut hybrid = Zeroizing::new([0u8; 64]);
    hybrid[..32].copy_from_slice(seed);
    hybrid[32..].copy_from_slice(ml_dsa_seed.as_slice());
    hybrid
}

#[cfg(test)]
mod tests {
    use super::{hybrid_seed, peer_id_from_seed, pinc_identity, PincIdentity};
    use pinc_crypto::IdentityAlg;

    #[test]
    fn the_peer_id_is_the_tagged_hybrid_node_id() {
        let identity = PincIdentity::from_ed_seed(&[7; 32]).unwrap();
        let node = identity.keypair().node_id();
        assert_eq!(node.alg, IdentityAlg::Hybrid);
        assert_eq!(identity.peer_id().as_str(), pinc::node_to_string(&node));
        assert!(identity.peer_id().as_str().starts_with("04."));
        assert_eq!(
            identity.public_key().len(),
            IdentityAlg::Hybrid.public_key_len()
        );
    }

    #[test]
    fn the_legacy_seed_derives_the_same_hybrid_seed_every_start() {
        assert_eq!(*hybrid_seed(&[9; 32]), *hybrid_seed(&[9; 32]));
        assert_ne!(*hybrid_seed(&[9; 32]), *hybrid_seed(&[10; 32]));
        assert_eq!(hybrid_seed(&[9; 32])[..32], [9; 32]);
    }

    #[test]
    fn the_pinc_key_store_identity_is_hybrid() {
        assert_eq!(
            pinc_identity(&[9; 32]).unwrap().node_id().alg,
            IdentityAlg::Hybrid
        );
    }

    #[test]
    fn the_public_peer_id_derivation_matches_the_transport_identity() {
        for seed in [[0; 32], [1; 32], [255; 32]] {
            let identity = PincIdentity::from_ed_seed(&seed).unwrap();
            assert_eq!(peer_id_from_seed(&seed).unwrap(), *identity.peer_id());
        }
    }
}
