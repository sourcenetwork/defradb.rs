//! The node's hybrid pinc identity.

use std::sync::Arc;

use zeroize::Zeroizing;

use p2p::error::{Error, Result};
use p2p::transport::PeerId;
use pinc_crypto::{IdentityAlg, Keypair};

use super::seed::PeerSeeds;

#[derive(Clone)]
pub(super) struct PincIdentity {
    keypair: Arc<Keypair>,
    public_key: Vec<u8>,
    peer_id: PeerId,
}

impl PincIdentity {
    pub(super) fn from_seeds(seeds: &PeerSeeds) -> Result<Self> {
        let seed = hybrid_seed(seeds);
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

pub(super) fn pinc_identity(seeds: &PeerSeeds) -> Result<pinc::Identity> {
    let seed = hybrid_seed(seeds);
    pinc::Identity::from_seed_alg(IdentityAlg::Hybrid, seed.as_slice())
        .map_err(|error| Error::Transport(format!("invalid pinc hybrid identity: {error}")))
}

/// Derive the transport's peer ID from its two stored seeds.
pub fn peer_id_from_seeds(seeds: &PeerSeeds) -> crate::Result<PeerId> {
    let identity = pinc_identity(seeds)?;
    Ok(super::addr::node_to_peer_id(&identity.node_id()))
}

pub(super) fn hybrid_seed(seeds: &PeerSeeds) -> Zeroizing<[u8; 64]> {
    let mut hybrid = Zeroizing::new([0u8; 64]);
    hybrid[..32].copy_from_slice(seeds.ed25519().as_slice());
    hybrid[32..].copy_from_slice(seeds.ml_dsa().as_slice());
    hybrid
}

#[cfg(test)]
mod tests {
    use super::{hybrid_seed, peer_id_from_seeds, pinc_identity, PincIdentity};
    use crate::seed::PeerSeeds;
    use pinc_crypto::IdentityAlg;

    fn seeds(ed25519: u8, ml_dsa: u8) -> PeerSeeds {
        PeerSeeds::from_arrays([ed25519; 32], [ml_dsa; 32])
    }

    #[test]
    fn the_peer_id_is_the_tagged_hybrid_node_id() {
        let identity = PincIdentity::from_seeds(&seeds(7, 8)).unwrap();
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
    fn the_two_stored_seeds_keep_the_same_hybrid_seed_every_start() {
        let first = seeds(9, 10);
        assert_eq!(*hybrid_seed(&first), *hybrid_seed(&first));
        assert_eq!(hybrid_seed(&first)[..32], [9; 32]);
        assert_eq!(hybrid_seed(&first)[32..], [10; 32]);
        assert_ne!(*hybrid_seed(&first), *hybrid_seed(&seeds(9, 11)));
    }

    #[test]
    fn the_pinc_key_store_identity_is_hybrid() {
        assert_eq!(
            pinc_identity(&seeds(9, 10)).unwrap().node_id().alg,
            IdentityAlg::Hybrid
        );
    }

    #[test]
    fn changing_only_the_ml_dsa_seed_changes_the_peer_id() {
        let first = PincIdentity::from_seeds(&seeds(9, 10)).unwrap();
        let second = PincIdentity::from_seeds(&seeds(9, 11)).unwrap();
        assert_ne!(first.peer_id(), second.peer_id());
    }

    #[test]
    fn the_public_peer_id_derivation_matches_the_transport_identity() {
        for (ed25519, ml_dsa) in [(0, 1), (1, 2), (255, 254)] {
            let seeds = seeds(ed25519, ml_dsa);
            let identity = PincIdentity::from_seeds(&seeds).unwrap();
            assert_eq!(peer_id_from_seeds(&seeds).unwrap(), *identity.peer_id());
        }
    }
}
