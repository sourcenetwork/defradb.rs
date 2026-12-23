//! What a client of a Vera home trusts: the committee of its epoch 0.
//!
//! A home finalizes under ML-DSA-65 committees from its first block. The
//! committee of epoch 0 and the schedule's anchor derive from the home's
//! genesis record alone (`vera_node::home_trust_root`), so no device vouches
//! for them; a host that runs the home hands them to its clients. Later
//! committees are admitted from the node's committee evidence, each only
//! when its predecessor certified it.

use std::num::NonZeroU64;

use commonware_codec::{Copying, DecodeExt as _};
use vera_domain::{BlockId, ConsensusPublicKey, HomeTerms, Mldsa65TransitionTrust, PublicKey};

use crate::provider::ProviderError;

/// The anchor of a home's committee schedule and its committee of epoch 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HomeTrust {
    /// The home's genesis block identifier.
    pub genesis: [u8; 32],
    /// Blocks in each of the home's epochs.
    pub epoch_length: NonZeroU64,
    /// The encoding of the deployment's historical BLS group key, which
    /// signs nothing of a home.
    pub historical_key: Vec<u8>,
    /// The commitment of the committee of epoch 0.
    pub activation_commitment: [u8; 32],
    /// The borsh-encoded committee of epoch 0.
    pub committee: Vec<u8>,
    /// The creator's Ed25519 public identity, which holds term 0.
    pub creator: [u8; 32],
}

impl HomeTrust {
    /// The schedule a provider verifies the home's finality under, from
    /// epoch 0.
    ///
    /// # Errors
    /// The historical key does not decode, or the committee does not verify
    /// against the genesis and the commitment.
    pub fn schedule(&self) -> crate::Result<Mldsa65TransitionTrust> {
        let failed = |error: &dyn std::fmt::Display| {
            ProviderError::Config(format!("Vera home trust: {error}"))
        };
        let historical_key = ConsensusPublicKey::decode(self.historical_key.clone())
            .map_err(|error| failed(&error))?;
        let activation = vera_permission::mldsa65::verify_mldsa65_genesis_activation(
            &self.committee,
            BlockId(self.genesis.into()),
            self.activation_commitment.into(),
        )
        .map_err(|error| failed(&error))?;
        let creator =
            PublicKey::decode(Copying(self.creator.as_slice())).map_err(|error| failed(&error))?;
        Ok(
            Mldsa65TransitionTrust::new(historical_key, activation, self.epoch_length)
                .with_home_terms(HomeTerms::new(creator)),
        )
    }
}
