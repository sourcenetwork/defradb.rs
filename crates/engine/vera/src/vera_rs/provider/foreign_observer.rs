//! The observer of one foreign home: it follows the home's verified heads,
//! proves the home's genesis identity once, keeps a recent revision proven
//! and reports every new state root.

use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

use acp_light_client::{AcpLightClient, SyncState};
use vera_domain::ConsensusPublicKey;

use super::super::genesis;
use super::super::lineage::{Lineage, Revision};
use super::{mark_matching, HomeStateListener, DIFFERS, UNCHECKED};

/// How far the home's head may move above the newest proven revision before
/// the observer proves it: well inside the history a home retains and the
/// span of one ancestry proof, so a home nobody reads from stays provable.
#[cfg(not(test))]
const ANCHOR_STRIDE: u64 = 1_024;
/// Test-sized, so a test drives the observer past it.
#[cfg(test)]
pub(super) const ANCHOR_STRIDE: u64 = 4;

/// What the observer of one home follows and keeps.
pub(super) struct Observed {
    pub(super) light_client: Arc<AcpLightClient>,
    pub(super) lineage: Arc<Lineage>,
    pub(super) trusted: ConsensusPublicKey,
    pub(super) genesis_id: [u8; 32],
    pub(super) served: Arc<AtomicU8>,
    pub(super) last_invalidation_height: Arc<AtomicU64>,
}

impl Observed {
    /// Proves the genesis identity once, while it is unchecked.
    async fn check_genesis(&self) {
        if self.served.load(Ordering::Acquire) != UNCHECKED {
            return;
        }
        match genesis::read(self.light_client.proof_client(), &self.trusted).await {
            Ok(id) if id == self.genesis_id => mark_matching(&self.served),
            Ok(id) => {
                tracing::warn!(
                    served = %hex::encode(id),
                    given = %hex::encode(self.genesis_id),
                    "a foreign home serves another deployment than the one its policy names"
                );
                self.served.store(DIFFERS, Ordering::Release);
            }
            Err(error) => tracing::debug!(%error, "foreign genesis identity not yet proven"),
        }
    }

    /// Proves `sync` once it is [`ANCHOR_STRIDE`] above the newest proven
    /// revision.
    async fn keep_provable(&self, sync: &SyncState) {
        if self.served.load(Ordering::Acquire) == DIFFERS
            || sync.height < self.lineage.newest().await.saturating_add(ANCHOR_STRIDE)
        {
            return;
        }
        // The held height is asked when the anchor is recorded, so a proof
        // that overlapped a newer read cannot drop the anchor that read
        // kept, as in `ForeignProvider::descends`.
        let held_height = || {
            self.light_client
                .header_chain()
                .fresh_state()
                .ok()
                .map(|state| state.height)
        };
        match self
            .lineage
            .proves_keeping(
                self.light_client.proof_client(),
                Revision::of(sync),
                held_height,
            )
            .await
        {
            Ok(Some(_)) => {}
            Ok(None) => {
                tracing::warn!(
                    height = sync.height,
                    given = %hex::encode(self.genesis_id),
                    "a foreign home changed to a history that does not descend from its genesis"
                );
                self.served.store(DIFFERS, Ordering::Release);
            }
            Err(error) => tracing::debug!(%error, "foreign ancestry not yet proven"),
        }
    }
}

/// Follows the home's verified heads: proves its genesis identity once,
/// keeps a recent revision proven, and tells `listener` of every state root
/// that differs from the one before.
pub(super) async fn observe(observed: Observed, listener: Arc<dyn HomeStateListener>) {
    let mut next_height = 1u64;
    let mut previous_root = None;
    loop {
        let sync = match observed
            .light_client
            .wait_for_height(next_height, super::super::NEXT_HEIGHT)
            .await
        {
            Ok(sync) => sync,
            Err(_) => {
                next_height = observed
                    .light_client
                    .header_chain()
                    .latest_height()
                    .saturating_add(1);
                continue;
            }
        };
        observed.check_genesis().await;
        observed.keep_provable(&sync).await;
        if previous_root != Some(sync.module_state_root) {
            observed
                .light_client
                .cache()
                .invalidate_stale(sync.module_state_root);
            observed
                .last_invalidation_height
                .store(sync.height, Ordering::Relaxed);
            listener.state_changed();
        }
        previous_root = Some(sync.module_state_root);
        next_height = sync.height.saturating_add(1);
    }
}
