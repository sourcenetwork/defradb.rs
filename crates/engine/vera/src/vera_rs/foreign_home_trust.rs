//! What a node trusts of another deployment's home: its committee of epoch
//! 0, anchored at its genesis, and nothing else (`proofs/tla/ForeignHomeTrust.tla`,
//! `proofs/lean/ForeignHomeTrust.lean`).
//!
//! A home finalizes under ML-DSA-65 committees from its first block, so the
//! committee of epoch 0 verifies every revision of that epoch and certifies
//! the next; no BLS key takes part. The anchor is checked here, before any
//! read: the committee must be the home's committee of epoch 0 for the given
//! genesis, its commitment must be the given one, and the creator must decode.

use std::num::NonZeroU64;

use commonware_codec::{Copying, DecodeExt as _};
use vera_domain::{BlockId, HomeTerms, Mldsa65TransitionTrust, PublicKey};

use crate::provider::ProviderError;

/// The anchor of another deployment's home: what its committee schedule
/// starts from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForeignHomeTrust {
    /// The home's genesis block identifier.
    pub genesis: [u8; 32],
    /// Blocks in each of the home's epochs.
    pub epoch_length: NonZeroU64,
    /// The commitment of the committee of epoch 0.
    pub activation_commitment: [u8; 32],
    /// The borsh-encoded committee of epoch 0, as the home's genesis record
    /// publishes it.
    pub committee: Vec<u8>,
    /// The creator's Ed25519 public identity, which holds term 0.
    pub creator: [u8; 32],
}

impl ForeignHomeTrust {
    /// The schedule the home is verified under, from epoch 0, with no key
    /// before it.
    ///
    /// # Errors
    /// [`ProviderError::Config`] when the committee is not the home's
    /// committee of epoch 0 for the genesis, its commitment differs, or the
    /// creator does not decode.
    pub fn schedule(&self) -> crate::Result<Mldsa65TransitionTrust> {
        let failed = |error: &dyn std::fmt::Display| {
            ProviderError::Config(format!(
                "the foreign home's trust does not verify against its genesis 0x{}: {error}; \
                 take the home's trust root from its genesis record again",
                hex::encode(self.genesis)
            ))
        };
        let activation = vera_permission::mldsa65::verify_mldsa65_genesis_activation(
            &self.committee,
            BlockId(self.genesis.into()),
            self.activation_commitment.into(),
        )
        .map_err(|error| failed(&error))?;
        let creator =
            PublicKey::decode(Copying(self.creator.as_slice())).map_err(|error| failed(&error))?;
        Ok(
            Mldsa65TransitionTrust::post_quantum_only(activation, self.epoch_length)
                .with_home_terms(HomeTerms::new(creator)),
        )
    }
}

impl From<&super::HomeTrust> for ForeignHomeTrust {
    /// What another node needs of a home a host runs: its trust root without
    /// the historical key, which signs nothing of a home.
    fn from(home: &super::HomeTrust) -> Self {
        Self {
            genesis: home.genesis,
            epoch_length: home.epoch_length,
            activation_commitment: home.activation_commitment,
            committee: home.committee.clone(),
            creator: home.creator,
        }
    }
}

#[cfg(test)]
#[path = "foreign_home_trust_tests.rs"]
mod tests;
