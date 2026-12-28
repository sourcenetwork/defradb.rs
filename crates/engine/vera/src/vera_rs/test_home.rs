//! A home for tests: one device that finalizes every block of its history
//! under ML-DSA-65, in epoch 0, as the home's committee of epoch 0.
//!
//! Its blocks do not depend on which genesis a client anchors at, so a test
//! builds a history first and anchors the client at that history's first
//! block afterwards ([`TestHome::trust`]); every light block from then on is
//! signed under that anchor's namespace, as the home's committee signs.

use alloy_primitives::B256;
use regolith::sync::Atom;
use vera_domain::testing::MldsaTestDeployment;
use vera_domain::{Block, CommitteeScheme, LightBlock};
use vera_modules::vera::mldsa65::{PublishedCheckpoint, ValidatorKey};

use crate::vera_rs::test_home_state::HomeState;
use crate::vera_rs::ForeignHomeTrust;

/// Blocks per epoch by default: every test block is in epoch 0.
const EPOCH_LENGTH: u64 = 1 << 40;

/// One device's home, whose voter seed and identity derive from a seed.
pub(crate) struct TestHome {
    identity: [u8; 32],
    voter_seed: [u8; 32],
    epoch_length: u64,
    /// The genesis a client anchored at, which namespaces the signatures.
    genesis: Atom<B256>,
    state: std::sync::OnceLock<HomeState>,
}

impl TestHome {
    pub(crate) fn new(seed: u8) -> Self {
        Self::with_epoch_length(seed, EPOCH_LENGTH)
    }

    /// A home whose epochs are `epoch_length` blocks long.
    pub(crate) fn with_epoch_length(seed: u8, epoch_length: u64) -> Self {
        let identity = ed25519_dalek::SigningKey::from_bytes(&[seed; 32])
            .verifying_key()
            .to_bytes();
        Self {
            identity,
            voter_seed: [seed.wrapping_add(1); 32],
            epoch_length,
            genesis: Atom::new(B256::ZERO),
            state: std::sync::OnceLock::new(),
        }
    }

    fn deployment(&self, genesis: B256) -> MldsaTestDeployment {
        MldsaTestDeployment::new(
            genesis,
            CommitteeScheme::HomeMlDsa65,
            self.epoch_length,
            &[(self.identity, self.voter_seed)],
        )
    }

    /// A native block at `height` on `parent`.
    pub(crate) fn block(&self, height: u64, parent: B256, term: u64, root: B256) -> Block {
        self.deployment(B256::ZERO)
            .block(height, parent, term, root)
    }

    /// A native block extending `parent`, committing to its ancestors.
    pub(crate) fn child(&self, parent: &Block, term: u64, root: B256) -> Block {
        self.deployment(B256::ZERO).child(parent, term, root)
    }

    /// The blocks at heights `0..=length` of one history in term 0, told
    /// apart from another history by `root`.
    pub(crate) fn chain(&self, length: u64, root: u8) -> Vec<Block> {
        self.deployment(B256::ZERO).chain(length, 0, root)
    }

    /// `block`, finalized by the device under the anchored genesis.
    pub(crate) fn light_block(&self, block: &Block) -> LightBlock {
        let genesis = self.genesis.peek(|genesis| *genesis);
        self.deployment(genesis).light_block(block, 0)
    }

    /// The trust root of the home whose genesis is `genesis`, as its genesis
    /// record publishes it; light blocks are signed under it from now on.
    pub(crate) fn trust(&self, genesis: &Block) -> ForeignHomeTrust {
        let id = genesis.id().0 .0;
        self.genesis.store(B256::from(id));
        let deployment = self.deployment(B256::from(id));
        let published = PublishedCheckpoint {
            genesis_id: id,
            epoch: 0,
            scheme: CommitteeScheme::HomeMlDsa65,
            validators: vec![ValidatorKey {
                identity: self.identity,
                public_key: vera_crypto::mldsa65::SigningKey::from_seed(&self.voter_seed)
                    .public_key(),
            }],
        };
        ForeignHomeTrust {
            genesis: id,
            epoch_length: std::num::NonZeroU64::new(self.epoch_length).expect("nonzero"),
            activation_commitment: deployment.checkpoint(0).commitment().0,
            committee: borsh::to_vec(&published).expect("checkpoint"),
            creator: self.identity,
        }
    }

    /// The state the home's certified blocks carry, as their module state root.
    pub(crate) fn state(&self) -> &HomeState {
        self.state.get_or_init(|| HomeState::new(self.identity))
    }

    /// The operator policy's certificate of `term`, cut at `cut` and held by
    /// the home's one device again.
    pub(crate) fn renewal(&self, cut: &Block, term: u64) -> vera_domain::TermCertificate {
        let change = vera_domain::TermChange {
            genesis_id: self.genesis.peek(|genesis| *genesis),
            term,
            holder: B256::from(self.identity),
            cut: vera_domain::TermCut {
                height: cut.height,
                block: cut.id().0,
            },
        };
        let approval =
            vera_client::term::approve_term(&change, 0, &self.state().operator).expect("approval");
        vera_domain::TermCertificate::by_operators(change, vec![approval])
    }

    /// [`Self::renewal`] with the evidence `vera_getTermHistory` answers.
    pub(crate) fn history_entry(
        &self,
        cut: &Block,
        term: u64,
    ) -> vera_permission::TermHistoryEntry {
        vera_permission::TermHistoryEntry::Classical {
            certificate: Box::new(self.renewal(cut, term)),
            evidence: Box::new(vera_permission::TermEvidence {
                revision: self.light_block(cut),
                policy: self.state().policy.clone(),
                devices: self.state().devices.clone(),
            }),
        }
    }

    /// The operator policy at `block`, which carries [`Self::state`].
    pub(crate) fn policy_at(&self, block: &Block) -> vera_permission::RecordResponse {
        vera_permission::RecordResponse {
            revision: self.light_block(block),
            record: self.state().policy.clone(),
        }
    }

    /// The device list at `block`, which carries [`Self::state`].
    pub(crate) fn devices_at(&self, block: &Block) -> vera_permission::PrefixResponse {
        vera_permission::PrefixResponse {
            revision: self.light_block(block),
            prefix: self.state().devices.clone(),
        }
    }

    /// The schedule a client anchored at `genesis` verifies under.
    pub(crate) fn schedule(&self, genesis: &Block) -> vera_domain::Mldsa65TransitionTrust {
        self.trust(genesis)
            .schedule()
            .expect("the home's trust verifies")
    }
}
