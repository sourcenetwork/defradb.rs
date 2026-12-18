//! Wake pending DAG retries when remote keys become available.

use std::sync::{Arc, Weak};

use p2p::{sync::SyncCoordinator, P2PTransport};

struct KeyArrivalPromoter<T>
where
    T: P2PTransport,
{
    coordinator: Weak<SyncCoordinator<T>>,
}

impl<T> kms::KeyArrivalListener for KeyArrivalPromoter<T>
where
    T: P2PTransport + 'static,
    SyncCoordinator<T>: Send + Sync,
{
    fn keys_arrived(&self, _cids: &[kms::EncryptionCid]) {
        if let Some(coordinator) = self.coordinator.upgrade() {
            coordinator.manager().promote_pending_retries();
        }
    }
}

/// Create a listener that does not keep the coordinator alive.
pub fn key_arrival_promoter<T>(
    coordinator: Weak<SyncCoordinator<T>>,
) -> Arc<dyn kms::KeyArrivalListener>
where
    T: P2PTransport + 'static,
    SyncCoordinator<T>: Send + Sync,
{
    Arc::new(KeyArrivalPromoter { coordinator })
}
