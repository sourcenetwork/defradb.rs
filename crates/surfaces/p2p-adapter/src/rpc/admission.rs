//! What a decoded call or stream must pass before anything runs for it: a
//! place among the long-running operations of its kind, and a list within the
//! limit. Everything here refuses before the store is read, and a refused
//! write did not happen.

use p2p::transport::PeerId;
use query::txn::WriteOutcome;

use super::frame::Failure;
use super::limits::{RpcLimits, BACKUPS_IN_ALL, SIGNING_IN_ALL};
use super::places::{PeerPlaces, Place};

/// What a session past a limit is told, as over HTTP.
const SIGNING_FULL: &str = "client signing capacity reached";

/// What bounds the work one peer may ask of the node over P2P, beyond the
/// protocol's own stream counts and the transactions' places.
pub(crate) struct Admission {
    signing: PeerPlaces,
    backups: PeerPlaces,
    max_list_items: usize,
    chain_spool_bytes: u64,
}

impl Admission {
    pub(crate) fn new(limits: &RpcLimits) -> Self {
        Self {
            signing: PeerPlaces::new(limits.signing_per_peer, SIGNING_IN_ALL),
            backups: PeerPlaces::new(limits.backups_per_peer, BACKUPS_IN_ALL),
            max_list_items: limits.max_list_items,
            chain_spool_bytes: limits.chain_spool_bytes,
        }
    }

    /// A place for a client-signing session of `peer`; the refusal is counted
    /// as any stream refused for its bounds.
    pub(crate) fn sign(&self, peer: &PeerId) -> Result<Place, Failure> {
        self.signing.take(peer).ok_or_else(|| {
            telemetry::record_p2p_rpc_stream_refused();
            aborted(Failure::new(503, SIGNING_FULL), true)
        })
    }

    /// A place for a backup of `peer` (a block export or import, or a store
    /// backup create); the refusal is counted as any stream refused for its
    /// bounds. A refused operation that `writes` did not happen.
    pub(crate) fn backup(&self, peer: &PeerId, writes: bool) -> Result<Place, Failure> {
        self.backups.take(peer).ok_or_else(|| {
            telemetry::record_p2p_rpc_stream_refused();
            let text = format!(
                "too many backups running over P2P: at most {} per peer and {} in all",
                self.backups.per_peer(),
                self.backups.in_all()
            );
            aborted(Failure::new(503, text), writes)
        })
    }

    /// The most bytes the parent chain of a peer's incremental export may spool
    /// when the node's upload cap sets none.
    pub(crate) fn chain_spool_bytes(&self) -> u64 {
        self.chain_spool_bytes
    }

    /// Refuses, with status 400, a call whose longest list holds more items
    /// than the limit. A refused operation that `writes` did not happen.
    pub(crate) fn list(&self, items: usize, writes: bool) -> Result<(), Failure> {
        match items > self.max_list_items {
            false => Ok(()),
            true => {
                telemetry::record_p2p_rpc_list_refused();
                Err(aborted(
                    Failure::new(
                        400,
                        format!(
                        "a list of {items} items is past the limit of {} items a call may list \
                         (net.p2p_rpc_max_list_items)",
                        self.max_list_items
                    ),
                    ),
                    writes,
                ))
            }
        }
    }
}

/// `failure`, saying its operation did not happen when it `writes`.
fn aborted(failure: Failure, writes: bool) -> Failure {
    Failure {
        outcome: writes.then_some(WriteOutcome::Aborted),
        ..failure
    }
}

#[cfg(test)]
#[path = "admission_tests.rs"]
mod tests;
