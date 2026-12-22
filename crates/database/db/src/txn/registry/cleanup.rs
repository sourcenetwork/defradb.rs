//! The idle-transaction sweep: each owner is asked to end its transactions
//! that no request has used for the idle limit. The ask is a message queued
//! behind the requests already there, so a request that arrived first keeps
//! its transaction. Subject of proofs/tla/TxnRegistry.tla and,
//! for peers, proofs/tla/P2pRpcTransactions.tla.

use super::*;
use crate::txn::owner::Openers;

impl DbTransactionRegistry {
    /// Ends every transaction no request has used for longer than
    /// `max_idle_age`, whoever began it, each after the requests queued for it
    /// before this, and says how many ended.
    ///
    /// Owning `TransactionGuard`s clean up on drop without waiting for a sweep.
    pub async fn cleanup_stale_transactions(
        &self,
        max_idle_age: Duration,
    ) -> Result<CleanupResult> {
        self.sweep(Openers::All, max_idle_age).await
    }

    async fn sweep(&self, openers: Openers, max_idle_age: Duration) -> Result<CleanupResult> {
        let cleaned = self
            .owners()
            .map_err(|error| Error::Other(error.to_string()))?
            .expire_idle(openers, max_idle_age)
            .await
            .map_err(|error| Error::Other(error.to_string()))?;
        Ok(CleanupResult {
            cleaned,
            failed: Vec::new(),
        })
    }

    /// Starts the sweep that cleans up transactions begun on this node and
    /// idle for longer than `max_idle_age`: a background job of the database's
    /// worker pool, run every `sweep_interval` on its worker's deadline queue
    /// until it is aborted or its worker stops. Peers' transactions have a
    /// sweep of their own
    /// ([`start_peer_transaction_cleanup`](Self::start_peer_transaction_cleanup)).
    ///
    /// # Panics
    ///
    /// Panics if `sweep_interval` is zero.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_stale_transaction_cleanup(
        self: &Arc<Self>,
        max_idle_age: Duration,
        sweep_interval: Duration,
    ) -> crate::Background {
        assert!(
            !sweep_interval.is_zero(),
            "transaction cleanup sweep interval must be non-zero"
        );
        let registry = Arc::clone(self);
        let pool = registry.db.pool().cloned();
        workers::spawn_background(pool.as_ref(), "db::transaction_sweep", move || async move {
            registry
                .sweep_every(Openers::Local, max_idle_age, sweep_interval)
                .await;
        })
        .into()
    }

    /// Starts what ends the transactions peers leave behind, on every node
    /// that serves peers: a sweep of those no request has used for 600
    /// seconds, and, once a peer has no connection left, the end of those it
    /// began without an identity, which nobody else can reach. The job runs
    /// as [`start_stale_transaction_cleanup`](Self::start_stale_transaction_cleanup)
    /// does.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_peer_transaction_cleanup(self: &Arc<Self>) -> crate::Background {
        let registry = Arc::clone(self);
        let pool = registry.db.pool().cloned();
        // Before this returns, so no peer that leaves later is missed.
        let connections = registry
            .db
            .event_bus()
            .map(|bus| bus.subscribe(&[events::EventName::PeerConnection]));
        workers::spawn_background(
            pool.as_ref(),
            "db::peer_transaction_sweep",
            move || async move {
                futures::join!(
                    registry.sweep_every(
                        Openers::Peers,
                        PEER_TRANSACTION_IDLE_TIMEOUT,
                        DEFAULT_TRANSACTION_CLEANUP_INTERVAL,
                    ),
                    registry.end_with_their_peers(connections),
                );
            },
        )
        .into()
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn end_with_their_peers(&self, connections: Option<events::Subscription>) {
        let Some(mut connections) = connections else {
            return;
        };
        while let Some(message) = connections.recv().await {
            let events::MessageData::PeerConnection(change) = message.data else {
                continue;
            };
            if change.connected {
                continue;
            }
            let Ok(owners) = self.owners() else {
                return;
            };
            let ended = owners.abandon_all_of(&Caller::RemotePeer(change.peer_id.as_str().into()));
            if ended > 0 {
                tracing::info!(
                    ended,
                    peer = %change.peer_id,
                    "Ended the transactions of a peer that disconnected"
                );
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn sweep_every(
        &self,
        openers: Openers,
        max_idle_age: Duration,
        sweep_interval: Duration,
    ) {
        let Err(error) = workers::every(sweep_interval, || async {
            match self.sweep(openers, max_idle_age).await {
                Ok(result) if result.attempted() > 0 && result.is_complete() => {
                    tracing::info!(
                        cleaned = result.cleaned,
                        max_idle_age_secs = max_idle_age.as_secs(),
                        ?openers,
                        "Cleaned up idle transactions"
                    );
                }
                Ok(result) if result.attempted() > 0 => {
                    tracing::warn!(
                        cleaned = result.cleaned,
                        failed = result.failed.len(),
                        max_idle_age_secs = max_idle_age.as_secs(),
                        ?openers,
                        "Idle transaction cleanup completed with failures"
                    );
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(
                        error = %error,
                        max_idle_age_secs = max_idle_age.as_secs(),
                        ?openers,
                        "Idle transaction cleanup failed"
                    );
                }
            }
        })
        .await;
        tracing::error!(%error, "the transaction sweep stopped: it runs only on a worker");
    }
}
