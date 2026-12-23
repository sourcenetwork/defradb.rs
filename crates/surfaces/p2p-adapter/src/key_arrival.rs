//! Wake pending DAG retries when remote keys become available.

use std::sync::{Arc, Weak};

use p2p::sync::SyncCoordinator;

struct KeyArrivalPromoter {
    coordinator: Weak<SyncCoordinator>,
}

impl kms::KeyArrivalListener for KeyArrivalPromoter {
    fn keys_arrived(&self, _cids: &[kms::EncryptionCid]) {
        if let Some(coordinator) = self.coordinator.upgrade() {
            coordinator.manager().promote_pending_retries();
        }
    }
}

/// Create a listener that does not keep the coordinator alive.
pub fn key_arrival_promoter(
    coordinator: Weak<SyncCoordinator>,
) -> Arc<dyn kms::KeyArrivalListener> {
    Arc::new(KeyArrivalPromoter { coordinator })
}
